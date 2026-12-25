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

/// How many errors a response has of the validation at most, unless the schema
/// says otherwise.
pub(crate) const MAX_ERRORS: usize = 100;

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
    ctx.max_errors = checks.max_errors;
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
            std::mem::take(&mut ctx.errors)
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
            std::mem::take(&mut ctx.errors)
        }
        (ValidationMode::Fast, None) if variables.is_none() => {
            let mut visitor = VisitorNil
                .with(rules::NoFragmentCycles::default())
                .with(rules::UploadFile);
            visit(&mut visitor, &mut ctx, doc);
            std::mem::take(&mut ctx.errors)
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
            std::mem::take(&mut ctx.errors)
        }
    };

    if ctx.is_stopped() {
        // What the document costs is not known.
        let mut errors: Vec<ServerError> = errors.into_iter().map(Into::into).collect();
        errors.push(
            ServerError::coded(
                ErrorCode::TooManyValidationErrors,
                "Too many validation errors. The rest of the document was not checked.",
                None,
            )
            .with_limit(checks.max_errors, None),
        );
        return Err(errors);
    }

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
    use super::{
        rules,
        visitor::{RuleError, Visitor},
        *,
    };
    use crate::{
        EmptyMutation, EmptySubscription, Name, Object, Positioned, Schema,
        parser::{
            parse_query,
            types::{Directive, Field, VariableDefinition},
        },
    };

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

    struct Query;

    #[Object(internal)]
    impl Query {
        async fn value(&self, list: Option<Vec<i32>>) -> i32 {
            list.map_or(0, |list| list.len() as i32)
        }
    }

    /// Counts what is visited, and finds an error in each field, argument, directive
    /// and definition.
    struct Counter<'c>(&'c mut usize);

    impl Counter<'_> {
        fn wrong(&mut self, ctx: &mut VisitorContext<'_>) {
            *self.0 += 1;
            ctx.report_error(Vec::new(), "wrong");
        }
    }

    impl<'a> Visitor<'a> for Counter<'_> {
        fn enter_field(&mut self, ctx: &mut VisitorContext<'a>, _: &'a Positioned<Field>) {
            self.wrong(ctx);
        }

        fn enter_argument(
            &mut self,
            ctx: &mut VisitorContext<'a>,
            _: &'a Positioned<Name>,
            _: &'a Positioned<graphql_turbo_value::Value>,
        ) {
            self.wrong(ctx);
        }

        fn enter_directive(&mut self, ctx: &mut VisitorContext<'a>, _: &'a Positioned<Directive>) {
            self.wrong(ctx);
        }

        fn enter_variable_definition(
            &mut self,
            ctx: &mut VisitorContext<'a>,
            _: &'a Positioned<VariableDefinition>,
        ) {
            self.wrong(ctx);
        }

        fn enter_input_value(
            &mut self,
            ctx: &mut VisitorContext<'a>,
            _: crate::Pos,
            _: &Option<crate::registry::MetaTypeName<'a>>,
            _: &'a graphql_turbo_value::Value,
        ) {
            self.wrong(ctx);
        }

        fn exit_document(&mut self, _: &mut VisitorContext<'a>, _: &'a ExecutableDocument) {
            // More than any limit here, so that it would be seen.
            *self.0 += 1_000_000;
        }
    }

    #[test]
    fn the_visit_stops_where_there_are_too_many_errors() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
        let many = |text: fn(usize) -> String| (0..5000).map(text).collect::<String>();
        for query in [
            format!("{{ {} }}", many(|n| format!("f{n} "))),
            format!("{{ value({}) }}", many(|n| format!("a{n}: 1 "))),
            format!("{{ value(list: [{}]) }}", "1 ".repeat(5000)),
            format!("{{ value {} }}", "@d ".repeat(5000)),
            format!("{{ value @d({}) }}", many(|n| format!("a{n}: 1 "))),
            format!("query({}) {{ value }}", many(|n| format!("$v{n}: Int "))),
            many(|n| format!("query Q{n} {{ value }} ")),
            many(|n| format!("fragment F{n} on Query {{ value }} ")) + "{ value }",
            format!("{}{}", "{ value ".repeat(60), "}".repeat(60)),
        ] {
            let document = parse_query(&query).unwrap();
            let mut visited = 0;
            let mut ctx = VisitorContext::new(&schema.0.env.registry, &document, None, None);
            ctx.max_errors = 50;
            visit(&mut Counter(&mut visited), &mut ctx, &document);
            let start = &query[..query.len().min(40)];
            assert!(ctx.is_stopped(), "{start}");
            assert_eq!(ctx.errors.len(), 50, "{start}");
            // One more shows that there are too many.
            assert_eq!(visited, 51, "{start}");
        }
    }

    #[test]
    fn as_many_errors_as_are_allowed_stop_nothing() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription);
        let document = parse_query("{ a b c }").unwrap();
        let mut ctx = VisitorContext::new(&schema.0.env.registry, &document, None, None);
        ctx.max_errors = 3;
        let mut visited = 0;
        visit(&mut Counter(&mut visited), &mut ctx, &document);
        assert!(!ctx.is_stopped());
        assert_eq!(visited, 1_000_003);
        assert_eq!(ctx.errors, [0; 3].map(|_| RuleError::new(vec![], "wrong")));
    }
}
