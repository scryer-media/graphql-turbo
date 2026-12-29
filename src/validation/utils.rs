// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::fmt::{self, Display, Formatter};

use graphql_turbo_value::{ConstValue, Name, Number, Value};

use crate::{
    ErrorExtensionValues, Pos, QueryPathSegment, ServerError,
    budget::{Values, literal_weight},
    context::{FindVariable, QueryPathNode, find_field, resolve_input_value},
    error::{Reason, Shown, hide_value},
    hash::{HashSet, IndexMap},
    int_width::{InputRules, IntWidth},
    misfit::{Misfit, enum_name},
    registry::{MetaInputValue, MetaType, MetaTypeName, Registry, ScalarCheckFn},
};

/// What is wrong with a value for a type.
#[derive(Debug)]
pub struct InvalidValue {
    /// The names and indexes on the way to the wrong part of the value, after the
    /// name of what has the value.
    pub path: Vec<ConstValue>,
    message: String,
    /// What a scalar has to say about it.
    pub extensions: ErrorExtensionValues,
    shown: Shown,
}

impl InvalidValue {
    /// Takes the value out, which is secret.
    pub fn hide_value(&mut self) {
        hide_value(&mut self.message, &mut self.shown, &mut self.extensions);
    }

    /// Adds text to the message, of which `shown` is the value.
    fn go_on(mut self, text: &str, shown: Shown) -> Self {
        let start = self.message.len();
        self.message.push_str(text);
        self.shown = shown.map(|shown| start + shown.start..start + shown.end);
        self
    }
}

impl Display for InvalidValue {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

fn valid_error(path_node: &QueryPathNode, msg: String) -> InvalidValue {
    let mut path = Vec::new();
    path_node.for_each(|segment| {
        path.push(match segment {
            QueryPathSegment::Name(name) => ConstValue::from(*name),
            QueryPathSegment::Index(idx) => ConstValue::from(*idx),
        });
    });
    InvalidValue {
        path,
        message: format!("\"{}\", {}", crate::echo::echo_path(path_node), msg),
        extensions: ErrorExtensionValues::default(),
        shown: None,
    }
}

/// Names that have to differ.
#[derive(Default)]
pub struct UniqueNames<'a> {
    names: Vec<&'a str>,
    /// All of them, once there are many. Few are compared sooner than hashed.
    many: Option<HashSet<&'a str>>,
}

impl<'a> UniqueNames<'a> {
    const FEW: usize = 16;

    pub fn clear(&mut self) {
        self.names.clear();
        // Not `clear` of the set, which goes over the room there is for each field.
        self.many = None;
    }

    /// Returns `false` if the name is there.
    pub fn insert(&mut self, name: &'a str) -> bool {
        if self.names.len() < Self::FEW {
            let is_new = !self.names.contains(&name);
            if is_new {
                if self.names.capacity() == 0 {
                    self.names.reserve(Self::FEW);
                }
                self.names.push(name);
            }
            return is_new;
        }
        let many = self
            .many
            .get_or_insert_with(|| self.names.iter().copied().collect());
        many.insert(name)
    }

    #[cfg(feature = "incremental-delivery")]
    pub fn contains(&self, name: &str) -> bool {
        let is_in_many = |many: &HashSet<&str>| many.contains(name);
        self.names.contains(&name) || self.many.as_ref().is_some_and(is_in_many)
    }
}

/// A value, and where it is from.
#[derive(Copy, Clone)]
pub enum Input<'a> {
    /// Written in a document.
    Literal(&'a Value),
    /// Written in a document where there can be no variables.
    Const(&'a ConstValue),
    /// The value of a variable. It has no enum values, these are strings.
    Variable(&'a ConstValue),
}

impl<'a> Input<'a> {
    fn is_null(self) -> bool {
        match self {
            Input::Literal(value) => matches!(value, Value::Null),
            Input::Const(value) | Input::Variable(value) => matches!(value, ConstValue::Null),
        }
    }

    fn is_list(self) -> bool {
        match self {
            Input::Literal(value) => matches!(value, Value::List(_)),
            Input::Const(value) | Input::Variable(value) => matches!(value, ConstValue::List(_)),
        }
    }

    /// The item of a list.
    fn item(self, at: usize) -> Option<Self> {
        match self {
            Input::Literal(Value::List(items)) => items.get(at).map(Input::Literal),
            Input::Const(ConstValue::List(items)) => items.get(at).map(Input::Const),
            Input::Variable(ConstValue::List(items)) => items.get(at).map(Input::Variable),
            _ => None,
        }
    }

    fn fields(self) -> Option<Fields<'a>> {
        match self {
            Input::Literal(Value::Object(fields)) => Some(Fields::Literal(fields)),
            Input::Const(ConstValue::Object(fields)) => Some(Fields::Const(fields)),
            Input::Variable(ConstValue::Object(fields)) => Some(Fields::Variable(fields)),
            _ => None,
        }
    }

    fn number(self) -> Option<&'a Number> {
        match self {
            Input::Literal(Value::Number(number))
            | Input::Const(ConstValue::Number(number))
            | Input::Variable(ConstValue::Number(number)) => Some(number),
            _ => None,
        }
    }

    /// The name of an enum value.
    fn enum_name(self) -> Option<&'a str> {
        match self {
            Input::Literal(Value::Enum(name)) => Some(name),
            Input::Literal(_) => None,
            Input::Const(value) => enum_name(value, || true),
            Input::Variable(value) => enum_name(value, || false),
        }
    }
}

/// The fields of an input object. A variable that is not known is among them.
#[derive(Copy, Clone)]
enum Fields<'a> {
    Literal(&'a IndexMap<Name, Value>),
    Const(&'a IndexMap<Name, ConstValue>),
    Variable(&'a IndexMap<Name, ConstValue>),
}

/// How many fields of a type take as much to look at as one value, see [`Check::object`].
const FIELDS_PER_VALUE: usize = 4;

impl<'a> Fields<'a> {
    fn at(self, at: usize) -> Option<(&'a Name, Input<'a>)> {
        match self {
            Fields::Literal(fields) => {
                let (name, value) = fields.get_index(at)?;
                Some((name, Input::Literal(value)))
            }
            Fields::Const(fields) => {
                let (name, value) = fields.get_index(at)?;
                Some((name, Input::Const(value)))
            }
            Fields::Variable(fields) => {
                let (name, value) = fields.get_index(at)?;
                Some((name, Input::Variable(value)))
            }
        }
    }

    fn get(self, name: &str) -> Option<Input<'a>> {
        match self {
            Fields::Literal(fields) => find_field(fields, name).map(Input::Literal),
            Fields::Const(fields) => find_field(fields, name).map(Input::Const),
            Fields::Variable(fields) => find_field(fields, name).map(Input::Variable),
        }
    }

    /// The value of the only field.
    fn only(self) -> Option<Input<'a>> {
        match self {
            Fields::Literal(fields) if fields.len() == 1 => Some(Input::Literal(&fields[0])),
            Fields::Const(fields) if fields.len() == 1 => Some(Input::Const(&fields[0])),
            Fields::Variable(fields) if fields.len() == 1 => Some(Input::Variable(&fields[0])),
            _ => None,
        }
    }
}

fn is_required(field: &MetaInputValue) -> bool {
    field.default_value().is_none() && field.ty().ends_with('!')
}

/// Says what is wrong with the default of an argument or input field.
pub(crate) fn invalid_default(
    registry: &Registry,
    definition: &MetaInputValue,
    default: &ConstValue,
) -> Option<String> {
    let path_node = QueryPathNode {
        parent: None,
        segment: QueryPathSegment::Name(definition.name()),
    };
    is_valid_input_value(
        &InputCheck {
            registry,
            rules: registry.input,
            values: Values::UNCOUNTED,
        },
        None,
        definition.ty(),
        definition.concrete_type(registry),
        Input::Const(default),
        path_node,
    )
    .map(|reason| reason.to_string())
}

/// Finds the value of a variable, `None` for one that is left out. It is not counted.
pub(crate) type FindValue<'a, 'v> =
    dyn Fn(&str, Pos) -> Result<Option<&'v ConstValue>, Box<ServerError>> + 'a;

/// What a value is checked against, which is the same for all that is in it.
pub(crate) struct InputCheck<'a> {
    pub(crate) registry: &'a Registry,
    /// For its scalars: those of a request, or those of the schema for what is in it.
    pub(crate) rules: InputRules,
    /// Where it is counted what is read for it.
    pub(crate) values: Values<'a>,
}

/// Says what is wrong with a value for a type, if anything is.
///
/// `ty` is what the type is without the lists and non-nulls around it.
///
/// Nothing is said about the place of a variable. Its value is checked against the
/// type of the variable, and that one fits the place. Only null may still not, which
/// is an error of the field. `variables` is for those in the literal of a scalar,
/// which have no type there. The literal is not checked without it, or if it does not
/// have one of them.
///
/// Nothing is said about a type that the schema does not have either, or once
/// the values are used up.
pub(crate) fn is_valid_input_value(
    against: &InputCheck<'_>,
    variables: Option<&FindValue<'_, '_>>,
    type_name: &str,
    ty: Option<&MetaType>,
    value: Input<'_>,
    path_node: QueryPathNode,
) -> Option<InvalidValue> {
    let check = Check { against, variables };
    check
        .value(type_name, ty, value, &path_node)
        .map(|invalid| *invalid)
}

/// What is wrong with a value. It is in a box, as each level of a value has room for it on
/// the stack.
type Fault = Option<Box<InvalidValue>>;

/// The check of a value. A value has as many levels as whoever sends it likes, up to what
/// JSON can have, so what calls itself here has little on the stack: what is said about a
/// value, and what is done with a scalar, are functions of their own that are not inlined.
#[derive(Copy, Clone)]
struct Check<'a, 'v> {
    against: &'a InputCheck<'a>,
    variables: Option<&'a FindValue<'a, 'v>>,
}

impl Check<'_, '_> {
    /// Lists and non-nulls around the type take no call each.
    fn value(
        &self,
        mut type_name: &str,
        ty: Option<&MetaType>,
        value: Input<'_>,
        path_node: &QueryPathNode<'_>,
    ) -> Fault {
        if let Input::Literal(Value::Variable(_)) = value {
            return None;
        }
        if value.is_null() {
            return match MetaTypeName::create(type_name) {
                MetaTypeName::NonNull(type_name) => expected(path_node, type_name),
                MetaTypeName::List(_) | MetaTypeName::Named(_) => None,
            };
        }
        loop {
            type_name = match MetaTypeName::create(type_name) {
                MetaTypeName::NonNull(type_name) => type_name,
                MetaTypeName::List(type_name) if value.is_list() => {
                    return self.items(type_name, ty, value, path_node);
                }
                // One value stands for a list of one.
                MetaTypeName::List(type_name) => type_name,
                MetaTypeName::Named(type_name) => {
                    return match ty? {
                        MetaType::InputObject { .. } => {
                            self.object(type_name, ty?, value, path_node)
                        }
                        // Whichever Rust type is behind it.
                        MetaType::Scalar { .. } if type_name == "Int" => {
                            let number = value
                                .number()
                                .filter(|number| self.against.rules.int_width.fits(number));
                            match number {
                                Some(_) => None,
                                None => not_an_int(path_node, value, self.against.rules.int_width),
                            }
                        }
                        MetaType::Scalar {
                            check: Some(check), ..
                        } => self.scalar(type_name, check, value, path_node),
                        MetaType::Enum { .. } => enum_value(type_name, ty?, value, path_node),
                        _ => None,
                    };
                }
            };
        }
    }

    fn items(
        &self,
        type_name: &str,
        ty: Option<&MetaType>,
        list: Input<'_>,
        parent: &QueryPathNode<'_>,
    ) -> Fault {
        let mut path_node = QueryPathNode {
            parent: Some(parent),
            segment: QueryPathSegment::Index(0),
        };
        let mut at = 0;
        while let Some(item) = list.item(at) {
            path_node.segment = QueryPathSegment::Index(at);
            let fault = self.value(type_name, ty, item, &path_node);
            if fault.is_some() {
                return fault;
            }
            at += 1;
        }
        None
    }

    /// `ty` is an input object.
    fn object(
        &self,
        type_name: &str,
        ty: &MetaType,
        value: Input<'_>,
        path_node: &QueryPathNode<'_>,
    ) -> Fault {
        let MetaType::InputObject {
            input_fields,
            oneof,
            ..
        } = ty
        else {
            return None;
        };
        let Some(fields) = value.fields() else {
            return expected(path_node, type_name);
        };
        if *oneof {
            let fault = one_of_fault(path_node, fields);
            if fault.is_some() {
                return fault;
            }
        }

        // All fields of the type are looked at, whichever are given. What the Rust type takes
        // counts where it is read.
        let _ = self
            .against
            .values
            .add(input_fields.len() / FIELDS_PER_VALUE)?;

        // A type may have a lot more fields than are written. Each is looked up once, as
        // long as there is nothing wrong.
        let (mut required, mut unknown) = (0, None);
        let mut at = 0;
        while let Some((name, value)) = fields.at(at) {
            at += 1;
            let Some(field) = input_fields.get(name.as_str()) else {
                unknown = unknown.or(Some(name));
                continue;
            };
            required += usize::from(is_required(field));
            let fault = self.field(field, value, path_node);
            if fault.is_some() {
                return fault;
            }
        }
        incomplete(path_node, ty, fields, required, unknown)
    }

    fn field(&self, field: &MetaInputValue, value: Input<'_>, parent: &QueryPathNode<'_>) -> Fault {
        let path_node = QueryPathNode {
            parent: Some(parent),
            segment: QueryPathSegment::Name(field.name()),
        };
        let ty = field.concrete_type(self.against.registry);
        let mut fault = self.value(field.ty(), ty, value, &path_node);
        if let Some(invalid) = &mut fault
            && field.is_secret()
        {
            invalid.hide_value();
        }
        fault
    }

    #[inline(never)]
    fn scalar(
        &self,
        type_name: &str,
        check: &ScalarCheckFn,
        value: Input<'_>,
        path_node: &QueryPathNode<'_>,
    ) -> Fault {
        // It may be made of integers.
        let check = |value: &_| self.against.rules.apply(|| check(value));
        let checked = match value {
            Input::Const(value) | Input::Variable(value) => check(value),
            Input::Literal(value) => {
                // A scalar may be an object with variables in it.
                let values = &self.against.values;
                let charged = values.add(literal_weight(value))?;
                let value = match self.variables {
                    // As the field will have it.
                    Some(variables) => {
                        let counted: &FindVariable<'_, '_> = &|name, pos| {
                            let value = variables(name, pos)?;
                            value.map(|value| values.lend(value, pos)).transpose()
                        };
                        resolve_input_value(value, Pos::default(), counted, charged).ok()??
                    }
                    None => value.clone().into_const()?,
                };
                check(&value)
            }
        };
        let (reason, extensions) = checked.err()?.parts.into_reason();
        let mut invalid = valid_error(path_node, format!("expected type \"{type_name}\""));
        if let Some(Reason { text, shown }) = reason {
            invalid = invalid.go_on(": ", None).go_on(&text, shown);
        }
        Some(Box::new(InvalidValue {
            extensions,
            ..invalid
        }))
    }
}

#[cold]
#[inline(never)]
fn fault(path_node: &QueryPathNode<'_>, message: &str) -> Fault {
    Some(Box::new(valid_error(path_node, message.to_owned())))
}

#[cold]
#[inline(never)]
fn expected(path_node: &QueryPathNode<'_>, type_name: &str) -> Fault {
    fault(path_node, &format!("expected type \"{type_name}\""))
}

/// What the readers of a value say as well.
#[cold]
#[inline(never)]
fn misfit(path_node: &QueryPathNode<'_>, before: &str, misfit: &Misfit<'_>) -> Fault {
    let (text, shown) = misfit.text();
    let invalid = valid_error(path_node, before.to_owned());
    Some(Box::new(invalid.go_on(&text, shown)))
}

/// `width` is that of an `Int`.
#[cold]
#[inline(never)]
fn not_an_int(path_node: &QueryPathNode<'_>, value: Input<'_>, width: IntWidth) -> Fault {
    match value.number().and_then(|number| width.misfit(number)) {
        Some(why) => misfit(path_node, "expected type \"Int\": ", &why),
        None => expected(path_node, "Int"),
    }
}

/// `ty` is an enum.
#[inline(never)]
fn enum_value(
    type_name: &str,
    ty: &MetaType,
    value: Input<'_>,
    path_node: &QueryPathNode<'_>,
) -> Fault {
    let MetaType::Enum { enum_values, .. } = ty else {
        return None;
    };
    let Some(name) = value.enum_name() else {
        return expected(path_node, type_name);
    };
    if enum_values.contains_key(name) {
        return None;
    }
    let type_name = ty.name();
    misfit(path_node, "", &Misfit::EnumValue { type_name, name })
}

/// What an input object does not have, or has and its type does not. `required` is how many
/// of the required fields it has.
#[inline(never)]
fn incomplete(
    path_node: &QueryPathNode<'_>,
    ty: &MetaType,
    fields: Fields<'_>,
    required: usize,
    unknown: Option<&Name>,
) -> Fault {
    let MetaType::InputObject { input_fields, .. } = ty else {
        return None;
    };
    let mut all_required = input_fields.values().filter(|field| is_required(field));
    if all_required.clone().count() != required
        && let Some(field) = all_required.find(|field| fields.get(field.name()).is_none())
    {
        let message = format!(
            r#"field "{}" of type "{}" is required but not provided"#,
            field.name(),
            field.ty(),
        );
        return fault(path_node, &message);
    }
    unknown.and_then(|name| {
        let type_name = ty.name();
        misfit(path_node, "", &Misfit::UnknownField { type_name, name })
    })
}

/// What is wrong with the fields of a OneOf input object. All that are written
/// count, whether or not their variables have a value. A variable that is null is
/// an error of the field that has the argument.
fn one_of_fault(path_node: &QueryPathNode<'_>, fields: Fields<'_>) -> Fault {
    match fields.only() {
        None => misfit(path_node, "", &Misfit::NotOneField),
        Some(value) if value.is_null() => fault(
            path_node,
            "Oneof Input Objects require that exactly one field must be supplied and that field must not be null",
        ),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_however_many_there_are() {
        let all = (0..40).map(|n| format!("name{n}")).collect::<Vec<_>>();
        let mut names = UniqueNames::default();
        for count in [3, 40, 16, 17] {
            names.clear();
            for name in &all[..count] {
                assert!(names.insert(name), "{name} of {count}");
            }
            for name in &all[..count] {
                assert!(!names.insert(name), "{name} of {count}");
            }
        }
    }
}
