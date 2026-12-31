// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::fmt::{Error, Result as FmtResult, Write};

use graphql_turbo_value::{ConstValue, Value};

use crate::{
    Name, Positioned, Variables,
    error::SECRET,
    hash::{HashMap, HashSet, IndexMap},
    parser::{
        types::{
            Directive, ExecutableDocument, OperationType, Selection, SelectionSet,
            VariableDefinition,
        },
        with_stack,
    },
    registry::{
        MetaInputValue, MetaType, MetaTypeName, Registry, Text, export_sdl::escape_string,
        federation,
    },
};

/// How many bytes the values of variables may take where they are written again.
const REPEATED_MAX: usize = 4096;

impl Registry {
    /// Writes a document with the values of its variables in their places, and
    /// without those of secret arguments and input fields.
    ///
    /// Each value is written once, and again up to [`REPEATED_MAX`] bytes in all.
    /// Further uses are written as the variable, so the text grows with what was
    /// sent, and not with the uses times the values.
    pub(crate) fn stringify_exec_doc(
        &self,
        variables: &Variables,
        doc: &ExecutableDocument,
    ) -> Result<String, Error> {
        let mut printer = Printer::new(self, variables);

        // A fragment does not say which operation it is for.
        for (_, operation) in doc.operations.iter() {
            for definition in &operation.node.variable_definitions {
                if let Some(value) = &definition.node.default_value {
                    printer
                        .defaults
                        .entry(&definition.node.name.node)
                        .or_insert(&value.node);
                }
            }
        }
        let mut output = String::new();
        for (name, fragment) in &doc.fragments {
            let on = &fragment.node.type_condition.node.on.node;
            write_description(&mut output, &fragment.node.description)?;
            write!(output, "fragment {name} on {on}")?;
            printer.directives(&mut output, &fragment.node.directives)?;
            output.push(' ');
            printer.selection_set(
                &mut output,
                &fragment.node.selection_set.node,
                self.types.get(on.as_str()),
            )?;
            output.push_str("\n\n");
        }

        // What is secret among the variables is known after all of their uses.
        let mut bodies = Vec::new();
        for (_, operation) in doc.operations.iter() {
            let operation = &operation.node;
            printer.defaults = operation
                .variable_definitions
                .iter()
                .filter_map(|definition| {
                    let value = definition.node.default_value.as_ref()?;
                    Some((&definition.node.name.node, &value.node))
                })
                .collect();
            let mut body = String::new();
            printer.directives(&mut body, &operation.directives)?;
            body.push(' ');
            printer.selection_set(
                &mut body,
                &operation.selection_set.node,
                self.root_type(operation.ty),
            )?;
            bodies.push(body);
        }

        for (at, ((name, operation), body)) in doc.operations.iter().zip(bodies).enumerate() {
            if at > 0 {
                output.push_str("\n\n");
            }
            write_description(&mut output, &operation.node.description)?;
            write!(output, "{}", operation.node.ty)?;
            if let Some(name) = name {
                write!(output, " {name}")?;
            }
            if !operation.node.variable_definitions.is_empty() {
                if name.is_none() {
                    output.push(' ');
                }
                printer.variable_definitions(&mut output, &operation.node.variable_definitions)?;
            }
            output.push_str(&body);
        }
        Ok(output)
    }

    /// Whether a document uses a variable in a place that is secret. It is only
    /// asked about one with a wrong value.
    pub(crate) fn is_secret_variable(&self, doc: &ExecutableDocument, name: &Name) -> bool {
        // Without the values of variables, so that a document which uses a long one
        // many times is not a long text.
        let variables = Variables::default();
        let mut printer = Printer::new(self, &variables);
        let fragments = doc.fragments.values().map(|fragment| {
            let fragment = &fragment.node;
            let on = Some(&fragment.type_condition.node.on.node);
            let ty = on.and_then(|on| self.types.get(on.as_str()));
            (&fragment.directives, &fragment.selection_set, ty)
        });
        let operations = doc.operations.iter().map(|(_, operation)| {
            let operation = &operation.node;
            let ty = self.root_type(operation.ty);
            (&operation.directives, &operation.selection_set, ty)
        });
        let mut text = String::new();
        for (directives, selection_set, ty) in fragments.chain(operations) {
            text.clear();
            let written = printer
                .directives(&mut text, directives)
                .and_then(|()| printer.selection_set(&mut text, &selection_set.node, ty));
            // What cannot be looked through may have it.
            if written.is_err() || printer.secrets.contains(name) {
                return true;
            }
        }
        false
    }

    fn root_type(&self, ty: OperationType) -> Option<&MetaType> {
        let name = match ty {
            OperationType::Query => Some(&self.query_type),
            OperationType::Mutation => self.mutation_type.as_ref(),
            OperationType::Subscription => self.subscription_type.as_ref(),
        };
        name.and_then(|name| self.types.get(name))
    }

    /// The fields of an input object, given a type that may be a list of it.
    fn input_fields(&self, ty: &str) -> Option<&IndexMap<Text, MetaInputValue>> {
        match self.types.get(MetaTypeName::concrete_typename(ty)) {
            Some(MetaType::InputObject { input_fields, .. }) => Some(input_fields),
            _ => None,
        }
    }
}

struct Printer<'a> {
    registry: &'a Registry,
    variables: &'a Variables,
    /// Of the variables that have one, in what is written now.
    defaults: HashMap<&'a Name, &'a ConstValue>,
    /// The variables that are used in a secret place.
    secrets: HashSet<&'a Name>,
    /// What the variables that may hold objects are used as. If that is more than one
    /// thing, it is none of them.
    uses: HashMap<&'a Name, Option<Inside<'a>>>,
    /// How long the text of each value of a variable was that is written already.
    /// Two operations may have other defaults for one name, so it is the value that
    /// counts, by its address.
    written: HashMap<*const ConstValue, usize>,
    /// What is left of [`REPEATED_MAX`].
    repeated_left: usize,
}

/// What is known of the place that a value is for.
#[derive(Clone, Copy, Default)]
struct Place<'a> {
    is_secret: bool,
    inside: Inside<'a>,
}

impl Place<'_> {
    /// It is also what a place is that the schema does not have: the name may be that of
    /// a secret one, not written right.
    const SECRET: Self = Self {
        is_secret: true,
        inside: Inside::Unmarked,
    };
}

/// What is known of the objects in a value, which may be in lists.
#[derive(Clone, Copy, Default)]
enum Inside<'a> {
    /// Nothing in it is secret.
    #[default]
    Unmarked,
    /// It is an input object with these fields.
    Fields(&'a IndexMap<Text, MetaInputValue>),
    /// It is a representation of an entity, which says itself what it is.
    Representation,
    /// It is a representation for resolvers that take these arguments. The schema does
    /// not have the types of all of them.
    Params(&'a IndexMap<Text, MetaInputValue>),
}

impl Inside<'_> {
    fn is_same(self, other: Self) -> bool {
        match (self, other) {
            (Self::Unmarked, Self::Unmarked) | (Self::Representation, Self::Representation) => true,
            (Self::Fields(a), Self::Fields(b)) | (Self::Params(a), Self::Params(b)) => {
                std::ptr::eq(a, b)
            }
            _ => false,
        }
    }
}

impl<'a> Printer<'a> {
    fn new(registry: &'a Registry, variables: &'a Variables) -> Self {
        Self {
            registry,
            variables,
            defaults: HashMap::default(),
            secrets: HashSet::default(),
            uses: HashMap::default(),
            written: HashMap::default(),
            repeated_left: REPEATED_MAX,
        }
    }

    fn place(&self, input: Option<&'a MetaInputValue>) -> Place<'a> {
        input.map_or(Place::SECRET, |input| Place {
            is_secret: input.is_secret(),
            inside: self.inside(input.ty()),
        })
    }

    fn inside(&self, ty: &str) -> Inside<'a> {
        let fields = self.registry.input_fields(ty);
        fields.map_or(Inside::Unmarked, Inside::Fields)
    }

    fn field_place(&self, object: Place<'a>, name: &Name) -> Place<'a> {
        match object.inside {
            Inside::Unmarked | Inside::Representation => Place::default(),
            Inside::Fields(fields) => self.place(fields.get(name.as_str())),
            // It is what says whose representation this is, and no resolver takes it.
            Inside::Params(_) if name == "__typename" => Place::default(),
            Inside::Params(params) => match params.get(name.as_str()) {
                // What is in it cannot be told.
                Some(param) if self.registry.concrete_type_by_name(param.ty()).is_none() => {
                    Place::SECRET
                }
                param => self.place(param),
            },
        }
    }

    /// The place of a representation with this `__typename`. All of it is secret if
    /// nobody knows what the resolver for it takes.
    fn entity_place(&self, typename: Option<&str>) -> Place<'a> {
        let registry = self.registry;
        let Some(typename) = typename else {
            return Place::SECRET;
        };
        if let Some(params) = registry.entity_params.get(typename) {
            return Place {
                is_secret: false,
                inside: Inside::Params(params),
            };
        }
        // The one resolver of a dynamic schema has no arguments of its own to mark.
        let is_unmarked = registry.entity_params.is_empty()
            && registry
                .types
                .get(federation::ENTITY)
                .is_some_and(|entity| entity.is_possible_type(typename));
        if is_unmarked {
            Place::default()
        } else {
            Place::SECRET
        }
    }

    fn representation(&self, value: &Value) -> Place<'a> {
        let typename = match value {
            Value::Null => return Place::default(),
            Value::Object(object) => match object.get("__typename") {
                Some(Value::String(typename)) => Some(typename.as_str()),
                Some(Value::Variable(name)) => match self.variable(name) {
                    Some(ConstValue::String(typename)) => Some(typename.as_str()),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        };
        self.entity_place(typename)
    }

    fn const_representation(&self, value: &ConstValue) -> Place<'a> {
        let typename = match value {
            ConstValue::Null => return Place::default(),
            ConstValue::Object(object) => match object.get("__typename") {
                Some(ConstValue::String(typename)) => Some(typename.as_str()),
                _ => None,
            },
            _ => None,
        };
        self.entity_place(typename)
    }

    /// Remembers what a variable is used as, for its default.
    fn keep_use(&mut self, name: &'a Name, inside: Inside<'a>) {
        if matches!(inside, Inside::Unmarked) {
            return;
        }
        let used = self.uses.entry(name).or_insert(Some(inside));
        if used.is_some_and(|used| !used.is_same(inside)) {
            *used = None;
        }
    }

    /// The place of the default of a variable, which is known after all of its uses.
    fn default_place(&self, name: &Name, ty: &str) -> Place<'a> {
        let is_secret = self.secrets.contains(name);
        match (self.inside(ty), self.uses.get(name)) {
            // The type of a variable in a representation may say nothing.
            (Inside::Unmarked, Some(Some(inside))) => Place {
                is_secret,
                inside: *inside,
            },
            (Inside::Unmarked, Some(None)) => Place::SECRET,
            (inside, _) => Place { is_secret, inside },
        }
    }

    /// The value of a variable, which has none if the request leaves it out and
    /// it has no default.
    fn variable(&self, name: &Name) -> Option<&'a ConstValue> {
        self.variables
            .get(name)
            .or_else(|| self.defaults.get(name).copied())
    }

    fn is_left_out(&self, value: &Value) -> bool {
        matches!(value, Value::Variable(name) if self.variable(name).is_none())
    }

    fn variable_definitions(
        &mut self,
        output: &mut String,
        definitions: &'a [Positioned<VariableDefinition>],
    ) -> FmtResult {
        output.push('(');
        for (at, definition) in definitions.iter().map(|it| &it.node).enumerate() {
            if at > 0 {
                output.push_str(", ");
            }
            let ty = &definition.var_type.node;
            write_description(output, &definition.description)?;
            write!(output, "${}: {ty}", definition.name.node)?;
            if let Some(value) = &definition.default_value {
                output.push_str(" = ");
                let place = self.default_place(&definition.name.node, &ty.to_string());
                self.const_value(output, &value.node, place)?;
            }
            self.directives(output, &definition.directives)?;
        }
        output.push(')');
        Ok(())
    }

    fn directives(
        &mut self,
        output: &mut String,
        directives: &'a [Positioned<Directive>],
    ) -> FmtResult {
        for directive in directives {
            let name = &directive.node.name.node;
            let args = self.registry.directives.get(name.as_str());
            write!(output, " @{name}")?;
            self.arguments(
                output,
                &directive.node.arguments,
                args.map(|directive| &directive.args),
                false,
            )?;
        }
        Ok(())
    }

    fn arguments(
        &mut self,
        output: &mut String,
        arguments: &'a [(Positioned<Name>, Positioned<Value>)],
        inputs: Option<&'a IndexMap<Text, MetaInputValue>>,
        are_representations: bool,
    ) -> FmtResult {
        let mut is_empty = true;
        for (name, value) in arguments {
            let mut place = self.place(inputs.and_then(|inputs| inputs.get(name.node.as_str())));
            if are_representations {
                place.inside = Inside::Representation;
            }
            if !place.is_secret && self.is_left_out(&value.node) {
                continue;
            }
            output.push_str(if is_empty { "(" } else { ", " });
            is_empty = false;
            write!(output, "{}: ", name.node)?;
            self.value(output, &value.node, place)?;
        }
        if !is_empty {
            output.push(')');
        }
        Ok(())
    }

    fn value(&mut self, output: &mut String, value: &'a Value, place: Place<'a>) -> FmtResult {
        let place = match (place.inside, value) {
            (Inside::Representation, Value::List(_) | Value::Variable(_)) => place,
            (Inside::Representation, _) => self.representation(value),
            _ => place,
        };
        if place.is_secret {
            self.keep_secret(value);
            return write!(output, "\"{SECRET}\"");
        }
        match value {
            Value::Variable(name) => {
                self.keep_use(name, place.inside);
                match self.variable(name) {
                    Some(value) => self.variable_value(output, name, value, place),
                    None => {
                        output.push_str("null");
                        Ok(())
                    }
                }
            }
            Value::List(items) => {
                output.push('[');
                for (at, item) in items.iter().enumerate() {
                    if at > 0 {
                        output.push_str(", ");
                    }
                    self.value(output, item, place)?;
                }
                output.push(']');
                Ok(())
            }
            Value::Object(object) => {
                output.push('{');
                let mut is_first = true;
                for (name, value) in object {
                    let place = self.field_place(place, name);
                    if !place.is_secret && self.is_left_out(value) {
                        continue;
                    }
                    if !is_first {
                        output.push_str(", ");
                    }
                    is_first = false;
                    write!(output, "{name}: ")?;
                    self.value(output, value, place)?;
                }
                output.push('}');
                Ok(())
            }
            _ => write!(output, "{value}"),
        }
    }

    /// Writes the value of a variable where it is used, or the variable if that
    /// would repeat too much.
    fn variable_value(
        &mut self,
        output: &mut String,
        name: &Name,
        value: &'a ConstValue,
        place: Place<'a>,
    ) -> FmtResult {
        let address = std::ptr::from_ref(value);
        let written = self.written.get(&address).copied();
        if written.is_some_and(|len| len > self.repeated_left) {
            return write!(output, "${name}");
        }
        let before = output.len();
        self.const_value(output, value, place)?;
        let len = output.len() - before;
        if written.is_some() {
            // It may be longer than before, where more of it was secret.
            self.repeated_left = self.repeated_left.saturating_sub(len);
        } else {
            self.written.insert(address, len);
        }
        Ok(())
    }

    fn const_value(&self, output: &mut String, value: &ConstValue, place: Place<'a>) -> FmtResult {
        let place = match (place.inside, value) {
            (Inside::Representation, ConstValue::List(_)) => place,
            (Inside::Representation, _) => self.const_representation(value),
            _ => place,
        };
        if place.is_secret {
            return write!(output, "\"{SECRET}\"");
        }
        // Nothing in it can be secret otherwise.
        if matches!(place.inside, Inside::Unmarked) {
            return write!(output, "{value}");
        }
        match value {
            ConstValue::List(items) => {
                output.push('[');
                for (at, item) in items.iter().enumerate() {
                    if at > 0 {
                        output.push_str(", ");
                    }
                    self.const_value(output, item, place)?;
                }
                output.push(']');
                Ok(())
            }
            ConstValue::Object(object) => {
                output.push('{');
                for (at, (name, value)) in object.iter().enumerate() {
                    if at > 0 {
                        output.push_str(", ");
                    }
                    write!(output, "{name}: ")?;
                    self.const_value(output, value, self.field_place(place, name))?;
                }
                output.push('}');
                Ok(())
            }
            _ => write!(output, "{value}"),
        }
    }

    /// Remembers the variables in a secret value, so that their defaults are not
    /// written either.
    fn keep_secret(&mut self, value: &'a Value) {
        match value {
            Value::Variable(name) => {
                self.secrets.insert(name);
            }
            Value::List(items) => items.iter().for_each(|item| self.keep_secret(item)),
            Value::Object(object) => object.values().for_each(|value| self.keep_secret(value)),
            _ => {}
        }
    }

    fn selection_set(
        &mut self,
        output: &mut String,
        selection_set: &'a SelectionSet,
        parent_type: Option<&'a MetaType>,
    ) -> FmtResult {
        let types = &self.registry.types;
        output.push('{');
        for selection in selection_set.items.iter().map(|selection| &selection.node) {
            output.push(' ');
            match selection {
                Selection::Field(field) => {
                    let field = &field.node;
                    if let Some(alias) = &field.alias {
                        write!(output, "{}: ", alias.node)?;
                    }
                    write!(output, "{}", field.name.node)?;
                    let meta = parent_type.and_then(|ty| ty.field_by_name(&field.name.node));
                    let are_representations = field.name.node == federation::ENTITIES_FIELD
                        && parent_type.is_some_and(|ty| ty.name() == self.registry.query_type);
                    self.arguments(
                        output,
                        &field.arguments,
                        meta.map(super::MetaField::args),
                        are_representations,
                    )?;
                    self.directives(output, &field.directives)?;
                    if field.selection_set.node.is_given() {
                        output.push(' ');
                        let ty = meta
                            .and_then(|meta| types.get(MetaTypeName::concrete_typename(meta.ty())));
                        with_stack!(self.selection_set(output, &field.selection_set.node, ty))?;
                    }
                }
                Selection::FragmentSpread(spread) => {
                    write!(output, "...{}", spread.node.fragment_name.node)?;
                    self.directives(output, &spread.node.directives)?;
                }
                Selection::InlineFragment(fragment) => {
                    let fragment = &fragment.node;
                    output.push_str("...");
                    let ty = match &fragment.type_condition {
                        Some(condition) => {
                            write!(output, " on {}", condition.node.on.node)?;
                            types.get(condition.node.on.node.as_str())
                        }
                        None => parent_type,
                    };
                    self.directives(output, &fragment.directives)?;
                    output.push(' ');
                    with_stack!(self.selection_set(output, &fragment.selection_set.node, ty))?;
                }
            }
        }
        output.push_str(" }");
        Ok(())
    }
}

fn write_description(output: &mut String, description: &Option<Positioned<String>>) -> FmtResult {
    match description {
        Some(description) => write!(output, "\"{}\" ", escape_string(&description.node)),
        None => Ok(()),
    }
}

#[cfg(test)]
#[allow(clippy::diverging_sub_expression)]
mod tests {
    use super::*;
    use crate::{
        Value,
        parser::parse_query,
        registry::{MetaDirective, MetaField},
        *,
    };

    /// A schema with a type `T`, the root of queries, that has fields with these
    /// arguments, and with directives that have these.
    fn knowing(fields: &[(&str, &[&str])], directives: &[(&str, &[&str])]) -> Registry {
        struct T;

        #[Object(internal)]
        impl T {
            async fn e(&self) -> i32 {
                0
            }
        }

        let args = |names: &[&str]| -> IndexMap<Text, MetaInputValue> {
            let args = names.iter().map(|name| (*name).to_owned());
            args.map(|name| (name.clone().into(), MetaInputValue::new(name, "JSON")))
                .collect()
        };
        let mut registry = Registry::default();
        T::create_type_info(&mut registry);
        registry.query_type = "T".into();
        let Some(MetaType::Object { fields: known, .. }) = registry.types.get_mut("T") else {
            unreachable!()
        };
        for (name, names) in fields {
            let mut field = MetaField::new((*name).to_owned(), "T");
            field.set_args(args(names));
            known.insert((*name).to_owned().into(), field);
        }
        for (name, names) in directives {
            let directive = MetaDirective {
                name: (*name).to_owned().into(),
                description: None,
                locations: Vec::new(),
                args: args(names),
                is_repeatable: false,
                deprecation: Default::default(),
                visible: None,
                composable: None,
            };
            registry
                .directives
                .insert(directive.name.clone(), directive);
        }
        registry
    }

    #[test]
    fn an_empty_selection_set_is_printed() {
        let registry = knowing(&[("c", &[])], &[]);
        for (query, text) in [
            ("{}", "query { }"),
            ("{ c {} e }", "query { c { } e }"),
            (
                "{ ... {} ...F } fragment F on T {}",
                "fragment F on T { }\n\nquery { ... { } ...F }",
            ),
        ] {
            let print = |query| {
                let document = parse_query(query).unwrap();
                registry.stringify_exec_doc(&Default::default(), &document)
            };
            assert_eq!(print(query).unwrap(), text);
            assert_eq!(print(text).unwrap(), text);
        }
    }

    #[test]
    fn test_stringify() {
        let registry = knowing(&[("c", &["a", "b"]), ("value", &["input"])], &[]);
        let doc = parse_query(
            r#"
            query Abc {
              a b c(a:1,b:2) {
                d e f
              }
            }
        "#,
        )
        .unwrap();
        assert_eq!(
            registry
                .stringify_exec_doc(&Default::default(), &doc)
                .unwrap(),
            r#"query Abc { a b c(a: 1, b: 2) { d e f } }"#
        );

        let doc = parse_query(
            r#"
            query Abc($a:Int) {
              value(input:$a)
            }
        "#,
        )
        .unwrap();
        assert_eq!(
            registry
                .stringify_exec_doc(
                    &Variables::from_value(value! ({
                        "a": 10,
                    })),
                    &doc
                )
                .unwrap(),
            r#"query Abc($a: Int) { value(input: 10) }"#
        );
    }

    #[track_caller]
    fn check(registry: &Registry, variables: Value, query: &str, expected: &str) {
        let text = registry
            .stringify_exec_doc(
                &Variables::from_value(variables),
                &parse_query(query).unwrap(),
            )
            .unwrap();
        assert_eq!(text, expected);
        // It is a document again, which is written the same.
        let again = registry
            .stringify_exec_doc(&Variables::default(), &parse_query(&text).unwrap())
            .unwrap();
        assert_eq!(again, text);
    }

    #[test]
    fn test_stringify_keeps_the_order() {
        check(
            &Registry::default(),
            Value::Null,
            "query F { a } fragment C on T { a } query D { a } \
             fragment A on T { a } query E { a } fragment B on T { a }",
            "fragment C on T { a }\n\nfragment A on T { a }\n\nfragment B on T { a }\n\n\
             query F { a }\n\nquery D { a }\n\nquery E { a }",
        );
    }

    #[test]
    fn test_stringify_everything() {
        let registry = knowing(
            &[("a", &["b", "c", "d"])],
            &[
                ("d", &["e"]),
                ("include", &["if"]),
                ("skip", &["if"]),
                ("x", &["y"]),
                ("z", &["a"]),
            ],
        );
        check(
            &registry,
            Value::Null,
            "mutation($a:Int@x(y:1),$b:[[E!]!]=[[A,B],[]]@z)@d(e:1)@f{a}",
            "mutation ($a: Int @x(y: 1), $b: [[E!]!] = [[A, B], []] @z) @d(e: 1) @f { a }",
        );
        check(
            &registry,
            Value::Null,
            "subscription S @live { a: b @skip(if: true) { ...F @x ...@include(if:false){c} \
             ... on T @y { d } } } fragment F on T @z(a: [1]) { e }",
            "fragment F on T @z(a: [1]) { e }\n\n\
             subscription S @live { a: b @skip(if: true) { ...F @x ... @include(if: false) { c } \
             ... on T @y { d } } }",
        );
        check(
            &registry,
            Value::Null,
            r#"{ a(b: """
                 one "two"
                   three\
               """, c: "\u001f\u007f\t", d: [[1.5, -2], [], [{e: null, f: [X]}]]) }"#,
            r#"query { a(b: "one \"two\"\n  three\\", c: "\u001f\u007f\t", d: [[1.5, -2], [], [{e: null, f: [X]}]]) }"#,
        );
    }

    #[test]
    fn test_stringify_variables() {
        let registry = knowing(
            &[
                ("b", &["a"]),
                ("d", &["a", "c"]),
                ("f", &["a", "c", "d", "l", "o"]),
                ("g", &["d"]),
            ],
            &[("include", &["if"])],
        );
        // One that is left out has its default. Without one, what it is the
        // value of is not there either, but the place in a list is.
        check(
            &registry,
            value!({ "a": { "b": [1, "x"] } }),
            "query ($a: A, $c: Int = 3, $d: Int) \
             { f(a: $a, c: $c, d: $d, l: [$c, $d], o: { c: $c, d: $d }) g(d: $d) \
             h @include(if: $a) }",
            "query ($a: A, $c: Int = 3, $d: Int) \
             { f(a: {b: [1, \"x\"]}, c: 3, l: [3, null], o: {c: 3}) g \
             h @include(if: {b: [1, \"x\"]}) }",
        );
        check(
            &registry,
            Value::Null,
            "query A($a: Int = 1) { b(a: $a) ...F } query B($c: Int = 2) { ...F } \
             fragment F on T { d(a: $a, c: $c) }",
            "fragment F on T { d(a: 1, c: 2) }\n\n\
             query A($a: Int = 1) { b(a: 1) ...F }\n\nquery B($c: Int = 2) { ...F }",
        );
    }

    #[test]
    fn test_stringify_repeated_variables() {
        let registry = knowing(&[("a", &["x"]), ("b", &["o", "x"])], &[]);
        let text = |variables: Value, query: &str| {
            registry
                .stringify_exec_doc(
                    &Variables::from_value(variables),
                    &parse_query(query).unwrap(),
                )
                .unwrap()
        };

        // 2,000 bytes with the quotes. So it is there once, twice more, and then only
        // what is short.
        let long = "x".repeat(1_998);
        assert_eq!(
            text(
                value!({ "v": long.clone(), "n": 7 }),
                "query ($v: String, $n: Int) { a(x: [$v, $v, $v, $v, $n, $n]) b(o: { v: $v }) }",
            ),
            format!(
                "query ($v: String, $n: Int) \
                 {{ a(x: [\"{long}\", \"{long}\", \"{long}\", $v, 7, 7]) b(o: {{v: $v}}) }}"
            ),
        );

        // The first use has the value, however long it is, also that of a default,
        // which each operation has its own of.
        let (one, two) = ("1".repeat(5_000), "2".repeat(5_000));
        assert_eq!(
            text(
                Value::Null,
                &format!(
                    "query A($v: String = \"{one}\") {{ a(x: $v) b(x: $v) }} \
                     query B($v: String = \"{two}\") {{ a(x: $v) b(x: $v) }}"
                ),
            ),
            format!(
                "query A($v: String = \"{one}\") {{ a(x: \"{one}\") b(x: $v) }}\n\n\
                 query B($v: String = \"{two}\") {{ a(x: \"{two}\") b(x: $v) }}"
            ),
        );

        // 1,000 uses of 10,000 bytes.
        let long = "x".repeat(10_000);
        let query = format!("query($v: String!) {{ a(x: [{}]) }}", "$v,".repeat(1_000));
        let sent = query.len() + long.len();
        let text = text(value!({ "v": long }), &query);
        assert!(text.len() < 2 * sent, "{} for {sent}", text.len());
    }

    #[test]
    fn test_stringify_descriptions() {
        let text = |query: &str| {
            Registry::default()
                .stringify_exec_doc(&Default::default(), &parse_query(query).unwrap())
                .unwrap()
        };
        let query = concat!(
            "\"A \\\"fragment\\\"\" fragment F on Query { a }\n\n",
            "\"An operation\" query A(\"A variable\" $a: Int = 1, $b: Int) { ...F }",
        );
        assert_eq!(text(query), query);
        // It is read as it was written.
        assert_eq!(text(&text(query)), query);
        assert_eq!(
            text("\"\"\"\n  One\n  two\n\"\"\" query (\"b\" $a: Int) { a }"),
            "\"One\\ntwo\" query (\"b\" $a: Int) { a }"
        );
        assert_eq!(text("{ a }"), "query { a }");
    }

    #[test]
    fn test_stringify_secret() {
        #[derive(InputObject)]
        #[graphql(internal)]
        struct MyInput {
            v1: i32,
            #[graphql(secret)]
            v2: i32,
            v3: MyInput2,
        }

        #[derive(InputObject)]
        #[graphql(internal)]
        struct MyInput2 {
            v4: i32,
            #[graphql(secret)]
            v5: i32,
        }

        struct Query;

        #[Object(internal)]
        #[allow(unreachable_code, unused_variables)]
        impl Query {
            async fn value(&self, a: i32, #[graphql(secret)] b: i32, c: MyInput) -> i32 {
                todo!()
            }
        }

        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let registry = schema.registry();
        let s = registry
            .stringify_exec_doc(
                &Default::default(),
                &parse_query(
                    r#"
            {
                value(a: 10, b: 20, c: { v1: 1, v2: 2, v3: { v4: 4, v5: 5}})
            }
        "#,
                )
                .unwrap(),
            )
            .unwrap();
        assert_eq!(
            s,
            r#"query { value(a: 10, b: "<secret>", c: {v1: 1, v2: "<secret>", v3: {v4: 4, v5: "<secret>"}}) }"#
        );

        // However it gets there.
        let variables = value!({
            "b": "hidden",
            "c": { "v2": "hidden", "v3": [{ "v4": 4, "v5": "hidden" }], "v6": "hidden" },
        });
        for (query, expected) in [
            (
                "query ($b: Int, $c: C) { ... { value(b: $b, c: $c) } }",
                "query ($b: Int, $c: C) { ... { value(b: \"<secret>\", \
                 c: {v2: \"<secret>\", v3: [{v4: 4, v5: \"<secret>\"}], v6: \"<secret>\"}) } }",
            ),
            (
                "{ value(c: [{ v2: $b }, { v3: { v5: $d } }]) }",
                "query { value(c: [{v2: \"<secret>\"}, {v3: {v5: \"<secret>\"}}]) }",
            ),
            (
                "query ($d: Int = 1, $e: MyInput = {v1: 1, v2: 2}, $f: Int = 3) \
                 { ...F value(a: $f, c: $e) } fragment F on Query { value(b: $d) }",
                "fragment F on Query { value(b: \"<secret>\") }\n\n\
                 query ($d: Int = \"<secret>\", $e: MyInput = {v1: 1, v2: \"<secret>\"}, \
                 $f: Int = 3) \
                 { ...F value(a: 3, c: {v1: 1, v2: \"<secret>\"}) }",
            ),
            // The schema does not have the argument, so it may be a secret one with
            // another name.
            (
                "query ($b: Int, $d: Int = 1) { value(a: 1, bb: 2, B: $b, d: [$d]) }",
                "query ($b: Int, $d: Int = \"<secret>\") { value(a: 1, bb: \"<secret>\", \
                 B: \"<secret>\", d: \"<secret>\") }",
            ),
            // Nor the field, or what is in it.
            (
                "query ($b: Int) { valeu(a: 1, b: $b) { value(a: 1) } }",
                "query ($b: Int) { valeu(a: \"<secret>\", b: \"<secret>\") \
                 { value(a: \"<secret>\") } }",
            ),
            // Nor the type.
            (
                "{ ... on Qeury { value(a: 1) } }",
                "query { ... on Qeury { value(a: \"<secret>\") } }",
            ),
            // Nor the field of an input object.
            (
                "query ($c: C) { value(c: { v1: 1, V2: 2, v3: { v4: 4, w: { v4: 4 } } }) \
                 b: value(c: $c) }",
                "query ($c: C) { value(c: {v1: 1, V2: \"<secret>\", v3: {v4: 4, \
                 w: \"<secret>\"}}) b: value(c: {v2: \"<secret>\", v3: [{v4: 4, \
                 v5: \"<secret>\"}], v6: \"<secret>\"}) }",
            ),
            // Nor the directive, or its argument.
            (
                "{ value @one(a: 1) @skip(if: true, b: 2) }",
                "query { value @one(a: \"<secret>\") @skip(if: true, b: \"<secret>\") }",
            ),
        ] {
            let doc = parse_query(query).unwrap();
            let text = registry
                .stringify_exec_doc(&Variables::from_value(variables.clone()), &doc)
                .unwrap();
            assert_eq!(text, expected);
        }
    }

    /// A type may say it too.
    #[cfg(feature = "secrecy")]
    #[test]
    fn test_stringify_secret_types() {
        use secrecy::{SecretBox, SecretString};

        #[derive(InputObject)]
        #[graphql(internal)]
        #[allow(dead_code)]
        struct Login {
            password: SecretString,
            pins: Option<std::collections::VecDeque<SecretBox<i32>>>,
        }

        // Without a static table.
        #[derive(InputObject)]
        #[graphql(internal, concrete(name = "Of", params(i32)))]
        #[allow(dead_code)]
        struct Of<T: InputType> {
            key: MaybeUndefined<SecretString>,
            value: T,
        }

        struct Query;

        #[Object(internal)]
        #[allow(unreachable_code, unused_variables)]
        impl Query {
            async fn value(&self, a: SecretString, b: Login, c: Of<i32>) -> i32 {
                todo!()
            }
        }

        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let query =
            r#"{ value(a: "x", b: { password: "x", pins: [1] }, c: { key: "x", value: 1 }) }"#;
        let text = schema
            .registry()
            .stringify_exec_doc(&Default::default(), &parse_query(query).unwrap())
            .unwrap();
        assert_eq!(
            text,
            r#"query { value(a: "<secret>", b: {password: "<secret>", pins: "<secret>"}, c: {key: "<secret>", value: 1}) }"#
        );
    }
}
