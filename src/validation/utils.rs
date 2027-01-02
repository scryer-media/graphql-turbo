// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    borrow::Borrow,
    fmt::{self, Display, Formatter},
};

use graphql_turbo_value::{self as value, ConstValue, Name, Node, Number, Value};

use crate::{
    ErrorExtensionValues, InputValueResult, Pos, QueryPathSegment, ServerError,
    budget::{Charged, Values, literal_weight},
    context::{FindVariable, QueryPathNode, resolve_input_value},
    error::{Reason, Shown, hide_value},
    hash::{HashSet, IndexMap},
    int_width::{InputRules, IntWidth},
    misfit::{Misfit, enum_name},
    registry::{
        KnownScalar, MetaInputValue, MetaType, MetaTypeName, Registry, ScalarCheckFn, Text,
    },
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

/// A value that is checked, in the form that it has. The check is there once for each form,
/// so that what one form needs is not on the stack for each level of a value of another.
pub(crate) trait Checked<'a>: Copy {
    type Number: Borrow<Number>;
    type Fields: CheckedFields<'a, Value = Self>;
    /// The items of a list that were not looked at yet.
    type Items;

    /// Whether each question about it has to look at the value again. Then it is asked first
    /// whether it is one of a scalar, which is all there is to ask about most of them.
    const IS_LOOKED_AT: bool;

    /// Whether it is one of a `scalar` for sure.
    fn is_one_of(self, _scalar: Told) -> bool {
        false
    }

    /// Whether it is a variable that is written in a document.
    fn is_variable(self) -> bool;

    fn is_null(self) -> bool;

    fn is_list(self) -> bool;

    /// The items of a list.
    fn items(self) -> Self::Items;

    /// The next item, which is the one `at` that place.
    fn next_item(items: &mut Self::Items, at: usize) -> Option<Self>;

    /// The first item that is not right for sure, which is the next one then. `None` if all
    /// are. This is for a list that has nothing but values of a `scalar`, or null as well.
    fn first_unsure(_items: &mut Self::Items, _scalar: Told, _or_null: bool) -> Option<usize> {
        Some(0)
    }

    fn fields(self) -> Option<Self::Fields>;

    fn number(self) -> Option<Self::Number>;

    /// The name of an enum value.
    fn enum_name(self) -> Option<&'a str>;

    /// What the check of a scalar says about it, `None` if it is not to be checked.
    fn check_scalar(
        self,
        by: &Check<'_, '_>,
        check: &ScalarCheckFn,
    ) -> Option<InputValueResult<()>>;
}

/// A scalar whose values are told by what they are.
#[derive(Clone, Copy)]
pub(crate) enum Told {
    /// An `Int` of this width.
    Int(IntWidth),
    Known(KnownScalar),
}

impl Told {
    #[inline]
    fn has(self, value: Node<'_>) -> bool {
        match self {
            Self::Int(width) => value.number().is_some_and(|number| width.fits(&number)),
            Self::Known(scalar) => scalar.has(value),
        }
    }
}

/// The fields of an input object that is checked.
pub(crate) trait CheckedFields<'a>: Copy {
    type Value;
    type Name: Copy + AsRef<str>;
    /// How far [`next`](Self::next) has come.
    type Place;

    /// Before the first one.
    fn start(self) -> Self::Place;

    /// The next one, in their order.
    fn next(self, place: &mut Self::Place) -> Option<(Self::Name, Self::Value)>;

    /// The value of the only field.
    fn only(self) -> Option<Self::Value>;
}

/// A value that is a [`Value`] or a [`ConstValue`], and where it is from.
#[derive(Copy, Clone)]
pub enum Input<'a> {
    /// Written in a document.
    Literal(&'a Value),
    /// Written in a document where there can be no variables.
    Const(&'a ConstValue),
    /// The value of a variable. It has no enum values, these are strings.
    Variable(&'a ConstValue),
}

impl<'a> Checked<'a> for Input<'a> {
    type Number = &'a Number;
    type Fields = Fields<'a>;
    type Items = Self;

    const IS_LOOKED_AT: bool = false;

    fn is_variable(self) -> bool {
        matches!(self, Input::Literal(Value::Variable(_)))
    }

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

    fn items(self) -> Self {
        self
    }

    fn next_item(items: &mut Self, at: usize) -> Option<Self> {
        match *items {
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

    fn enum_name(self) -> Option<&'a str> {
        match self {
            Input::Literal(Value::Enum(name)) => Some(name),
            Input::Literal(_) => None,
            Input::Const(value) => enum_name(value, || true),
            Input::Variable(value) => enum_name(value, || false),
        }
    }

    fn check_scalar(
        self,
        by: &Check<'_, '_>,
        check: &ScalarCheckFn,
    ) -> Option<InputValueResult<()>> {
        // It may be made of integers.
        let check = |value: &_| by.against.rules.apply(|| check(value));
        Some(match self {
            Input::Const(value) | Input::Variable(value) => check(value),
            Input::Literal(value) => {
                // A scalar may be an object with variables in it.
                let values = &by.against.values;
                let charged = values.add(literal_weight(value))?;
                let value = match by.variables {
                    // As the field will have it.
                    Some(variables) => {
                        let counted: &FindVariable<'_, '_> =
                            &|name, pos, into| match variables(name, pos)? {
                                Some(value) => values.lend(value, pos, into),
                                None => Ok(Charged::ELSEWHERE),
                            };
                        resolve_input_value(value, Pos::default(), counted, charged).ok()??
                    }
                    None => value.clone().into_const()?,
                };
                check(&value)
            }
        })
    }
}

/// The fields of an input object. A variable that is not known is among them.
#[derive(Copy, Clone)]
pub enum Fields<'a> {
    Literal(&'a IndexMap<Name, Value>),
    Const(&'a IndexMap<Name, ConstValue>),
    Variable(&'a IndexMap<Name, ConstValue>),
}

/// How many fields of a type take as much to look at as one value, see [`Check::object`].
const FIELDS_PER_VALUE: usize = 4;

impl<'a> CheckedFields<'a> for Fields<'a> {
    type Value = Input<'a>;
    type Name = &'a Name;
    type Place = usize;

    fn start(self) -> usize {
        0
    }

    fn next(self, place: &mut usize) -> Option<(&'a Name, Input<'a>)> {
        let at = *place;
        *place += 1;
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

    fn only(self) -> Option<Input<'a>> {
        match self {
            Fields::Literal(fields) if fields.len() == 1 => Some(Input::Literal(&fields[0])),
            Fields::Const(fields) if fields.len() == 1 => Some(Input::Const(&fields[0])),
            Fields::Variable(fields) if fields.len() == 1 => Some(Input::Variable(&fields[0])),
            _ => None,
        }
    }
}

/// The value of a variable where it was read. It has no enum values, these are strings.
impl<'a> Checked<'a> for Node<'a> {
    type Number = Number;
    type Fields = Self;
    type Items = value::Items<'a>;

    const IS_LOOKED_AT: bool = true;

    #[inline]
    fn is_one_of(self, scalar: Told) -> bool {
        scalar.has(self)
    }

    fn is_variable(self) -> bool {
        false
    }

    fn is_null(self) -> bool {
        Node::is_null(self)
    }

    fn is_list(self) -> bool {
        Node::is_list(self)
    }

    fn items(self) -> value::Items<'a> {
        Node::items(self)
    }

    fn next_item(items: &mut value::Items<'a>, _at: usize) -> Option<Self> {
        items.next()
    }

    fn first_unsure(items: &mut value::Items<'a>, scalar: Told, or_null: bool) -> Option<usize> {
        let mut at = 0;
        loop {
            let left = items.clone();
            let item = items.next()?;
            if !(scalar.has(item) || or_null && item.is_null()) {
                *items = left;
                return Some(at);
            }
            at += 1;
        }
    }

    fn fields(self) -> Option<Self> {
        self.is_object().then_some(self)
    }

    fn number(self) -> Option<Number> {
        Node::number(self)
    }

    fn enum_name(self) -> Option<&'a str> {
        self.name()
    }

    fn check_scalar(
        self,
        by: &Check<'_, '_>,
        check: &ScalarCheckFn,
    ) -> Option<InputValueResult<()>> {
        if KnownScalar::of(check).is_some_and(|scalar| scalar.has(self)) {
            return Some(Ok(()));
        }
        // Any other check is given a value, and so is one that says what is wrong.
        let value = self.to_value();
        Some(by.against.rules.apply(|| check(&value)))
    }
}

impl<'a> CheckedFields<'a> for Node<'a> {
    type Value = Self;
    type Name = &'a str;
    type Place = value::Fields<'a>;

    fn start(self) -> value::Fields<'a> {
        Node::fields(self)
    }

    fn next(self, place: &mut value::Fields<'a>) -> Option<(&'a str, Self)> {
        place.next()
    }

    fn only(self) -> Option<Self> {
        if self.len_of_fields() != 1 {
            return None;
        }
        let (_, value) = Node::fields(self).next()?;
        Some(value)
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
    dyn Fn(&str, Pos) -> Result<Option<Node<'v>>, Box<ServerError>> + 'a;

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
pub(crate) fn is_valid_input_value<'v, V: Checked<'v>>(
    against: &InputCheck<'_>,
    variables: Option<&FindValue<'_, '_>>,
    type_name: &str,
    ty: Option<&MetaType>,
    value: V,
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
pub(crate) struct Check<'a, 'v> {
    against: &'a InputCheck<'a>,
    variables: Option<&'a FindValue<'a, 'v>>,
}

impl Check<'_, '_> {
    /// Lists and non-nulls around the type take no call each.
    fn value<'v, V: Checked<'v>>(
        &self,
        mut type_name: &str,
        ty: Option<&MetaType>,
        value: V,
        path_node: &QueryPathNode<'_>,
    ) -> Fault {
        if let Some(fault) = self.settled(type_name, ty, value, path_node) {
            return fault;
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
                        ty @ MetaType::InputObject { .. } => {
                            self.object(type_name, ty, value, path_node)
                        }
                        // Whichever Rust type is behind it.
                        MetaType::Scalar { .. } if type_name == "Int" => self.int(value, path_node),
                        MetaType::Scalar {
                            check: Some(check), ..
                        } => self.scalar(type_name, check, value, path_node),
                        ty @ MetaType::Enum { .. } => enum_value(type_name, ty, value, path_node),
                        _ => None,
                    };
                }
            };
        }
    }

    /// What is found out without a look at the type below its lists and non-nulls. That is all
    /// for what is null, and for most scalars. `None` if there is more to look at.
    // What this has on the stack is gone when something in the value is looked at.
    #[inline]
    fn settled<'v, V: Checked<'v>>(
        &self,
        type_name: &str,
        ty: Option<&MetaType>,
        value: V,
        path_node: &QueryPathNode<'_>,
    ) -> Option<Fault> {
        if value.is_variable() || V::IS_LOOKED_AT && self.is_right(type_name, ty, value) {
            return Some(None);
        }
        if !value.is_null() {
            return None;
        }
        Some(match MetaTypeName::create(type_name) {
            MetaTypeName::NonNull(type_name) => expected(path_node, type_name),
            MetaTypeName::List(_) | MetaTypeName::Named(_) => None,
        })
    }

    /// `value` is a list, and `type_name` is that of an item.
    fn items<'v, V: Checked<'v>>(
        &self,
        type_name: &str,
        ty: Option<&MetaType>,
        value: V,
        parent: &QueryPathNode<'_>,
    ) -> Fault {
        let mut items = value.items();
        let mut at = self.first_unsure::<V>(type_name, ty, &mut items);
        let mut path_node = QueryPathNode {
            parent: Some(parent),
            segment: QueryPathSegment::Index(0),
        };
        while let Some(item) = next_item::<V>(&mut items, &mut at, &mut path_node.segment) {
            let fault = self.value(type_name, ty, item, &path_node);
            if fault.is_some() {
                return fault;
            }
        }
        None
    }

    /// Where the first item of a list is that is to be looked at, which is the next one then.
    /// The ones before it are right. If all are, no list has an item there.
    #[inline(never)]
    fn first_unsure<'v, V: Checked<'v>>(
        &self,
        type_name: &str,
        ty: Option<&MetaType>,
        items: &mut V::Items,
    ) -> usize {
        match self.told(type_name, ty) {
            Some((scalar, or_null)) => {
                V::first_unsure(items, scalar, or_null).unwrap_or(usize::MAX)
            }
            None => 0,
        }
    }

    /// Whether there is nothing more to ask about the value, which holds for most scalars. If
    /// not it may still be right.
    #[inline(never)]
    fn is_right<'v, V: Checked<'v>>(
        &self,
        type_name: &str,
        ty: Option<&MetaType>,
        value: V,
    ) -> bool {
        self.told(type_name, ty)
            .is_some_and(|(scalar, _)| value.is_one_of(scalar))
    }

    /// The scalar that a type is, if its values are told by what they are, and whether null
    /// is one of them. There is none for a list.
    fn told(&self, type_name: &str, ty: Option<&MetaType>) -> Option<(Told, bool)> {
        let Some(MetaType::Scalar { check, .. }) = ty else {
            return None;
        };
        let (type_name, or_null) = match MetaTypeName::create(type_name) {
            MetaTypeName::NonNull(type_name) => (type_name, false),
            MetaTypeName::List(_) => return None,
            MetaTypeName::Named(type_name) => (type_name, true),
        };
        if let MetaTypeName::List(_) = MetaTypeName::create(type_name) {
            return None;
        }
        // As in `value`.
        let scalar = if type_name == "Int" {
            Told::Int(self.against.rules.int_width)
        } else {
            Told::Known(KnownScalar::of(check.as_ref()?)?)
        };
        Some((scalar, or_null))
    }

    /// `ty` is an input object.
    fn object<'v, V: Checked<'v>>(
        &self,
        type_name: &str,
        ty: &MetaType,
        value: V,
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
        let (mut known, mut required, mut unknown) = (0, 0, None);
        let (mut place, mut next) = (fields.start(), 0);
        while let Some((name, value)) = fields.next(&mut place) {
            let Some(field) = next_field(input_fields, name.as_ref(), &mut next) else {
                unknown = unknown.or(Some(name));
                continue;
            };
            known += 1;
            required += usize::from(is_required(field));
            let fault = self.field(field, value, path_node);
            if fault.is_some() {
                return fault;
            }
        }
        // No name is there twice. So with as many as the type has, none is missing.
        if unknown.is_none() && known == input_fields.len() {
            return None;
        }
        incomplete(path_node, ty, fields, required, unknown)
    }

    fn field<'v, V: Checked<'v>>(
        &self,
        field: &MetaInputValue,
        value: V,
        parent: &QueryPathNode<'_>,
    ) -> Fault {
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

    #[inline]
    fn int<'v, V: Checked<'v>>(&self, value: V, path_node: &QueryPathNode<'_>) -> Fault {
        let width = self.against.rules.int_width;
        let fits = |number: V::Number| width.fits(number.borrow());
        if value.number().is_some_and(fits) {
            return None;
        }
        not_an_int(path_node, value, width)
    }

    #[inline(never)]
    fn scalar<'v, V: Checked<'v>>(
        &self,
        type_name: &str,
        check: &ScalarCheckFn,
        value: V,
        path_node: &QueryPathNode<'_>,
    ) -> Fault {
        let checked = value.check_scalar(self, check)?;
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

/// The next item of a list, which is the one `at` that place, with its place in the path. What
/// this needs is not on the stack for each level of a value.
fn next_item<'v, V: Checked<'v>>(
    items: &mut V::Items,
    at: &mut usize,
    segment: &mut QueryPathSegment<'_>,
) -> Option<V> {
    let item = V::next_item(items, *at)?;
    *segment = QueryPathSegment::Index(*at);
    *at += 1;
    Some(item)
}

/// The field of a type with this name. Fields are mostly given in the order of the type, so the
/// one after the last that was found is looked at before the name is hashed. That is `next`.
#[inline]
fn next_field<'a>(
    fields: &'a IndexMap<Text, MetaInputValue>,
    name: &str,
    next: &mut usize,
) -> Option<&'a MetaInputValue> {
    let (at, field) = match fields.get_index(*next) {
        Some((key, field)) if **key == *name => (*next, field),
        _ => {
            let (at, _, field) = fields.get_full(name)?;
            (at, field)
        }
    };
    *next = at + 1;
    Some(field)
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
fn not_an_int<'v, V: Checked<'v>>(
    path_node: &QueryPathNode<'_>,
    value: V,
    width: IntWidth,
) -> Fault {
    match value
        .number()
        .and_then(|number| width.misfit(number.borrow()))
    {
        Some(why) => misfit(path_node, "expected type \"Int\": ", &why),
        None => expected(path_node, "Int"),
    }
}

/// `ty` is an enum.
#[inline(never)]
fn enum_value<'v, V: Checked<'v>>(
    type_name: &str,
    ty: &MetaType,
    value: V,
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
fn incomplete<'v, F: CheckedFields<'v>>(
    path_node: &QueryPathNode<'_>,
    ty: &MetaType,
    fields: F,
    required: usize,
    unknown: Option<F::Name>,
) -> Fault {
    let MetaType::InputObject { input_fields, .. } = ty else {
        return None;
    };
    let all_required = || input_fields.values().filter(|field| is_required(field));
    let missing = || {
        // All of the names once, as there may be a lot of them that the type does not have.
        let (mut names, mut place) = (Vec::new(), fields.start());
        while let Some((name, _)) = fields.next(&mut place) {
            names.push(name);
        }
        let names: HashSet<&str> = names.iter().map(AsRef::as_ref).collect();
        all_required().find(|field| !names.contains(field.name()))
    };
    if all_required().count() != required
        && let Some(field) = missing()
    {
        let message = format!(
            r#"field "{}" of type "{}" is required but not provided"#,
            field.name(),
            field.ty(),
        );
        return fault(path_node, &message);
    }
    unknown.and_then(|name| {
        let (type_name, name) = (ty.name(), name.as_ref());
        misfit(path_node, "", &Misfit::UnknownField { type_name, name })
    })
}

/// What is wrong with the fields of a OneOf input object. All that are written
/// count, whether or not their variables have a value. A variable that is null is
/// an error of the field that has the argument.
fn one_of_fault<'v, F: CheckedFields<'v, Value: Checked<'v>>>(
    path_node: &QueryPathNode<'_>,
    fields: F,
) -> Fault {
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
