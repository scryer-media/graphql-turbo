// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What runs before a resolver of a dynamic schema does.

use std::{
    borrow::Cow,
    fmt::{self, Debug, Formatter},
    slice,
    sync::Arc,
};

use futures_util::future::BoxFuture;

use crate::{
    Context, CustomValidator, Guard, InputType, PathSegment, Result, Value,
    error::InputErrorParts,
    parser::__private::plan::Asked,
    resolver_utils::{Source, Supplied, from_read},
};

type AskGuard = dyn for<'a> Fn(&'a Context<'a>) -> BoxFuture<'a, Result<()>> + Send + Sync;

/// The guards of a field, or those of an object for its fields.
#[derive(Clone, Default)]
pub(crate) struct Guards(Vec<Arc<AskGuard>>);

// The types of the registry that hold these were unwind safe before an input value could
// have a guard, and programs may rely on that. A guard is asked through a shared reference,
// so what it keeps between two calls is its own to keep right.
impl std::panic::UnwindSafe for Guards {}
impl std::panic::RefUnwindSafe for Guards {}

impl Guards {
    pub(crate) fn push(&mut self, guard: impl Guard + Send + Sync + 'static) {
        let guard = Arc::new(guard);
        self.0.push(Arc::new(move |ctx| {
            let guard = guard.clone();
            Box::pin(async move { guard.check(ctx).await })
        }));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How they are asked. One of them may look at the object.
    pub(crate) fn asked(&self) -> Asked {
        match self.is_empty() {
            true => Asked::No,
            false => Asked::Each,
        }
    }

    /// Fails if one of them does not agree.
    pub(crate) async fn check(&self, ctx: &Context<'_>) -> Result<()> {
        for ask in &self.0 {
            ask(ctx).await?;
        }
        Ok(())
    }
}

impl Debug for Guards {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Guards").finish_non_exhaustive()
    }
}

enum Step {
    Process(Box<dyn Fn(&mut Value) + Send + Sync>),
    Validate(Box<Check>),
    ValidateItems(Box<Check>),
}

type Check = dyn Fn(&Value) -> Result<(), Box<InputErrorParts>> + Send + Sync;

/// Checks a value as one of `T`. The error does not say the type, which is that of the
/// schema and not the one that it is read as.
fn check_as<T: InputType>(
    validator: impl CustomValidator<T> + Send + Sync + 'static,
) -> Box<Check> {
    Box::new(move |value| {
        let read = from_read(T::read_value(&mut Supplied::uncounted(Source::Lent(value))));
        let checked = read.and_then(|value| {
            let checked = validator.check(&value);
            checked.map_err(|err| err.hide_if_secret(&value))
        });
        checked.map_err(|err| err.parts.without_type(&T::type_name()))
    })
}

/// Checks the items that are not null. One value stands for a list of it.
fn check_items(check: &Check, value: &Value) -> Result<(), Box<InputErrorParts>> {
    let items = match value {
        Value::List(items) => items,
        value => slice::from_ref(value),
    };
    for (index, item) in items.iter().enumerate() {
        if matches!(item, Value::Null) {
            continue;
        }
        check(item).map_err(|mut error| {
            error.set_extension("index", index.into());
            error.push_step(PathSegment::Index(index));
            error
        })?;
    }
    Ok(())
}

/// What a step is about, which the error has the type of.
#[derive(Clone, Copy)]
pub(crate) enum Part {
    Whole,
    Item,
}

/// Which steps are taken.
#[derive(Clone, Copy)]
pub(crate) enum Taken {
    All,
    /// Those that check. A default has these: only what a request has is processed.
    Checks,
}

/// What is done with a value that is of its type, in this order.
#[derive(Default)]
pub(crate) struct Steps(Vec<Step>);

impl Debug for Steps {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Steps").finish_non_exhaustive()
    }
}

impl Steps {
    pub(crate) fn process(&mut self, process: impl Fn(&mut Value) + Send + Sync + 'static) {
        self.0.push(Step::Process(Box::new(process)));
    }

    pub(crate) fn validate<T: InputType>(
        &mut self,
        validator: impl CustomValidator<T> + Send + Sync + 'static,
    ) {
        self.0.push(Step::Validate(check_as(validator)));
    }

    pub(crate) fn validate_items<T: InputType>(
        &mut self,
        validator: impl CustomValidator<T> + Send + Sync + 'static,
    ) {
        self.0.push(Step::ValidateItems(check_as(validator)));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Takes the steps for a value. It is `made` if there is one, and else as it was given.
    /// One that is changed is copied for it. Null is a value that a request can have, so it is
    /// processed, and there is nothing in it to check.
    pub(crate) fn run(
        &self,
        value: &mut Supplied<'_>,
        made: &mut Option<Value>,
        taken: Taken,
        type_name: &dyn Fn(Part) -> Cow<'static, str>,
    ) -> Result<(), Box<InputErrorParts>> {
        for step in &self.0 {
            let current = match made {
                Some(made) => &*made,
                None => value.get(),
            };
            match step {
                Step::Process(process) => {
                    if let Taken::Checks = taken {
                        continue;
                    }
                    process(made.get_or_insert_with(|| value.take().unwrap_or_default()));
                }
                Step::Validate(_) | Step::ValidateItems(_) if matches!(current, Value::Null) => {}
                Step::Validate(check) => {
                    check(current).map_err(|error| error.of_type(&type_name(Part::Whole)))?;
                }
                Step::ValidateItems(check) => check_items(check, current)
                    .map_err(|error| error.of_type(&type_name(Part::Item)))?,
            }
        }
        Ok(())
    }
}
