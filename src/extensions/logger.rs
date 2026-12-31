// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{
    fmt::{self, Display, Formatter},
    sync::Arc,
};

use futures_util::{FutureExt, StreamExt, TryFutureExt, stream::BoxStream};

use crate::{
    Response, ServerResult, Variables,
    extensions::{
        BoxFuture, EventSharing, Extension, ExtensionContext, ExtensionFactory, NextParseQuery,
        NextRequest, NextSubscribe, TellOptions,
    },
    parser::types::{ExecutableDocument, OperationType, Selection},
};

/// Logger extension
///
/// All lines have the target `graphql-turbo` and the level `INFO`.
///
/// - `[Execute]` has the type and the name of each operation of a document that is
///   parsed. One that asks for the schema has no line.
/// - `[Error]` has the `code` and the `path` of an error of the response, whether the
///   request was refused or a field failed.
///
/// Nothing in them is a value that the client sent, or one that a resolver returned.
/// [`with_options`](Logger::with_options) adds what can have such values.
///
/// ```
/// use graphql_turbo::{
///     extensions::{Logger, TellOptions},
///     *,
/// };
///
/// #[derive(SimpleObject)]
/// struct Query {
///     value: i32,
/// }
///
/// let options = TellOptions::new().with_document(true);
/// let schema = Schema::build(Query { value: 100 }, EmptyMutation, EmptySubscription)
///     .extension(Logger::with_options(options))
///     .finish()
///     .unwrap();
/// ```
#[cfg_attr(docsrs, doc(cfg(feature = "log")))]
pub struct Logger;

impl Logger {
    /// The extension that also tells what `options` allow. With the document, `[Execute]`
    /// has its text instead of the operations.
    #[must_use]
    pub fn with_options(options: TellOptions) -> impl ExtensionFactory {
        LoggerExtension(options)
    }
}

impl ExtensionFactory for Logger {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(LoggerExtension(TellOptions::new()))
    }

    fn event_sharing(&self) -> EventSharing {
        ExtensionFactory::event_sharing(&LoggerExtension(TellOptions::new()))
    }
}

#[derive(Clone, Copy)]
struct LoggerExtension(TellOptions);

impl ExtensionFactory for LoggerExtension {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(*self)
    }

    fn event_sharing(&self) -> EventSharing {
        EventSharing::WithoutResolve
    }
}

/// The type and the name of each operation.
struct Operations<'a>(&'a ExecutableDocument);

impl Display for Operations<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        for (index, (name, operation)) in self.0.operations.iter().enumerate() {
            let comma = if index == 0 { "" } else { ", " };
            write!(f, "{comma}{}", operation.node.ty)?;
            if let Some(name) = name {
                write!(f, " {name}")?;
            }
        }
        Ok(())
    }
}

/// Whether a query of the document asks for the schema.
fn asks_for_schema(document: &ExecutableDocument) -> bool {
    let mut operations = document.operations.iter();
    operations.any(|(_, operation)| {
        let mut selections = operation.node.selection_set.node.items.iter();
        operation.node.ty == OperationType::Query
            && selections.any(|selection| {
                matches!(&selection.node, Selection::Field(field)
                    if field.node.name.node == "__schema")
            })
    })
}

impl LoggerExtension {
    fn tell_document(
        self,
        ctx: &ExtensionContext<'_>,
        document: &ExecutableDocument,
        variables: &Variables,
    ) {
        if !log::log_enabled!(target: "graphql-turbo", log::Level::Info)
            || asks_for_schema(document)
        {
            return;
        }
        let mut line = if self.0.document {
            ctx.stringify_execute_doc(document, variables)
        } else {
            Operations(document).to_string()
        };
        if self.0.variables {
            line.push_str(" variables=");
            line.push_str(&variables.to_string());
        }
        log::info!(target: "graphql-turbo", "[Execute] {line}");
    }

    fn tell_errors(self, response: &Response) {
        for err in response.all_errors() {
            let mut line = String::new();
            if let Some(code) = err.code {
                line.push_str(" code=");
                line.push_str(code.as_str());
            }
            if let Some(path) = err.path_text() {
                line.push_str(" path=");
                line.push_str(&path);
            }
            if self.0.error_messages {
                line.push_str(" message=");
                line.push_str(&err.message);
            }
            log::info!(target: "graphql-turbo", "[Error]{line}");
        }
    }
}

impl Extension for LoggerExtension {
    fn request<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        next: NextRequest<'a>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(next.run(ctx).inspect(|response| self.tell_errors(response)))
    }

    fn subscribe<'s>(
        &self,
        ctx: &ExtensionContext<'_>,
        stream: BoxStream<'s, Response>,
        next: NextSubscribe<'_>,
    ) -> BoxStream<'s, Response> {
        let this = *self;
        let stream = next.run(ctx, stream);
        Box::pin(stream.inspect(move |response| this.tell_errors(response)))
    }

    fn parse_query<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        query: &'a str,
        variables: &'a Variables,
        next: NextParseQuery<'a>,
    ) -> BoxFuture<'a, ServerResult<Arc<ExecutableDocument>>> {
        let parse = next.run(ctx, query, variables);
        Box::pin(parse.inspect_ok(|document| self.tell_document(ctx, document, variables)))
    }

    fn has_resolve(&self) -> bool {
        false
    }
}
