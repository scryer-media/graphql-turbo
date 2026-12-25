//! What a schema says about how requests are checked.

/// Validation mode
#[derive(Copy, Clone, Debug)]
pub enum ValidationMode {
    /// Execute all validation rules.
    Strict,

    /// The executor itself also has error handling, so it can improve
    /// performance, but it can lose some error messages.
    Fast,
}

/// How many errors a response has of the validation at most, unless the schema
/// says otherwise. Without a limit there can be one for each pair of an operation
/// and a fragment.
pub(crate) const MAX_ERRORS: usize = 100;

/// How many steps the comparison of fields takes at most, unless the schema says
/// otherwise. A document takes a few for each selection.
pub(crate) const MAX_COMPARISONS: usize = 1_000_000;

/// How many selections an operation has at most with its fragments written out,
/// unless the schema says otherwise. How a field is resolved is worked out for each
/// place it is asked for in, so this bounds the time and the memory of that.
const MAX_SELECTIONS: usize = 250_000;

/// How many lists of an introspection query are in each other at most, unless the
/// schema says otherwise. See [`Walk::introspection_lists`].
const MAX_INTROSPECTION_DEPTH: usize = 2;

/// How many errors of fields a response has at most, unless the schema says
/// otherwise. There can be one for each field in each item of a list.
const MAX_EXECUTION_ERRORS: usize = 10_000;

/// How many input values a request reads at most without its own, unless the schema
/// says otherwise. One takes up to about 80 bytes while a field runs.
const MAX_INPUT_VALUES: usize = 2_000_000;

/// The limits of a schema.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Limits {
    pub(crate) errors: usize,
    pub(crate) comparisons: usize,
    pub(crate) recursive_depth: usize,
    pub(crate) selections: usize,
    pub(crate) introspection_depth: usize,
    pub(crate) execution_errors: usize,
    pub(crate) input_values: usize,
    pub(crate) directives: Option<usize>,
    pub(crate) aliases: Option<usize>,
    pub(crate) complexity: Option<usize>,
    pub(crate) depth: Option<usize>,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            errors: MAX_ERRORS,
            comparisons: MAX_COMPARISONS,
            recursive_depth: 32,
            selections: MAX_SELECTIONS,
            introspection_depth: MAX_INTROSPECTION_DEPTH,
            execution_errors: MAX_EXECUTION_ERRORS,
            input_values: MAX_INPUT_VALUES,
            directives: None,
            aliases: None,
            complexity: None,
            depth: None,
        }
    }
}
