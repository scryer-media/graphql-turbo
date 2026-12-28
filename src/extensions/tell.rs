// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

/// What the extensions that write to a log or a trace tell of a request: `Logger`,
/// `Tracing` and the `OpenTelemetry` of `graphql-turbo-extras`.
///
/// By default they tell nothing that is a value of the client or of a resolver, as those
/// can be personal data. Each error is told with its code and its path in any case.
///
/// ```
/// use graphql_turbo::extensions::TellOptions;
///
/// let options = TellOptions::new()
///     .with_document(true)
///     .with_error_messages(true);
/// assert!(options.document && !options.variables);
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub struct TellOptions {
    /// The text of the document. It has the arguments and the variables with their
    /// values. Those that are `secret` are left out.
    pub document: bool,

    /// The variables of the request. They are as the client sent them, also those for an
    /// argument that is `secret`.
    pub variables: bool,

    /// The messages of errors. That of a resolver can have anything.
    pub error_messages: bool,

    /// A field that returns a scalar or an enum, or a list of them, has a span too. A
    /// request can have very many of them. `Logger` tells of no fields.
    pub scalars: bool,
}

impl TellOptions {
    /// Tells no values.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            document: false,
            variables: false,
            error_messages: false,
            scalars: false,
        }
    }

    /// Sets [`document`](Self#structfield.document).
    #[must_use]
    pub const fn with_document(mut self, document: bool) -> Self {
        self.document = document;
        self
    }

    /// Sets [`variables`](Self#structfield.variables).
    #[must_use]
    pub const fn with_variables(mut self, variables: bool) -> Self {
        self.variables = variables;
        self
    }

    /// Sets [`error_messages`](Self#structfield.error_messages).
    #[must_use]
    pub const fn with_error_messages(mut self, error_messages: bool) -> Self {
        self.error_messages = error_messages;
        self
    }

    /// Sets [`scalars`](Self#structfield.scalars).
    #[must_use]
    pub const fn with_scalars(mut self, scalars: bool) -> Self {
        self.scalars = scalars;
        self
    }
}
