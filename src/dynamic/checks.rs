// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What runs before a resolver of a dynamic schema does.

use std::{
    fmt::{self, Debug, Formatter},
    sync::Arc,
};

use futures_util::future::BoxFuture;

use crate::{
    Any, Context, CustomValidator, Guard, InputType, InputValueError, Result, Value,
    error::InputErrorParts,
    resolver_utils::{Source, Supplied, from_read},
};

type AskGuard = dyn for<'a> Fn(&'a Context<'a>) -> BoxFuture<'a, Result<()>> + Send + Sync;

/// The guards of a field, or those of an object for its fields.
#[derive(Clone, Default)]
pub(crate) struct Guards(Vec<Arc<AskGuard>>);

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

    /// Those of a field, or those of its object if it has none.
    pub(crate) fn or<'a>(&'a self, of_object: &'a Self) -> &'a Self {
        match self.is_empty() {
            true => of_object,
            false => self,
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

#[expect(clippy::type_complexity, reason = "the type is used in this one place")]
enum Step {
    Process(Box<dyn Fn(&mut Value) + Send + Sync>),
    Validate(Box<dyn Fn(&Value) -> Result<(), InputValueError<Any>> + Send + Sync>),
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
        self.0.push(Step::Validate(Box::new(move |value| {
            let read = from_read(T::read_value(&mut Supplied::uncounted(Source::Lent(value))));
            let checked = read.and_then(|value| {
                let checked = validator.check(&value);
                checked.map_err(|err| err.hide_if_secret(&value))
            });
            // The type is that of the schema, and not the one that it is read as.
            checked
                .map_err(|err| InputValueError::from_parts(err.parts.without_type(&T::type_name())))
        })));
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Takes the steps for a value that is not null. It is `made` if there is one, and else
    /// as it was given. One that is changed is copied for it.
    pub(crate) fn run(
        &self,
        value: &mut Supplied<'_>,
        made: &mut Option<Value>,
    ) -> Result<(), Box<InputErrorParts>> {
        for step in &self.0 {
            let current = match made {
                Some(made) => &*made,
                None => value.get(),
            };
            match step {
                _ if matches!(current, Value::Null) => {}
                Step::Process(process) => {
                    process(made.get_or_insert_with(|| value.take().unwrap_or_default()));
                }
                Step::Validate(validate) => validate(current).map_err(|err| err.parts)?,
            }
        }
        Ok(())
    }
}
