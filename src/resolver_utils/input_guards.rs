// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The guards on fields of input objects. Before the arguments of a field are read, the
//! guards of the input fields that the request gives are found, without waiting, and then
//! they are asked in one future.

use std::{collections::VecDeque, pin::Pin};

use graphql_turbo_value::Value as Literal;

use crate::{
    Context, Name, Result, ServerResult, Value,
    context::QueryEnv,
    hash::{HashSet, IndexMap},
    registry::{GuardedInputs, InputGuard, InputGuards, MetaInputValue, MetaTypeName, Text},
    resolver_utils::Call,
};

type Asks<'a> = Pin<Box<dyn Future<Output = ServerResult<()>> + Send + 'a>>;

/// What the request has for an argument or an input field.
#[derive(Clone, Copy)]
enum Given<'a> {
    Literal(&'a Literal),
    /// It is in a variable, or in the representation of an entity.
    Value(&'a Value),
}

fn place_of<T>(of: &T) -> usize {
    std::ptr::from_ref(of).addr()
}

/// Goes through the values that a request gives, and to each variable once for a type. So
/// this takes as long as the request is, however often one of its variables is written.
struct Finder<'a> {
    env: &'a QueryEnv,
    guards: &'a InputGuards,
    /// In the order of the request, with the fields of an object before what is in them.
    found: Vec<&'a InputGuard>,
    /// Where each of these is, as one is asked once however many objects have its field.
    known: HashSet<usize>,
    /// The variables that were looked into, each as a type.
    variables: HashSet<(&'a str, usize)>,
    left: VecDeque<(Given<'a>, &'a GuardedInputs)>,
}

impl<'a> Finder<'a> {
    fn new(env: &'a QueryEnv, guards: &'a InputGuards) -> Self {
        Self {
            env,
            guards,
            found: Vec::new(),
            known: HashSet::default(),
            variables: HashSet::default(),
            left: VecDeque::new(),
        }
    }

    /// Notes a value for a field with this guard, whose type has these fields. A variable
    /// that the request leaves out is no value.
    fn add(
        &mut self,
        given: Given<'a>,
        guard: Option<&'a InputGuard>,
        fields: Option<&'a GuardedInputs>,
    ) {
        let given = match given {
            Given::Literal(Literal::Variable(name)) => {
                let Some(value) = self.env.value_of(name) else {
                    return;
                };
                let is_new = |fields| self.variables.insert((name.as_str(), place_of(fields)));
                match fields.is_none_or(is_new) {
                    true => Some(Given::Value(value)),
                    false => None,
                }
            }
            given => Some(given),
        };
        if let Some(guard) = guard
            && self.known.insert(place_of(guard))
        {
            self.found.push(guard);
        }
        if let (Some(given), Some(fields)) = (given, fields) {
            self.left.push_back((given, fields));
        }
    }

    fn add_field(&mut self, name: &Name, given: Given<'a>, fields: &'a GuardedInputs) {
        if let Some(field) = fields.get(name.as_str()) {
            let ty = field.ty.as_deref();
            let fields = ty.and_then(|ty| self.guards.of_type(ty));
            self.add(given, field.guard.as_ref(), fields);
        }
    }

    /// Looks into all of them. What is not of its type has nothing in it: reading it is an
    /// error.
    fn finish(mut self) -> Vec<&'a InputGuard> {
        while let Some((given, fields)) = self.left.pop_front() {
            match given {
                Given::Literal(Literal::List(items)) => {
                    for item in items {
                        self.add(Given::Literal(item), None, Some(fields));
                    }
                }
                Given::Literal(Literal::Object(object)) => {
                    for (name, value) in object {
                        self.add_field(name, Given::Literal(value), fields);
                    }
                }
                Given::Value(Value::List(items)) => {
                    for item in items {
                        self.add(Given::Value(item), None, Some(fields));
                    }
                }
                Given::Value(Value::Object(object)) => {
                    for (name, value) in object {
                        self.add_field(name, Given::Value(value), fields);
                    }
                }
                Given::Literal(_) | Given::Value(_) => {}
            }
        }
        self.found
    }

    /// Notes the arguments of a field or a directive.
    fn add_arguments(
        &mut self,
        given: impl Iterator<Item = (&'a Name, &'a Literal)>,
        args: &'a IndexMap<Text, MetaInputValue>,
    ) {
        for (name, value) in given {
            if let Some(arg) = args.get(name.as_str()) {
                let ty = MetaTypeName::concrete_typename(arg.ty());
                let fields = self.guards.of_type(ty);
                self.add(Given::Literal(value), arg.guard(), fields);
            }
        }
    }

    /// Notes those of the custom directives of a field.
    fn add_directives(&mut self, ctx: &Context<'a>) {
        let (env, field) = (ctx.schema_env, ctx.item);
        for directive in &field.node.directives {
            let name = directive.node.name.node.as_str();
            if env.custom_directives.contains_key(name)
                && let Some(meta) = env.registry.directives.get(name)
            {
                let given = directive.node.arguments.iter();
                self.add_arguments(
                    given.map(|(name, value)| (&name.node, &value.node)),
                    &meta.args,
                );
            }
        }
    }

    /// Notes those of a field of this type. `false` if there is no such field.
    fn add_field_arguments(&mut self, ctx: &Context<'a>, type_name: &str) -> bool {
        let (env, field) = (ctx.schema_env, ctx.item);
        let field = &field.node;
        let ty = env.registry.types.get(type_name);
        let Some(meta) = ty.and_then(|ty| ty.field_by_name(field.name.node.as_str())) else {
            return false;
        };
        let given = field.arguments.iter();
        self.add_arguments(
            given.map(|(name, value)| (&name.node, &value.node)),
            meta.args(),
        );
        true
    }
}

/// Asks them one after the other. The first that refuses is the error, and the next ones
/// are not asked.
async fn check_all<'a>(guards: Vec<&'a InputGuard>, ctx: &'a Context<'a>) -> Result<()> {
    for guard in guards {
        guard.check(ctx).await?;
    }
    Ok(())
}

/// Asks the guards for what the request has as arguments of a field of this type. Without
/// a type nothing gets past them.
pub(super) fn guard_arguments<'a>(ctx: &'a Context<'a>, type_name: Option<&str>) -> Call<'a> {
    let mut finder = Finder::new(ctx.query_env, &ctx.schema_env.registry.input_guards);
    if !type_name.is_some_and(|name| finder.add_field_arguments(ctx, name)) {
        return Call::refuse(ctx);
    }
    let guards = finder.finish();
    match guards.is_empty() {
        true => Call::none(),
        false => Call::check(check_all(guards, ctx)),
    }
}

/// All of these, if there are any, in a future that is not on the stack below the field.
fn ask<'a>(guards: Vec<&'a InputGuard>, ctx: &'a Context<'a>) -> Option<Asks<'a>> {
    (!guards.is_empty()).then(|| -> Asks<'a> {
        Box::pin(async move {
            let call = Call::check(check_all(guards, ctx));
            call.wait(ctx).await.map(drop)
        })
    })
}

/// Asks the guards for what the custom directives of a field have, before they are made.
#[inline]
pub(super) fn guard_directives<'a>(ctx: &'a Context<'a>) -> Option<Asks<'a>> {
    let guards = &ctx.schema_env.registry.input_guards;
    if guards.is_empty() {
        return None;
    }
    let mut finder = Finder::new(ctx.query_env, guards);
    finder.add_directives(ctx);
    ask(finder.finish(), ctx)
}

/// Asks the guards for what a field of a subscription and its custom directives have. This
/// is where it starts: they are not asked at each event.
pub(crate) fn guard_subscription<'a>(ctx: &'a Context<'a>) -> Option<Asks<'a>> {
    let registry = &ctx.schema_env.registry;
    if registry.input_guards.is_empty() {
        return None;
    }
    let mut finder = Finder::new(ctx.query_env, &registry.input_guards);
    finder.add_directives(ctx);
    if let Some(root) = &registry.subscription_type {
        finder.add_field_arguments(ctx, root);
    }
    ask(finder.finish(), ctx)
}

/// Asks the guards for what the representations of an entity have that one call of a resolver
/// takes, each once. They do not say which resolver they are for, so that what any of them
/// takes is guarded.
pub(super) fn guard_entities<'a>(
    ctx: &'a Context<'a>,
    typename: &str,
    representations: impl Iterator<Item = &'a IndexMap<Name, Value>> + Clone,
) -> Option<Asks<'a>> {
    let guards = &ctx.schema_env.registry.input_guards;
    let mut finder = Finder::new(ctx.query_env, guards);
    let mut unlisted = Vec::new();
    for (name, ty) in guards.of_entity(typename) {
        let mut values = representations
            .clone()
            .filter_map(|params| params.get(&**name));
        if let Some(fields) = guards.of_type(ty) {
            for value in values {
                finder.add(Given::Value(value), None, Some(fields));
            }
        } else if let Some(first) = values.next()
            && let Some(guards) = guards.of_unlisted(ty)
        {
            let values: Vec<_> = std::iter::once(first).chain(values).collect();
            unlisted.push((ty, guards, values));
        }
    }
    let found = finder.finish();
    if unlisted.is_empty() {
        return ask(found, ctx);
    }
    Some(Box::pin(async move {
        if let Some(asks) = ask(found, ctx) {
            asks.await?;
        }
        for (ty, guards, values) in unlisted {
            let mut finder = Finder::new(ctx.query_env, &guards);
            for value in values {
                finder.add(Given::Value(value), None, guards.of_type(ty));
            }
            for guard in finder.finish() {
                Call::check(guard.check(ctx)).wait(ctx).await?;
            }
        }
        Ok(())
    }))
}
