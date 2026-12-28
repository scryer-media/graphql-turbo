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
    int_width::InputRules,
    registry::{MetaInputValue, MetaType, MetaTypeName, Registry},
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
            Input::Literal(Value::Enum(name))
            | Input::Const(ConstValue::Enum(name))
            | Input::Variable(ConstValue::Enum(name)) => Some(name),
            Input::Variable(ConstValue::String(name)) => Some(name),
            _ => None,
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

/// How many fields that an input object does not have take as much as one value.
const FIELDS_PER_VALUE: usize = 4;

impl<'a> Fields<'a> {
    fn iter(self) -> impl Iterator<Item = (&'a Name, Input<'a>)> {
        (0..).map_while(move |at| match self {
            Fields::Literal(fields) => fields
                .get_index(at)
                .map(|(name, value)| (name, Input::Literal(value))),
            Fields::Const(fields) => fields
                .get_index(at)
                .map(|(name, value)| (name, Input::Const(value))),
            Fields::Variable(fields) => fields
                .get_index(at)
                .map(|(name, value)| (name, Input::Variable(value))),
        })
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
    field.default_value.is_none() && field.ty.ends_with('!')
}

/// Says what is wrong with the default of an argument or input field.
pub(crate) fn invalid_default(
    registry: &Registry,
    definition: &MetaInputValue,
    default: &ConstValue,
) -> Option<String> {
    let path_node = QueryPathNode {
        parent: None,
        segment: QueryPathSegment::Name(&definition.name),
    };
    is_valid_input_value(
        &InputCheck {
            registry,
            rules: registry.input,
            values: Values::UNCOUNTED,
        },
        None,
        &definition.ty,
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
    if let Input::Literal(Value::Variable(_)) = value {
        return None;
    }
    let is_null = value.is_null();
    let expected = |type_name: &str| {
        Some(valid_error(
            &path_node,
            format!("expected type \"{type_name}\""),
        ))
    };

    match MetaTypeName::create(type_name) {
        MetaTypeName::NonNull(type_name) if is_null => expected(type_name),
        _ if is_null => None,
        MetaTypeName::NonNull(type_name) => {
            is_valid_input_value(against, variables, type_name, ty, value, path_node)
        }
        MetaTypeName::List(type_name) => {
            let check = |(idx, elem)| {
                let path_node = QueryPathNode {
                    parent: Some(&path_node),
                    segment: QueryPathSegment::Index(idx),
                };
                is_valid_input_value(against, variables, type_name, ty, elem, path_node)
            };
            match value {
                Input::Literal(Value::List(elems)) => {
                    elems.iter().map(Input::Literal).enumerate().find_map(check)
                }
                Input::Const(ConstValue::List(elems)) => {
                    elems.iter().map(Input::Const).enumerate().find_map(check)
                }
                Input::Variable(ConstValue::List(elems)) => elems
                    .iter()
                    .map(Input::Variable)
                    .enumerate()
                    .find_map(check),
                _ => is_valid_input_value(against, variables, type_name, ty, value, path_node),
            }
        }
        MetaTypeName::Named(type_name) => {
            match ty? {
                // Whichever Rust type is behind it.
                MetaType::Scalar { .. } if type_name == "Int" => {
                    let number = value.number();
                    if number.is_some_and(|number| against.rules.int_width.fits(number)) {
                        None
                    } else if number.is_some_and(|number| !number.is_f64()) {
                        Some(valid_error(
                            &path_node,
                            format!(
                                "expected type \"Int\", which is from {} to {}",
                                i32::MIN,
                                i32::MAX
                            ),
                        ))
                    } else {
                        expected(type_name)
                    }
                }
                MetaType::Scalar {
                    check: Some(check), ..
                } => {
                    // It may be made of integers.
                    let check = |value: &_| against.rules.apply(|| check(value));
                    let checked = match value {
                        Input::Const(value) | Input::Variable(value) => check(value),
                        Input::Literal(value) => {
                            // A scalar may be an object with variables in it.
                            let values = &against.values;
                            let charged = values.add(literal_weight(value))?;
                            let value = match variables {
                                // As the field will have it.
                                Some(variables) => {
                                    let counted: &FindVariable<'_, '_> = &|name, pos| {
                                        let value = variables(name, pos)?;
                                        value.map(|value| values.lend(value, pos)).transpose()
                                    };
                                    resolve_input_value(value, Pos::default(), counted, charged)
                                        .ok()??
                                }
                                None => value.clone().into_const()?,
                            };
                            check(&value)
                        }
                    };
                    let (reason, extensions) = checked.err()?.parts.into_reason();
                    let mut invalid =
                        valid_error(&path_node, format!("expected type \"{type_name}\""));
                    if let Some(Reason { text, shown }) = reason {
                        invalid = invalid.go_on(": ", None).go_on(&text, shown);
                    }
                    Some(InvalidValue {
                        extensions,
                        ..invalid
                    })
                }
                MetaType::Enum {
                    enum_values,
                    name: enum_name,
                    ..
                } => {
                    let Some(name) = value.enum_name() else {
                        return expected(type_name);
                    };
                    (!enum_values.contains_key(name)).then(|| {
                        let name = crate::echo(&name).to_string();
                        valid_error(
                            &path_node,
                            format!(
                                "enumeration type \"{enum_name}\" does not contain the value \""
                            ),
                        )
                        .go_on(&format!("{name}\""), Some(0..name.len()))
                    })
                }
                MetaType::InputObject {
                    input_fields,
                    name: object_name,
                    oneof,
                    ..
                } => {
                    let fields = match value {
                        Input::Literal(Value::Object(fields)) => Fields::Literal(fields),
                        Input::Const(ConstValue::Object(fields)) => Fields::Const(fields),
                        Input::Variable(ConstValue::Object(fields)) => Fields::Variable(fields),
                        _ => return expected(type_name),
                    };
                    if *oneof && let Some(reason) = one_of_error(fields) {
                        return Some(valid_error(&path_node, reason.to_string()));
                    }

                    // The Rust type has room for all fields, whichever there are.
                    let _ = against.values.add(input_fields.len() / FIELDS_PER_VALUE)?;

                    // A type may have a lot more fields than are written. Each is
                    // looked up once, as long as there is nothing wrong.
                    let (mut required, mut unknown) = (0, None);
                    for (name, value) in fields.iter() {
                        let Some(field) = input_fields.get(name.as_str()) else {
                            unknown = unknown.or(Some(name));
                            continue;
                        };
                        required += usize::from(is_required(field));
                        let path_node = QueryPathNode {
                            parent: Some(&path_node),
                            segment: QueryPathSegment::Name(&field.name),
                        };
                        if let Some(mut invalid) = is_valid_input_value(
                            against,
                            variables,
                            &field.ty,
                            field.concrete_type(against.registry),
                            value,
                            path_node,
                        ) {
                            if field.is_secret {
                                invalid.hide_value();
                            }
                            return Some(invalid);
                        }
                    }
                    let all_required = input_fields.values().filter(|field| is_required(field));
                    if all_required.clone().count() != required
                        && let Some(field) = all_required
                            .into_iter()
                            .find(|field| fields.get(&field.name).is_none())
                    {
                        return Some(valid_error(
                            &path_node,
                            format!(
                                r#"field "{}" of type "{}" is required but not provided"#,
                                field.name, field.ty,
                            ),
                        ));
                    }

                    unknown.map(|name| {
                        valid_error(
                            &path_node,
                            format!(
                                "unknown field \"{}\" of type \"{}\"",
                                crate::echo(name),
                                object_name
                            ),
                        )
                    })
                }
                _ => None,
            }
        }
    }
}

/// What is wrong with the fields of a OneOf input object. All that are written
/// count, whether or not their variables have a value. A variable that is null is
/// an error of the field that has the argument.
fn one_of_error(fields: Fields<'_>) -> Option<&'static str> {
    match fields.only() {
        None => Some("Oneof input objects requires have exactly one field"),
        Some(value) if value.is_null() => Some(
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
