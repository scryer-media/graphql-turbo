// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    cell::{Cell, RefCell},
    fmt::{self, Display, Formatter},
    sync::LazyLock,
};

use graphql_turbo_value::{Node, Value};

#[cfg(feature = "dynamic-schema")]
use crate::dynamic::Types;
use crate::hash::{HashMap, IndexMap};
use crate::{
    ErrorCode, ErrorExtensionValues, InputObjectType, InputType, Name, Pos, Positioned,
    ServerError, ServerResult, Variables,
    budget::{Charged, Steps, Values},
    context::{Argument, FindVariable},
    model::__DirectiveLocation,
    parser::{
        types::{
            Directive, ExecutableDocument, Field, FragmentDefinition, FragmentSpread,
            InlineFragment, OperationDefinition, OperationType, Selection, SelectionSet,
            TypeCondition, VariableDefinition,
        },
        with_stack,
    },
    registry::{self, MetaDirective, MetaField, MetaInputValue, MetaType, MetaTypeName},
    resolver_utils::{Source, Supplied},
    validation::suggestion::Suggestions,
    validation::usage::{Definition, DefinitionIndex, Reached, Usage, VariablePosition},
    validation::utils::InvalidValue,
    validation::{InputCheck, Limits},
};

/// The field that every object, interface and union has without a definition.
static TYPENAME: LazyLock<MetaField> = LazyLock::new(|| MetaField::new("__typename", "String!"));

/// Which values of variables, that are right for the types of these, may not fit
/// where the variables are used in a document that passed.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum Misfits {
    None,
    /// Any, for a variable in a scalar, which has no type there.
    Any,
}

#[doc(hidden)]
pub struct VisitorContext<'a> {
    pub(crate) registry: &'a registry::Registry,
    /// Those of a dynamic schema.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) types: Option<&'a Types>,
    pub(crate) variables: Option<&'a Variables>,
    /// Counts what is read of the arguments.
    pub(crate) values: Values<'a>,
    pub(crate) operation_name: Option<&'a str>,
    pub(crate) errors: Vec<RuleError>,
    /// The limits of the schema. One more error than these allow stops the visit.
    pub(crate) limits: Limits,
    /// Whether there was one more.
    stopped: bool,
    /// The steps that the comparison of fields may take.
    pub(crate) comparisons: Steps,
    /// Which right values of variables may still not fit where they are used.
    pub(crate) misfits: Misfits,
    /// What the definitions that were visited use.
    pub(crate) usage: Usage<'a>,
    /// The fragments that the operation looked at last leads to.
    pub(crate) reached: Reached,
    /// What the schema has for the field that was entered last.
    pub(crate) field: Option<&'a MetaField>,
    /// What the schema has for the directive that was entered last.
    pub(crate) directive: Option<&'a MetaDirective>,
    /// Where the directive is that was entered last.
    pub(crate) location: __DirectiveLocation,
    /// The arguments that the schema has for the field or directive whose
    /// arguments are visited.
    pub(crate) arguments: Option<&'a IndexMap<registry::Text, MetaInputValue>>,
    /// What the schema has for the argument that was entered last.
    pub(crate) argument: Option<&'a MetaInputValue>,
    /// The fragment that is spread where one was entered last.
    pub(crate) spread: Option<&'a Positioned<FragmentDefinition>>,
    /// The type of what is visited, and the one that it was found in.
    current_type: Option<&'a registry::MetaType>,
    parent_type: Option<&'a registry::MetaType>,
    known_fields: Memo<'a, MetaField, 64>,
    /// Whether the argument or input field that is visited has a default.
    pub(crate) has_default: bool,
    fragments: &'a IndexMap<Name, Positioned<FragmentDefinition>>,
    definitions: RefCell<LastDefinitions>,
    written: RefCell<LastArguments>,
    suggestions: Suggestions<'a>,
}

/// Where the arguments are of the field that was asked for one last, by name. Only
/// for many of them, few are found sooner without.
#[derive(Default)]
struct LastArguments {
    at: usize,
    index: HashMap<Name, usize>,
}

impl LastArguments {
    const FEW: usize = 16;

    /// The first one with the name.
    fn find<'f>(&mut self, field: &'f Field, name: &str) -> Option<&'f Positioned<Value>> {
        let arguments = &field.arguments;
        let read = |(name, _): &(Positioned<Name>, _)| {
            #[cfg(test)]
            NAMES_READ.set(NAMES_READ.get() + 1);
            name.node.clone()
        };
        if arguments.len() <= Self::FEW {
            return field.get_argument(name);
        }
        let at = arguments.as_ptr().addr();
        if self.at != at {
            self.at = at;
            self.index.clear();
            for (at, argument) in arguments.iter().enumerate() {
                self.index.entry(read(argument)).or_insert(at);
            }
        }
        arguments
            .get(*self.index.get(name)?)
            .map(|(_, value)| value)
    }
}

/// Where the variables are of the operation whose arguments were asked for last,
/// and where its definitions are, which are in the document all of the time.
#[derive(Default)]
struct LastDefinitions {
    at: usize,
    index: DefinitionIndex,
}

impl LastDefinitions {
    fn find<'d>(
        &mut self,
        definitions: &'d [Positioned<VariableDefinition>],
        name: &str,
    ) -> Option<&'d Positioned<VariableDefinition>> {
        let at = definitions.as_ptr().addr();
        if self.at != at {
            self.at = at;
            self.index = DefinitionIndex::new(definitions);
        }
        self.index.find(definitions, name)
    }
}

/// What was found by its name, for the names that were looked for last. A document
/// has the same few again and again.
///
/// `on` is what the name is looked for in. A name is told by where its text is, as
/// the names of a document that are the same mostly share it: that takes less than
/// to go over the text. One that is somewhere else is looked for again.
struct Memo<'a, T, const N: usize>([Cell<Option<Found<'a, T>>>; N]);

struct Found<'a, T> {
    on: usize,
    name: &'a str,
    value: Option<&'a T>,
}

impl<T> Copy for Found<'_, T> {}

impl<T> Clone for Found<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<'a, T, const N: usize> Memo<'a, T, N> {
    fn new() -> Self {
        Self(std::array::from_fn(|_| Cell::new(None)))
    }

    fn get(&self, on: usize, name: &'a str, find: impl FnOnce() -> Option<&'a T>) -> Option<&'a T> {
        let at = name.as_ptr().addr().wrapping_add(name.len()) as u64;
        let hash = (at ^ (on as u64).rotate_left(32)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let place = &self.0[(hash >> 32) as usize % N];
        if let Some(found) = place.get()
            && found.on == on
            && std::ptr::eq(found.name, name)
        {
            return found.value;
        }
        let value = find();
        place.set(Some(Found { on, name, value }));
        value
    }
}

impl<'a> VisitorContext<'a> {
    pub(crate) fn new(
        registry: &'a registry::Registry,
        doc: &'a ExecutableDocument,
        variables: Option<&'a Variables>,
        operation_name: Option<&'a str>,
    ) -> Self {
        Self {
            registry,
            #[cfg(feature = "dynamic-schema")]
            types: None,
            variables,
            values: Values::UNCOUNTED,
            operation_name,
            errors: Default::default(),
            limits: Limits::default(),
            stopped: false,
            comparisons: Steps::new(Limits::DEFAULT.comparisons),
            misfits: Misfits::None,
            usage: Default::default(),
            reached: Default::default(),
            field: None,
            directive: None,
            location: __DirectiveLocation::QUERY,
            arguments: None,
            argument: None,
            spread: None,
            current_type: None,
            parent_type: None,
            known_fields: Memo::new(),
            has_default: false,
            fragments: &doc.fragments,
            definitions: RefCell::default(),
            written: RefCell::default(),
            suggestions: Suggestions::default(),
        }
    }

    pub(crate) fn report_error<T: Into<String>>(&mut self, locations: Vec<Pos>, msg: T) {
        self.append_errors([RuleError::new(locations, msg)]);
    }

    /// Reports a value that is not of its type.
    pub(crate) fn report_value(&mut self, pos: Pos, what: &str, invalid: InvalidValue) {
        self.append_errors([RuleError {
            code: ErrorCode::BadUserInput,
            message: format!("{what} {invalid}"),
            extensions: invalid.extensions,
            ..RuleError::new(vec![pos], "")
        }]);
    }

    /// Reports an error if there is room for one more, and says whether there was.
    /// Otherwise the error is not even made, and nothing else has to be looked at. A
    /// rule that can find many errors in one step reports each of them with this.
    pub(crate) fn report(&mut self, error: impl FnOnce() -> RuleError) -> bool {
        if self.errors.len() >= self.limits.errors {
            self.stopped = true;
            return false;
        }
        self.errors.push(error());
        true
    }

    pub(crate) fn append_errors(&mut self, errors: impl IntoIterator<Item = RuleError>) {
        for error in errors {
            if self.errors.len() >= self.limits.errors {
                self.stopped = true;
                return;
            }
            self.errors.push(error);
        }
    }

    /// What to add to the error for a name that is not one of `names`. They are what
    /// `on` has, which is the address of something in the registry.
    ///
    /// There is nothing to add to an error that is not kept, or once this took too
    /// much for one document.
    pub(crate) fn suggestion<'n>(
        &mut self,
        on: usize,
        names: impl Iterator<Item = &'n str>,
        input: &'a str,
    ) -> String {
        if !self.registry.enable_suggestions || self.errors.len() >= self.limits.errors {
            return String::new();
        }
        self.suggestions.get(on, names, input)
    }

    /// Whether there are more errors than are kept, so that nothing else has to be
    /// looked at.
    pub(crate) fn is_stopped(&self) -> bool {
        self.stopped
    }

    pub(crate) fn with_type<F: FnMut(&mut VisitorContext<'a>)>(
        &mut self,
        ty: Option<&'a registry::MetaType>,
        mut f: F,
    ) {
        let before = (self.current_type, self.parent_type);
        self.parent_type = self.current_type;
        self.current_type = ty;
        f(self);
        (self.current_type, self.parent_type) = before;
    }

    pub(crate) fn parent_type(&self) -> Option<&'a registry::MetaType> {
        self.parent_type
    }

    pub(crate) fn current_type(&self) -> Option<&'a registry::MetaType> {
        self.current_type
    }

    pub(crate) fn root_type(&self, ty: OperationType) -> Option<&'a registry::MetaType> {
        let name = match ty {
            OperationType::Query => Some(&self.registry.query_type),
            OperationType::Mutation => self.registry.mutation_type.as_ref(),
            OperationType::Subscription => self.registry.subscription_type.as_ref(),
        };
        name.map(|name| &self.registry.types[name])
    }

    pub(crate) fn type_by_name(&self, name: &'a str) -> Option<&'a MetaType> {
        self.registry.types.get(name)
    }

    pub(crate) fn field_by_name(&self, ty: &'a MetaType, name: &'a str) -> Option<&'a MetaField> {
        let on = std::ptr::from_ref(ty).addr();
        self.known_fields.get(on, name, || ty.field_by_name(name))
    }

    pub(crate) fn fragment(&self, name: &str) -> Option<&'a Positioned<FragmentDefinition>> {
        self.fragments.get(name)
    }

    /// The value that a variable has in an operation with these definitions, `None`
    /// if it is left out. It is an error if the operation does not have it.
    pub(crate) fn variable<'v>(
        &'v self,
        definitions: &'v [Positioned<VariableDefinition>],
        name: &str,
        pos: Pos,
    ) -> Result<Option<Node<'v>>, Box<ServerError>> {
        let def = self
            .definitions
            .borrow_mut()
            .find(definitions, name)
            .ok_or_else(|| {
                Box::new(ServerError::coded(
                    ErrorCode::BadUserInput,
                    format!("Variable {} is not defined.", crate::echo(&name)),
                    Some(pos),
                ))
            })?;
        Ok(self
            .variables
            .and_then(|variables| variables.lent(&def.node.name.node))
            .or_else(|| Some(Node::from(&def.node.default_value.as_ref()?.node))))
    }

    #[doc(hidden)]
    pub fn param_value<T: InputType>(
        &self,
        variable_definitions: &[Positioned<VariableDefinition>],
        field: &Field,
        name: &str,
        default: Option<fn() -> T>,
    ) -> ServerResult<T> {
        let mut argument = Argument::default();
        let value = self.argument(variable_definitions, field, name, &mut argument);
        let read = match &value {
            // There may be values of variables in a list and an object, and these are lent.
            Ok(value) if value.items_or_fields_are_owned() => {
                argument.parse(Ok(value.lend()), default)
            }
            _ => argument.parse(value, default),
        };
        read.map(|(_, value)| value)
    }

    /// The input object that has the arguments of a field as its fields, but for the `others`,
    /// which the resolver has itself.
    #[doc(hidden)]
    pub fn flat_value<T: InputObjectType>(
        &self,
        variable_definitions: &[Positioned<VariableDefinition>],
        field: &Field,
        others: &[&str],
    ) -> ServerResult<T> {
        let object = self.flat_object(variable_definitions, field, others)?;
        let mut rules = Argument::default();
        rules.enter(self.limits.input);
        // They have counted. There may be values of variables in it, so it is lent.
        let mut value = Supplied::new(Source::Lent(&object), &self.values, Charged::ELSEWHERE);
        let read = match value.spend_argument(size_of::<T>()) {
            None => T::read_value(&mut value),
            Some(err) => Err(err),
        };
        // An error of the complexity is one of the field.
        read.map_err(|err| *rules.refused(err))
    }

    fn flat_object(
        &self,
        variable_definitions: &[Positioned<VariableDefinition>],
        field: &Field,
        others: &[&str],
    ) -> ServerResult<crate::Value> {
        let variable: &FindVariable<'_, '_> =
            &|name, pos, into| match self.variable(variable_definitions, name, pos)? {
                Some(value) => self.values.lend(value, pos, into),
                None => Ok(Charged::ELSEWHERE),
            };
        let mut all = IndexMap::default();
        for (name, value) in &field.arguments {
            // The first one of a name counts.
            if others.contains(&name.node.as_str()) || all.contains_key(&name.node) {
                continue;
            }
            let mut value = Argument::default()
                .find(Some(value), None, variable, &self.values, self.limits.input)
                .map_err(|err| *err)?;
            if let Some(value) = value.take() {
                all.insert(name.node.clone(), value);
            }
        }
        Ok(crate::Value::Object(all))
    }

    /// What the values in the document, and those of its variables, are checked against.
    pub(crate) fn input_check(&self) -> InputCheck<'a> {
        InputCheck {
            registry: self.registry,
            rules: self.limits.input,
            values: self.values,
        }
    }

    /// The value that a field has for an argument. The `argument` enters the rules of the
    /// schema until it is dropped, so it is for one alone.
    pub(crate) fn argument<'v>(
        &'v self,
        variable_definitions: &'v [Positioned<VariableDefinition>],
        field: &'v Field,
        name: &str,
        argument: &mut Argument,
    ) -> Result<Supplied<'v>, Box<ServerError>> {
        let variable: &FindVariable<'_, '_> =
            &|name, pos, into| match self.variable(variable_definitions, name, pos)? {
                Some(value) => self.values.lend(value, pos, into),
                None => Ok(Charged::ELSEWHERE),
            };
        argument.find(
            self.written.borrow_mut().find(field, name),
            None,
            variable,
            &self.values,
            self.limits.input,
        )
    }
}

pub(crate) trait Visitor<'a> {
    fn enter_document(&mut self, _ctx: &mut VisitorContext<'a>, _doc: &'a ExecutableDocument) {}
    fn exit_document(&mut self, _ctx: &mut VisitorContext<'a>, _doc: &'a ExecutableDocument) {}

    fn enter_operation_definition(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        _name: Option<&'a Name>,
        _operation_definition: &'a Positioned<OperationDefinition>,
    ) {
    }
    fn exit_operation_definition(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        _name: Option<&'a Name>,
        _operation_definition: &'a Positioned<OperationDefinition>,
    ) {
    }

    fn enter_fragment_definition(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        _name: &'a Name,
        _fragment_definition: &'a Positioned<FragmentDefinition>,
    ) {
    }
    fn exit_fragment_definition(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        _name: &'a Name,
        _fragment_definition: &'a Positioned<FragmentDefinition>,
    ) {
    }

    fn enter_variable_definition(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        _variable_definition: &'a Positioned<VariableDefinition>,
    ) {
    }
    fn enter_directive(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        _directive: &'a Positioned<Directive>,
    ) {
    }
    fn enter_argument(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        _name: &'a Positioned<Name>,
        _value: &'a Positioned<Value>,
    ) {
    }
    fn enter_selection_set(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        _selection_set: &'a Positioned<SelectionSet>,
    ) {
    }
    fn enter_field(&mut self, _ctx: &mut VisitorContext<'a>, _field: &'a Positioned<Field>) {}
    fn exit_field(&mut self, _ctx: &mut VisitorContext<'a>, _field: &'a Positioned<Field>) {}

    fn enter_fragment_spread(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        _fragment_spread: &'a Positioned<FragmentSpread>,
    ) {
    }
    fn exit_fragment_spread(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        _fragment_spread: &'a Positioned<FragmentSpread>,
    ) {
    }

    fn enter_inline_fragment(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        _inline_fragment: &'a Positioned<InlineFragment>,
    ) {
    }
    fn exit_inline_fragment(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        _inline_fragment: &'a Positioned<InlineFragment>,
    ) {
    }
}

pub(crate) struct VisitorNil;

impl VisitorNil {
    pub(crate) fn with<V>(self, visitor: V) -> VisitorCons<V, Self> {
        VisitorCons(visitor, self)
    }
}

pub(crate) struct VisitorCons<A, B>(A, B);

impl<A, B> VisitorCons<A, B> {
    pub(crate) const fn with<V>(self, visitor: V) -> VisitorCons<V, Self> {
        VisitorCons(visitor, self)
    }
}

impl Visitor<'_> for VisitorNil {}

impl<'a, A, B> Visitor<'a> for VisitorCons<A, B>
where
    A: Visitor<'a> + 'a,
    B: Visitor<'a> + 'a,
{
    fn enter_document(&mut self, ctx: &mut VisitorContext<'a>, doc: &'a ExecutableDocument) {
        self.0.enter_document(ctx, doc);
        self.1.enter_document(ctx, doc);
    }

    fn exit_document(&mut self, ctx: &mut VisitorContext<'a>, doc: &'a ExecutableDocument) {
        self.0.exit_document(ctx, doc);
        // Some rules do all of their work here.
        if !ctx.is_stopped() {
            self.1.exit_document(ctx, doc);
        }
    }

    fn enter_operation_definition(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        name: Option<&'a Name>,
        operation_definition: &'a Positioned<OperationDefinition>,
    ) {
        self.0
            .enter_operation_definition(ctx, name, operation_definition);
        self.1
            .enter_operation_definition(ctx, name, operation_definition);
    }

    fn exit_operation_definition(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        name: Option<&'a Name>,
        operation_definition: &'a Positioned<OperationDefinition>,
    ) {
        self.0
            .exit_operation_definition(ctx, name, operation_definition);
        self.1
            .exit_operation_definition(ctx, name, operation_definition);
    }

    fn enter_fragment_definition(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        name: &'a Name,
        fragment_definition: &'a Positioned<FragmentDefinition>,
    ) {
        self.0
            .enter_fragment_definition(ctx, name, fragment_definition);
        self.1
            .enter_fragment_definition(ctx, name, fragment_definition);
    }

    fn exit_fragment_definition(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        name: &'a Name,
        fragment_definition: &'a Positioned<FragmentDefinition>,
    ) {
        self.0
            .exit_fragment_definition(ctx, name, fragment_definition);
        self.1
            .exit_fragment_definition(ctx, name, fragment_definition);
    }

    fn enter_variable_definition(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        variable_definition: &'a Positioned<VariableDefinition>,
    ) {
        self.0.enter_variable_definition(ctx, variable_definition);
        self.1.enter_variable_definition(ctx, variable_definition);
    }

    fn enter_directive(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        directive: &'a Positioned<Directive>,
    ) {
        self.0.enter_directive(ctx, directive);
        self.1.enter_directive(ctx, directive);
    }

    fn enter_argument(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        name: &'a Positioned<Name>,
        value: &'a Positioned<Value>,
    ) {
        self.0.enter_argument(ctx, name, value);
        self.1.enter_argument(ctx, name, value);
    }

    fn enter_selection_set(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        selection_set: &'a Positioned<SelectionSet>,
    ) {
        self.0.enter_selection_set(ctx, selection_set);
        self.1.enter_selection_set(ctx, selection_set);
    }

    fn enter_field(&mut self, ctx: &mut VisitorContext<'a>, field: &'a Positioned<Field>) {
        self.0.enter_field(ctx, field);
        self.1.enter_field(ctx, field);
    }

    fn exit_field(&mut self, ctx: &mut VisitorContext<'a>, field: &'a Positioned<Field>) {
        self.0.exit_field(ctx, field);
        self.1.exit_field(ctx, field);
    }

    fn enter_fragment_spread(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        fragment_spread: &'a Positioned<FragmentSpread>,
    ) {
        self.0.enter_fragment_spread(ctx, fragment_spread);
        self.1.enter_fragment_spread(ctx, fragment_spread);
    }

    fn exit_fragment_spread(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        fragment_spread: &'a Positioned<FragmentSpread>,
    ) {
        self.0.exit_fragment_spread(ctx, fragment_spread);
        self.1.exit_fragment_spread(ctx, fragment_spread);
    }

    fn enter_inline_fragment(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        inline_fragment: &'a Positioned<InlineFragment>,
    ) {
        self.0.enter_inline_fragment(ctx, inline_fragment);
        self.1.enter_inline_fragment(ctx, inline_fragment);
    }

    fn exit_inline_fragment(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        inline_fragment: &'a Positioned<InlineFragment>,
    ) {
        self.0.exit_inline_fragment(ctx, inline_fragment);
        self.1.exit_inline_fragment(ctx, inline_fragment);
    }
}

/// Visits the document. The visit ends in the middle, without the rest of what
/// would be entered and exited, once [`VisitorContext::is_stopped`].
pub(crate) fn visit<'a, V: Visitor<'a>>(
    v: &mut V,
    ctx: &mut VisitorContext<'a>,
    doc: &'a ExecutableDocument,
) {
    ctx.usage = Usage::new(doc);
    v.enter_document(ctx, doc);

    for index in ctx.usage.definitions() {
        if ctx.is_stopped() {
            return;
        }
        ctx.usage.enter(index);
        match ctx.usage.definition(index) {
            Definition::Fragment(name, fragment) => {
                let condition = &fragment.node.type_condition.node.on.node;
                ctx.with_type(ctx.type_by_name(condition.as_str()), |ctx| {
                    visit_fragment_definition(v, ctx, name, fragment)
                });
            }
            Definition::Operation(name, operation) => {
                visit_operation_definition(v, ctx, name, operation);
            }
        }
    }

    if !ctx.is_stopped() {
        v.exit_document(ctx, doc);
    }
}

fn visit_operation_definition<'a, V: Visitor<'a>>(
    v: &mut V,
    ctx: &mut VisitorContext<'a>,
    name: Option<&'a Name>,
    operation: &'a Positioned<OperationDefinition>,
) {
    v.enter_operation_definition(ctx, name, operation);
    if let Some(root_type) = ctx.root_type(operation.node.ty) {
        ctx.with_type(Some(root_type), |ctx| {
            visit_variable_definitions(v, ctx, &operation.node.variable_definitions);
            let location = match operation.node.ty {
                OperationType::Query => __DirectiveLocation::QUERY,
                OperationType::Mutation => __DirectiveLocation::MUTATION,
                OperationType::Subscription => __DirectiveLocation::SUBSCRIPTION,
            };
            visit_directives(v, ctx, location, &operation.node.directives);
            visit_selection_set(v, ctx, &operation.node.selection_set);
        });
    } else {
        ctx.report_error(
            vec![operation.pos],
            // The only one with an irregular plural, "query", is always present
            format!("Schema is not configured for {}s.", operation.node.ty),
        );
    }
    v.exit_operation_definition(ctx, name, operation);
}

fn visit_selection_set<'a, V: Visitor<'a>>(
    v: &mut V,
    ctx: &mut VisitorContext<'a>,
    selection_set: &'a Positioned<SelectionSet>,
) {
    if !selection_set.node.items.is_empty() {
        v.enter_selection_set(ctx, selection_set);
        with_stack!({
            for selection in &selection_set.node.items {
                if ctx.is_stopped() {
                    return;
                }
                visit_selection(v, ctx, selection);
            }
        });
    }
}

fn visit_selection<'a, V: Visitor<'a>>(
    v: &mut V,
    ctx: &mut VisitorContext<'a>,
    selection: &'a Positioned<Selection>,
) {
    match &selection.node {
        Selection::Field(field) => {
            let name = field.node.name.node.as_str();
            let ty = ctx.current_type();
            let schema_field = if name != "__typename" {
                ty.and_then(|ty| ctx.field_by_name(ty, name))
            } else {
                if let Some(
                    ty @ MetaType::Object {
                        is_subscription: true,
                        ..
                    },
                ) = ty
                {
                    ctx.report_error(
                        vec![field.pos],
                        format!("Unknown field \"__typename\" on type \"{}\".", ty.name()),
                    );
                    return;
                }
                ty.filter(|ty| ty.is_composite()).map(|_| &*TYPENAME)
            };
            ctx.with_type(
                schema_field.and_then(|field| field.concrete_type(ctx.registry)),
                |ctx| {
                    ctx.field = schema_field;
                    visit_field(v, ctx, field);
                },
            );
        }
        Selection::FragmentSpread(fragment_spread) => {
            visit_fragment_spread(v, ctx, fragment_spread)
        }
        Selection::InlineFragment(inline_fragment) => {
            if let Some(TypeCondition { on: name }) = &inline_fragment
                .node
                .type_condition
                .as_ref()
                .map(|c| &c.node)
            {
                ctx.with_type(ctx.type_by_name(name.node.as_str()), |ctx| {
                    visit_inline_fragment(v, ctx, inline_fragment)
                });
            } else {
                visit_inline_fragment(v, ctx, inline_fragment)
            }
        }
    }
}

fn visit_field<'a, V: Visitor<'a>>(
    v: &mut V,
    ctx: &mut VisitorContext<'a>,
    field: &'a Positioned<Field>,
) {
    v.enter_field(ctx, field);
    ctx.arguments = ctx.field.map(MetaField::args);
    visit_arguments(v, ctx, field.pos, &field.node.arguments);
    visit_directives(v, ctx, __DirectiveLocation::FIELD, &field.node.directives);
    visit_selection_set(v, ctx, &field.node.selection_set);
    v.exit_field(ctx, field);
}

fn visit_arguments<'a, V: Visitor<'a>>(
    v: &mut V,
    ctx: &mut VisitorContext<'a>,
    pos: Pos,
    arguments: &'a [(Positioned<Name>, Positioned<Value>)],
) {
    for (name, value) in arguments {
        if ctx.is_stopped() {
            return;
        }
        ctx.argument = ctx
            .arguments
            .and_then(|arguments| arguments.get(name.node.as_str()));
        v.enter_argument(ctx, name, value);
        ctx.usage.note_argument(name.pos, &value.node);
        if let Some(argument) = ctx.argument {
            ctx.has_default = argument.default_value().is_some();
            let ty = MetaTypeName::create(argument.ty());
            let named = argument.concrete_type(ctx.registry);
            visit_input_value(ctx, pos, ty, named, None, &value.node);
        }
    }
}

/// `named` is the type without the lists and non-nulls around it, and `one_of` the
/// OneOf input object that has the value in a field.
fn visit_input_value<'a>(
    ctx: &mut VisitorContext<'a>,
    pos: Pos,
    ty: MetaTypeName<'a>,
    named: Option<&'a MetaType>,
    one_of: Option<&'a str>,
    value: &'a Value,
) {
    match value {
        Value::Variable(name) => ctx.usage.note_position(VariablePosition {
            name,
            pos,
            ty,
            has_default: ctx.has_default,
            one_of,
        }),
        Value::List(values) => {
            if let MetaTypeName::List(ty) = ty.unwrap_non_null() {
                let ty = MetaTypeName::create(ty);
                for value in values {
                    ctx.has_default = false;
                    visit_input_value(ctx, pos, ty, named, None, value);
                }
            }
        }
        Value::Object(values) => {
            // One object may stand for a list of them.
            if let Some(
                ty @ MetaType::InputObject {
                    input_fields,
                    oneof,
                    ..
                },
            ) = named
            {
                let one_of = oneof.then_some(ty.name());
                for (name, value) in values {
                    if let Some(field) = input_fields.get(name.as_str()) {
                        ctx.has_default = field.default_value().is_some();
                        let ty = MetaTypeName::create(field.ty());
                        let named = field.concrete_type(ctx.registry);
                        visit_input_value(ctx, pos, ty, named, one_of, value);
                    }
                }
            }
        }
        _ => {}
    }
}

fn visit_variable_definitions<'a, V: Visitor<'a>>(
    v: &mut V,
    ctx: &mut VisitorContext<'a>,
    variable_definitions: &'a [Positioned<VariableDefinition>],
) {
    for d in variable_definitions {
        if ctx.is_stopped() {
            return;
        }
        v.enter_variable_definition(ctx, d);
        let location = __DirectiveLocation::VARIABLE_DEFINITION;
        visit_directives(v, ctx, location, &d.node.directives);
    }
}

fn visit_directives<'a, V: Visitor<'a>>(
    v: &mut V,
    ctx: &mut VisitorContext<'a>,
    location: __DirectiveLocation,
    directives: &'a [Positioned<Directive>],
) {
    for d in directives {
        if ctx.is_stopped() {
            return;
        }
        ctx.location = location;
        ctx.directive = ctx.registry.directives.get(d.node.name.node.as_str());
        v.enter_directive(ctx, d);
        ctx.arguments = ctx.directive.map(|directive| &directive.args);
        visit_arguments(v, ctx, d.pos, &d.node.arguments);
    }
}

fn visit_fragment_definition<'a, V: Visitor<'a>>(
    v: &mut V,
    ctx: &mut VisitorContext<'a>,
    name: &'a Name,
    fragment: &'a Positioned<FragmentDefinition>,
) {
    v.enter_fragment_definition(ctx, name, fragment);
    let location = __DirectiveLocation::FRAGMENT_DEFINITION;
    visit_directives(v, ctx, location, &fragment.node.directives);
    visit_selection_set(v, ctx, &fragment.node.selection_set);
    v.exit_fragment_definition(ctx, name, fragment);
}

fn visit_fragment_spread<'a, V: Visitor<'a>>(
    v: &mut V,
    ctx: &mut VisitorContext<'a>,
    fragment_spread: &'a Positioned<FragmentSpread>,
) {
    ctx.usage.note_spread(fragment_spread);
    ctx.spread = ctx.fragment(&fragment_spread.node.fragment_name.node);
    v.enter_fragment_spread(ctx, fragment_spread);
    let location = __DirectiveLocation::FRAGMENT_SPREAD;
    visit_directives(v, ctx, location, &fragment_spread.node.directives);
    v.exit_fragment_spread(ctx, fragment_spread);
}

fn visit_inline_fragment<'a, V: Visitor<'a>>(
    v: &mut V,
    ctx: &mut VisitorContext<'a>,
    inline_fragment: &'a Positioned<InlineFragment>,
) {
    v.enter_inline_fragment(ctx, inline_fragment);
    let location = __DirectiveLocation::INLINE_FRAGMENT;
    visit_directives(v, ctx, location, &inline_fragment.node.directives);
    visit_selection_set(v, ctx, &inline_fragment.node.selection_set);
    v.exit_inline_fragment(ctx, inline_fragment);
}

#[cfg(test)]
thread_local! {
    /// How many names of arguments were looked at on this thread.
    static NAMES_READ: Cell<usize> = const { Cell::new(0) };
    /// How many errors were made on this thread, whether or not they were kept.
    pub(crate) static ERRORS_MADE: Cell<usize> = const { Cell::new(0) };
}

#[derive(Debug, PartialEq)]
pub(crate) struct RuleError {
    pub(crate) code: ErrorCode,
    pub(crate) locations: Vec<Pos>,
    pub(crate) message: String,
    pub(crate) extensions: ErrorExtensionValues,
}

impl RuleError {
    pub(crate) fn new(locations: Vec<Pos>, msg: impl Into<String>) -> Self {
        #[cfg(test)]
        ERRORS_MADE.set(ERRORS_MADE.get() + 1);
        Self {
            code: ErrorCode::ValidationFailed,
            locations,
            message: msg.into(),
            extensions: ErrorExtensionValues::default(),
        }
    }
}

impl Display for RuleError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        for (idx, loc) in self.locations.iter().enumerate() {
            if idx == 0 {
                write!(f, "[")?;
            } else {
                write!(f, ", ")?;
            }

            write!(f, "{}:{}", loc.line, loc.column)?;

            if idx == self.locations.len() - 1 {
                write!(f, "] ")?;
            }
        }

        write!(f, "{}", self.message)?;
        Ok(())
    }
}

impl From<RuleError> for ServerError {
    fn from(e: RuleError) -> Self {
        Self::coded(e.code, e.message, None)
            .with_locations(e.locations)
            .with_extensions(e.extensions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_query;

    #[test]
    fn a_memo_tells_apart_what_shares_a_place() {
        let values = [1, 2];
        let memo = Memo::<_, 1>::new();
        for _ in 0..2 {
            assert_eq!(memo.get(0, "a", || Some(&values[0])), Some(&1));
            assert_eq!(memo.get(0, "a", || unreachable!()), Some(&1));
            assert_eq!(memo.get(16, "a", || Some(&values[1])), Some(&2));
            assert_eq!(memo.get(16, "b", || None), None);
            assert_eq!(memo.get(16, "b", || unreachable!()), None);
        }
    }

    /// The complexity of a field may depend on many of its arguments.
    #[test]
    fn arguments_are_read_once_for_the_complexity() {
        let mut arguments = "a0: 7 ".repeat(1000);
        for n in 0..64 {
            arguments += &format!("a{n}: {n} ");
        }
        let document = parse_query(format!("{{ value({arguments}) }}")).unwrap();
        let operation = document.operations.iter().next().unwrap().1;
        let Selection::Field(field) = &operation.node.selection_set.node.items[0].node else {
            unreachable!();
        };
        let registry = registry::Registry::default();
        let ctx = VisitorContext::new(&registry, &document, None, None);
        for n in 0..64 {
            let value = ctx.param_value::<Option<i32>>(&[], &field.node, &format!("a{n}"), None);
            // The first one of a name counts.
            assert_eq!(value.unwrap(), Some(if n == 0 { 7 } else { n }));
        }
        let missing = ctx.param_value::<Option<i32>>(&[], &field.node, "b", None);
        assert_eq!(missing.unwrap(), None);
        let read = NAMES_READ.get();
        assert!(read <= 1064, "{read} names were read of 1064");
    }
}
