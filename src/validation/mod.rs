#[cfg(test)]
#[macro_use]
mod test_harness;

mod rules;
mod suggestion;
mod utils;
mod visitor;
mod visitors;

pub(crate) use utils::is_valid_input_value;
pub use visitor::VisitorContext;
use visitor::{VisitorNil, visit};

use crate::{
    CacheControl, ErrorCode, ServerError, Variables, document_cache::KnownDocument,
    parser::types::ExecutableDocument, registry::Registry,
};

/// Validation results.
#[derive(Debug, Copy, Clone)]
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

/// Checks a document against the schema.
///
/// `known` is for when `doc` is a document that passed before (see
/// [`SchemaBuilder::document_cache`](crate::SchemaBuilder::document_cache)):
/// only what depends on the values of variables, and the limits, run.
///
/// `variables` is `None` if they are wrong, so that the request is refused in any
/// case. Then only the document is checked, and not what it costs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_rules(
    registry: &Registry,
    doc: &ExecutableDocument,
    variables: Option<&Variables>,
    operation_name: Option<&str>,
    mode: ValidationMode,
    limit_complexity: Option<usize>,
    limit_depth: Option<usize>,
    known: Option<&KnownDocument>,
) -> Result<ValidationResult, Vec<ServerError>> {
    let mut cache_control = CacheControl::default();
    let mut complexity = 0;
    let mut depth = 0;
    let mut computed = false;

    let mut ctx = VisitorContext::new(registry, doc, variables, operation_name);
    let errors = match (mode, known) {
        (_, Some(_)) if variables.is_none() => Vec::new(),
        (_, Some(known)) => {
            if matches!(mode, ValidationMode::Strict) && known.has_variables {
                // The one rule that reads the values of variables.
                let mut visitor = VisitorNil.with(rules::ArgumentsOfCorrectType::default());
                visit(&mut visitor, &mut ctx, doc);
            }
            if let Some(costs) = known.costs.get() {
                ValidationResult {
                    cache_control,
                    complexity,
                    depth,
                } = *costs;
            } else {
                let mut visitor = VisitorNil
                    .with(visitors::CacheControlCalculate {
                        cache_control: &mut cache_control,
                    })
                    .with(
                        visitors::ComplexityCalculate::new(&mut complexity)
                            .note_computed(&mut computed),
                    )
                    .with(visitors::DepthCalculate::new(&mut depth));
                visit(&mut visitor, &mut ctx, doc);
            }
            ctx.errors
        }
        (ValidationMode::Strict, None) => {
            let mut visitor = VisitorNil
                .with(rules::ArgumentsOfCorrectType::default())
                .with(rules::DefaultValuesOfCorrectType)
                .with(rules::FieldsOnCorrectType)
                .with(rules::FragmentsOnCompositeTypes)
                .with(rules::KnownArgumentNames::default())
                .with(rules::NoFragmentCycles::default())
                .with(rules::KnownFragmentNames)
                .with(rules::KnownTypeNames)
                .with(rules::NoUndefinedVariables::default())
                .with(rules::NoUnusedFragments::default())
                .with(rules::NoUnusedVariables::default())
                .with(rules::UniqueArgumentNames::default())
                .with(rules::UniqueVariableNames::default())
                .with(rules::VariablesAreInputTypes)
                .with(rules::VariableInAllowedPosition::default())
                .with(rules::ScalarLeafs)
                .with(rules::PossibleFragmentSpreads::default())
                .with(rules::ProvidedNonNullArguments)
                .with(rules::KnownDirectives::default())
                .with(rules::DirectivesUnique)
                .with(rules::OverlappingFieldsCanBeMerged)
                .with(rules::UploadFile);
            visit(&mut visitor, &mut ctx, doc);

            if variables.is_some() {
                let mut visitor = VisitorNil
                    .with(visitors::CacheControlCalculate {
                        cache_control: &mut cache_control,
                    })
                    .with(visitors::ComplexityCalculate::new(&mut complexity))
                    .with(visitors::DepthCalculate::new(&mut depth));
                visit(&mut visitor, &mut ctx, doc);
            }
            ctx.errors
        }
        (ValidationMode::Fast, None) if variables.is_none() => {
            let mut visitor = VisitorNil
                .with(rules::NoFragmentCycles::default())
                .with(rules::UploadFile);
            visit(&mut visitor, &mut ctx, doc);
            ctx.errors
        }
        (ValidationMode::Fast, None) => {
            let mut visitor = VisitorNil
                .with(rules::NoFragmentCycles::default())
                .with(rules::UploadFile)
                .with(visitors::CacheControlCalculate {
                    cache_control: &mut cache_control,
                })
                .with(visitors::ComplexityCalculate::new(&mut complexity))
                .with(visitors::DepthCalculate::new(&mut depth));
            visit(&mut visitor, &mut ctx, doc);
            ctx.errors
        }
    };

    let result = ValidationResult {
        cache_control,
        complexity,
        depth,
    };
    if let Some(known) = known
        && !computed
        && errors.is_empty()
        && variables.is_some()
    {
        let _ = known.costs.set(result);
    }

    // check limit
    if let Some(limit_complexity) = limit_complexity
        && complexity > limit_complexity
    {
        return Err(vec![
            ServerError::coded(ErrorCode::QueryTooComplex, "Query is too complex.", None)
                .with_limit(limit_complexity, Some(complexity)),
        ]);
    }

    if let Some(limit_depth) = limit_depth
        && depth > limit_depth
    {
        return Err(vec![
            ServerError::coded(ErrorCode::QueryTooDeep, "Query is nested too deep.", None)
                .with_limit(limit_depth, Some(depth)),
        ]);
    }

    if !errors.is_empty() {
        return Err(errors.into_iter().map(Into::into).collect());
    }

    Ok(result)
}
