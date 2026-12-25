/// Checks a document against the schema, for any request: what depends on the
/// variables is left out.
#[cfg(feature = "persisted-queries")]
pub(crate) fn check_document(
    registry: &Registry,
    doc: &ExecutableDocument,
    limit_depth: Option<usize>,
) -> Result<(), Vec<ServerError>> {
    let mut depth = 0;
    let mut ctx = VisitorContext::new(registry, doc, None, None);
    visit_all_rules(&mut ctx, doc);
    if !ctx.errors.is_empty() {
        return Err(ctx.errors.into_iter().map(Into::into).collect());
    }
    let mut visitor = VisitorNil.with(visitors::DepthCalculate::new(&mut depth));
    visit(&mut visitor, &mut ctx, doc);
    check_depth(depth, limit_depth)
}

fn check_depth(depth: usize, limit: Option<usize>) -> Result<(), Vec<ServerError>> {
    match limit {
        Some(limit) if depth > limit => Err(vec![
            ServerError::coded(ErrorCode::QueryTooDeep, "Query is nested too deep.", None)
                .with_limit(limit, Some(depth)),
        ]),
        _ => Ok(()),
    }
}

fn visit_all_rules<'a>(ctx: &mut VisitorContext<'a>, doc: &'a ExecutableDocument) {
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
    visit(&mut visitor, ctx, doc);
}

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
    parser::types::ExecutableDocument, registry::Registry, schema::Checks,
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
pub(crate) fn check_rules(
    registry: &Registry,
    doc: &ExecutableDocument,
    variables: Option<&Variables>,
    operation_name: Option<&str>,
    checks: &Checks,
    known: Option<&KnownDocument>,
) -> Result<ValidationResult, Vec<ServerError>> {
    let mut cache_control = CacheControl::default();
    let mut complexity = 0;
    let mut depth = 0;
    let mut computed = false;

    let mut ctx = VisitorContext::new(registry, doc, variables, operation_name);
    let errors = match (checks.validation_mode, known) {
        (_, Some(_)) if variables.is_none() => Vec::new(),
        (_, Some(known)) => {
            if matches!(checks.validation_mode, ValidationMode::Strict) && known.has_variables {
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
            visit_all_rules(&mut ctx, doc);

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
    if let Some(limit_complexity) = checks.complexity
        && complexity > limit_complexity
    {
        return Err(vec![
            ServerError::coded(ErrorCode::QueryTooComplex, "Query is too complex.", None)
                .with_limit(limit_complexity, Some(complexity)),
        ]);
    }

    check_depth(depth, checks.depth)?;

    if !errors.is_empty() {
        return Err(errors.into_iter().map(Into::into).collect());
    }

    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::rules;
    use crate::parser::parse_query;

    /// The numbers from 0 to 9, not in order.
    const ORDER: [usize; 10] = [7, 2, 9, 4, 1, 6, 3, 8, 5, 0];

    #[test]
    fn errors_follow_the_order_of_the_document() {
        let mut query = String::new();
        let mut unused_fragments = Vec::new();
        let mut unused_variables = Vec::new();
        let mut undefined_variables = Vec::new();
        let mut wrong_variables = Vec::new();
        for at in ORDER {
            query += &format!(
                "fragment F{at} on Dog {{ name }} \
                 query Q{at}($z{at}: Int, $y{at}: Int, $w{at}: Int) \
                 {{ dog {{ isHousetrained(atOtherHomes: $w{at}) a: name @skip(if: $u{at}) }} }} "
            );
            unused_fragments.push(format!("Fragment \"F{at}\" is never used"));
            for name in ["z", "y"] {
                unused_variables.push(format!(
                    "Variable \"${name}{at}\" is not used by operation \"Q{at}\""
                ));
            }
            undefined_variables.push(format!(
                "Variable \"$u{at}\" is not defined by operation \"Q{at}\""
            ));
            wrong_variables.push(format!(
                "Variable \"w{at}\" of type \"Int\" used in position expecting type \"Boolean!\""
            ));
        }
        let query = parse_query(&query).unwrap();
        macro_rules! errors {
            ($rule:expr) => {{
                let errors = super::test_harness::validate(&query, || $rule).unwrap_err();
                errors
                    .into_iter()
                    .map(|err| err.message)
                    .collect::<Vec<_>>()
            }};
        }
        assert_eq!(
            errors!(rules::NoUnusedFragments::default()),
            unused_fragments
        );
        assert_eq!(
            errors!(rules::NoUnusedVariables::default()),
            unused_variables
        );
        assert_eq!(
            errors!(rules::NoUndefinedVariables::default()),
            undefined_variables
        );
        assert_eq!(
            errors!(rules::VariableInAllowedPosition::default()),
            wrong_variables
        );
    }
}
