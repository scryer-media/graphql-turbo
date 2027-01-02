// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The guards on fields of input objects. Before the arguments of a field are read, the
//! guards of the input fields that the request gives are found, without waiting, and then
//! they are asked in one future.

use std::{
    collections::VecDeque,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError},
};

use graphql_turbo_value::Value as Literal;

use crate::{
    Context, Name, Result, ServerError, ServerResult, Value,
    context::QueryEnv,
    hash::{HashMap, HashSet, IndexMap},
    registry::{GuardedInputs, InputGuard, InputGuards, MetaInputValue, MetaTypeName, Text},
    resolver_utils::Call,
};

type Asks<'a> = Pin<Box<dyn Future<Output = ServerResult<()>> + Send + 'a>>;

/// The numbers of the guards for what a value has. There is a list for the value itself, one
/// for what is right inside it, and so on, and the last one is not empty.
type Levels = Vec<Vec<usize>>;

/// What was found in the variables of a request, each looked into as a type. They stay where
/// they are for as long as the request, and so do the fields of the type, so that the places
/// of both tell which these are. There is nothing for a request without a guarded input.
#[derive(Default)]
pub(crate) struct KnownInputs(Mutex<FoundInputs>);

type FoundInputs = HashMap<(usize, usize), Arc<Levels>>;

impl KnownInputs {
    /// Looks into the value of a variable, unless that was done.
    fn of_variable(
        &self,
        value: &Value,
        fields: &GuardedInputs,
        guards: &InputGuards,
    ) -> Arc<Levels> {
        let known = self.0.lock();
        // The next one is found first and added then, so a panic leaves nothing by halves.
        let mut known = known.unwrap_or_else(PoisonError::into_inner);
        let key = (place_of(value), place_of(fields));
        if let Some(levels) = known.get(&key) {
            return levels.clone();
        }
        let levels = Arc::new(look_into(value, fields, guards));
        known.insert(key, levels.clone());
        levels
    }
}

#[cfg(test)]
thread_local! {
    /// How many lists and objects were looked into.
    static LOOKED_INTO: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Finds the guards for what a value of a type with these fields has, each once. What is not
/// of its type has nothing in it: reading it is an error.
fn look_into(value: &Value, fields: &GuardedInputs, guards: &InputGuards) -> Levels {
    let mut levels = Levels::new();
    let mut known = HashSet::default();
    let mut left = vec![(value, fields)];
    while !left.is_empty() {
        let mut found = Vec::new();
        let mut inside = Vec::new();
        for (value, fields) in left {
            #[cfg(test)]
            LOOKED_INTO.with(|looked| looked.set(looked.get() + 1));
            match value {
                Value::List(items) => {
                    let items = items.iter().filter(|item| has_something_in_it(item));
                    inside.extend(items.map(|item| (item, fields)));
                }
                Value::Object(object) => {
                    for (name, value) in object {
                        let Some(field) = fields.get(name.as_str()) else {
                            continue;
                        };
                        if let Some(guard) = field.guard
                            && known.insert(guard)
                        {
                            found.push(guard);
                        }
                        let fields = field.ty.as_deref().and_then(|ty| guards.of_type(ty));
                        if let Some(fields) = fields
                            && has_something_in_it(value)
                        {
                            inside.push((value, fields));
                        }
                    }
                }
                _ => {}
            }
        }
        levels.push(found);
        left = inside;
    }
    let last = levels.iter().rposition(|level| !level.is_empty());
    levels.truncate(last.map_or(0, |last| last + 1));
    levels
}

fn has_something_in_it(value: &Value) -> bool {
    matches!(value, Value::List(_) | Value::Object(_))
}

/// What the request has for an argument or an input field.
#[derive(Clone)]
enum Given<'a> {
    Literal(&'a Literal, &'a GuardedInputs),
    /// It is in a variable, or in the representation of an entity. The levels before this one
    /// were gone through.
    Found(Arc<Levels>, usize),
}

fn place_of<T>(of: &T) -> usize {
    std::ptr::from_ref(of).addr()
}

/// Goes through the values that a field gives, and to each variable once for a type. What is
/// in a variable was found by the first field that gives it, see [`KnownInputs`]. So all
/// fields together take as long as the request is, and each that gives a variable a few steps
/// for the guards that it has, however long the lists in it are.
struct Finder<'a> {
    env: &'a QueryEnv,
    guards: &'a InputGuards,
    /// In the order of the request, with the fields of an object before what is in them.
    found: Vec<&'a InputGuard>,
    /// Where each of these is, as one is asked once however many objects have its field.
    known: HashSet<usize>,
    /// The variables that were noted, each as a type.
    variables: HashSet<(&'a str, usize)>,
    left: VecDeque<Given<'a>>,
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
        given: &'a Literal,
        guard: Option<&'a InputGuard>,
        fields: Option<&'a GuardedInputs>,
    ) {
        let given = match given {
            Literal::Variable(name) => {
                // Each value is known by where it is, and looked at as a `Value`.
                let Some(value) = self.env.whole_value_of(name) else {
                    return;
                };
                let is_new =
                    |fields: &&_| self.variables.insert((name.as_str(), place_of(*fields)));
                let fields = fields.filter(is_new);
                fields.map(|fields| {
                    let known = self.env.known_inputs();
                    Given::Found(known.of_variable(value, fields, self.guards), 0)
                })
            }
            given => fields.map(|fields| Given::Literal(given, fields)),
        };
        if let Some(guard) = guard {
            self.add_guard(guard);
        }
        self.left.extend(given);
    }

    /// Notes a value that is in no variable.
    fn add_value(&mut self, value: &Value, fields: &GuardedInputs) {
        let levels = look_into(value, fields, self.guards);
        self.left.push_back(Given::Found(Arc::new(levels), 0));
    }

    fn add_guard(&mut self, guard: &'a InputGuard) {
        if self.known.insert(place_of(guard)) {
            self.found.push(guard);
        }
    }

    /// Looks into all of them. What is not of its type has nothing in it: reading it is an
    /// error.
    fn finish(mut self) -> Vec<&'a InputGuard> {
        let guards = self.guards;
        while let Some(given) = self.left.pop_front() {
            match given {
                Given::Literal(Literal::List(items), fields) => {
                    for item in items {
                        self.add(item, None, Some(fields));
                    }
                }
                Given::Literal(Literal::Object(object), fields) => {
                    for (name, value) in object {
                        if let Some(field) = fields.get(name.as_str()) {
                            let guard = field.guard.and_then(|number| guards.guard(number));
                            let ty = field.ty.as_deref();
                            self.add(value, guard, ty.and_then(|ty| guards.of_type(ty)));
                        }
                    }
                }
                Given::Literal(..) => {}
                Given::Found(levels, level) => {
                    let found = levels.get(level).into_iter().flatten();
                    for guard in found.filter_map(|number| guards.guard(*number)) {
                        self.add_guard(guard);
                    }
                    // What is inside is after all that is noted by now, as if it was literal.
                    if level + 1 < levels.len() {
                        self.left.push_back(Given::Found(levels, level + 1));
                    }
                }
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
                self.add(value, arg.guard(), fields);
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

/// The guards for what a representation of an entity has that a resolver takes, each once and
/// with its place. They do not say which resolver they are for, so that what any of them
/// takes is guarded.
fn entity_guards(
    ctx: &Context<'_>,
    typename: &str,
    params: &IndexMap<Name, Value>,
) -> Vec<(usize, InputGuard)> {
    let guards = &ctx.schema_env.registry.input_guards;
    let mut finder = Finder::new(ctx.query_env, guards);
    let mut unlisted = Vec::new();
    for (name, ty) in guards.of_entity(typename) {
        let Some(value) = params.get(&**name) else {
            continue;
        };
        if let Some(fields) = guards.of_type(ty) {
            finder.add_value(value, fields);
        } else if let Some(guards) = guards.of_unlisted(ty) {
            unlisted.push((ty, guards, value));
        }
    }
    // They are not of the schema, but of what is behind the `Arc`.
    let keep = |guard: &InputGuard| (place_of(guard), guard.clone());
    let mut found: Vec<_> = finder.finish().into_iter().map(keep).collect();
    for (ty, guards, value) in unlisted {
        let mut finder = Finder::new(ctx.query_env, &guards);
        if let Some(fields) = guards.of_type(ty) {
            finder.add_value(value, fields);
        }
        for (place, guard) in finder.finish().into_iter().map(keep) {
            if !found.iter().any(|(other, _)| *other == place) {
                found.push((place, guard));
            }
        }
    }
    found
}

/// Asks the guards for what a representation of an entity has that a resolver takes.
pub(super) fn guard_entity<'a>(
    ctx: &'a Context<'a>,
    typename: &str,
    params: &IndexMap<Name, Value>,
) -> Option<Asks<'a>> {
    let guards = entity_guards(ctx, typename, params);
    (!guards.is_empty()).then(|| -> Asks<'a> {
        Box::pin(async move {
            for (_, guard) in guards {
                Call::check(guard.check(ctx)).wait(ctx).await?;
            }
            Ok(())
        })
    })
}

type AsksEach<'a> = Pin<Box<dyn Future<Output = Vec<(usize, ServerError)>> + Send + 'a>>;

/// The same for the numbered representations that one call of a resolver takes: which of them
/// are refused, each with the error of the first of its guards that does not agree. A guard
/// sees the context and not the value, so it is asked once for all that have its field.
pub(super) fn guard_each_entity<'a>(
    ctx: &'a Context<'a>,
    typename: &str,
    representations: impl Iterator<Item = (usize, &'a IndexMap<Name, Value>)>,
) -> Option<AsksEach<'a>> {
    let guards = representations.map(|(at, params)| (at, entity_guards(ctx, typename, params)));
    let guards: Vec<_> = guards.filter(|(_, guards)| !guards.is_empty()).collect();
    if guards.is_empty() {
        return None;
    }
    Some(Box::pin(async move {
        let mut refused = Vec::new();
        // What each that was asked said, by its place.
        let mut said: HashMap<usize, Option<ServerError>> = HashMap::default();
        for (at, guards) in guards {
            for (place, guard) in guards {
                let error = match said.get(&place) {
                    Some(error) => error.clone(),
                    None => {
                        let error = Call::check(guard.check(ctx)).wait(ctx).await.err();
                        // Each has it at its own path.
                        let error = error.map(|error| error.with_path(Vec::new()));
                        said.insert(place, error.clone());
                        error
                    }
                };
                if let Some(error) = error {
                    refused.push((at, error));
                    break;
                }
            }
        }
        refused
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::LOOKED_INTO;
    use crate::{
        Context, EmptyMutation, EmptySubscription, InputObject, Object, Request, Result, Schema,
        Variables, value,
    };

    static ASKED: AtomicUsize = AtomicUsize::new(0);

    fn counts(_: &Context<'_>) -> Result<()> {
        ASKED.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    #[derive(InputObject)]
    #[graphql(internal)]
    struct Filter {
        #[graphql(guard = "counts")]
        secret: Option<bool>,
        inner: Option<Box<Filter>>,
    }

    #[derive(InputObject)]
    #[graphql(internal)]
    struct Open {
        name: Option<bool>,
    }

    struct Row;

    #[Object(internal)]
    impl Row {
        async fn find(&self, filter: Vec<Filter>) -> usize {
            filter.iter().filter(|it| it.secret.is_some()).count()
        }
    }

    struct Query;

    #[Object(internal)]
    impl Query {
        async fn find(&self, filter: Vec<Filter>) -> usize {
            filter.iter().filter(|it| it.inner.is_some()).count()
        }

        async fn open(&self, open: Vec<Open>) -> usize {
            open.iter().filter(|it| it.name.is_some()).count()
        }

        async fn rows(&self) -> Vec<Row> {
            (0..30).map(|_| Row).collect()
        }
    }

    /// The guards are asked for each field, but the values are looked into once.
    #[tokio::test]
    async fn a_variable_is_looked_into_once_for_a_request() {
        let schema = Schema::build(Query, EmptyMutation, EmptySubscription);
        let schema = schema.limit_input_values(10_000_000).finish().unwrap();
        let run = async |query: String, item| {
            let items = vec![item; 100];
            let variables = Variables::from_value(value!({ "it": items }));
            let before = (LOOKED_INTO.get(), ASKED.load(Ordering::Relaxed));
            let response = schema
                .execute(Request::new(query).variables(variables))
                .await;
            assert_eq!(response.errors, []);
            (
                LOOKED_INTO.get() - before.0,
                ASKED.load(Ordering::Relaxed) - before.1,
            )
        };
        let aliases =
            |field: &str| -> String { (0..20).map(|at| format!("a{at}: {field} ")).collect() };
        let item = value!({ "secret": true, "inner": { "secret": false } });
        // The list, its items and what is in each of these.
        let once = 1 + 100 + 100;
        let of = "find(filter: $it)";
        let query = format!("query($it: [Filter!]!) {{ {} }}", aliases(of));
        assert_eq!(run(query, item.clone()).await, (once, 20));
        let query = format!("query($it: [Filter!]!) {{ rows {{ {} }} }}", aliases(of));
        assert_eq!(run(query, item).await, (once, 20 * 30));

        // Nothing in this type has a guard.
        let query = format!("query($it: [Open!]!) {{ {} }}", aliases("open(open: $it)"));
        assert_eq!(run(query, value!({ "name": true })).await, (0, 0));
    }
}
