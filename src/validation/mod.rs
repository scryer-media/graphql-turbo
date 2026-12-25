#[cfg(test)]
#[macro_use]
mod test_harness;

mod costs;
mod rules;
mod suggestion;
mod usage;
mod utils;
mod visitor;

pub(crate) use costs::Limits;
pub(crate) use utils::invalid_default;
pub use visitor::VisitorContext;
use visitor::{RuleError, VisitorNil, visit};

use crate::{
    CacheControl, ServerError, Variables,
    document_cache::{KnownDocument, selected_operation},
    parser::types::ExecutableDocument,
    registry::Registry,
};

/// Validation results.
#[derive(Debug, Copy, Clone, Default)]
pub struct ValidationResult {
    /// Cache control
    pub cache_control: CacheControl,

    /// Query complexity
    pub complexity: usize,

    /// Query depth
    pub depth: usize,
}

/// Validation mode
#[derive(Copy, Clone, Debug)]
pub enum ValidationMode {
    /// Execute all validation rules.
    Strict,

    /// The executor itself also has error handling, so it can improve
    /// performance, but it can lose some error messages.
    Fast,
}

/// Checks a document against the schema, and the operation that is to run against
/// the limits.
///
/// `known` is for when `doc` is a document that passed before (see
/// [`SchemaBuilder::document_cache`](crate::SchemaBuilder::document_cache)):
/// only what depends on the values of variables, and the limits, run.
pub(crate) fn check_rules(
    registry: &Registry,
    doc: &ExecutableDocument,
    variables: Option<&Variables>,
    operation_name: Option<&str>,
    mode: ValidationMode,
    limits: &Limits,
    known: Option<&KnownDocument>,
) -> Result<ValidationResult, Vec<ServerError>> {
    let mut ctx = VisitorContext::new(registry, doc, variables, operation_name);

    // Without an operation there is an error once it is to be prepared.
    let operation = selected_operation(doc, operation_name);
    let costs_known = known
        .zip(operation)
        .and_then(|(known, operation)| known.costs(operation));
    let (costs, cost_errors) = match (costs_known, operation) {
        (Some(costs), _) => (costs, Vec::new()),
        (None, Some(operation)) => {
            let costs = costs::calculate(&ctx, operation, limits).map_err(|err| vec![err])?;
            if let Some(known) = known
                && !costs.computed
            {
                known.set_costs(operation, costs.result);
            }
            (costs.result, costs.errors)
        }
        (None, None) => Default::default(),
    };
    limits.check(&costs).map_err(|err| vec![err])?;

    match (mode, known) {
        (ValidationMode::Strict, Some(known)) if known.has_variables => {
            // The one rule that reads the values of variables.
            let mut visitor = VisitorNil.with(rules::ArgumentsOfCorrectType::default());
            visit(&mut visitor, &mut ctx, doc);
        }
        (_, Some(_)) => {}
        (ValidationMode::Strict, None) => {
            let mut visitor = VisitorNil
                .with(rules::ArgumentsOfCorrectType::default())
                .with(rules::DefaultValuesOfCorrectType)
                .with(rules::FieldsOnCorrectType)
                .with(rules::FragmentsOnCompositeTypes)
                .with(rules::KnownArgumentNames::default())
                .with(rules::NoFragmentCycles)
                .with(rules::KnownFragmentNames)
                .with(rules::KnownTypeNames)
                .with(rules::NoUndefinedVariables)
                .with(rules::NoUnusedFragments)
                .with(rules::NoUnusedVariables)
                .with(rules::UniqueArgumentNames::default())
                .with(rules::UniqueVariableNames::default())
                .with(rules::VariablesAreInputTypes)
                .with(rules::VariableInAllowedPosition)
                .with(rules::ScalarLeafs)
                .with(rules::PossibleFragmentSpreads)
                .with(rules::ProvidedNonNullArguments)
                .with(rules::KnownDirectives)
                .with(rules::DirectivesUnique)
                .with(rules::OverlappingFieldsCanBeMerged::default())
                .with(rules::SingleRootField)
                .with(rules::UploadFile);
            visit(&mut visitor, &mut ctx, doc);
        }
        (ValidationMode::Fast, None) => {
            let mut visitor = VisitorNil
                .with(rules::NoFragmentCycles)
                .with(rules::SingleRootField)
                .with(rules::UploadFile);
            visit(&mut visitor, &mut ctx, doc);
        }
    }

    if ctx.reached.is_exhausted {
        ctx.errors = vec![RuleError::new(
            Vec::new(),
            "Too many operations use the same fragments.",
        )];
        ctx.has_more_errors = false;
    }
    ctx.append_errors(cost_errors);
    if !ctx.errors.is_empty() {
        if ctx.has_more_errors {
            let message = "There are more errors than these.";
            ctx.errors.push(RuleError::new(Vec::new(), message));
        }
        return Err(ctx.errors.into_iter().map(Into::into).collect());
    }
    Ok(costs)
}
