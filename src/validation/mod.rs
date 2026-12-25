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
pub(crate) use rules::MAX_COMPARISONS;
pub(crate) use utils::{Input, invalid_default, is_valid_input_value};
pub(crate) use visitor::Misfits;
pub use visitor::VisitorContext;
use visitor::{VisitorNil, visit};

use crate::{
    CacheControl, ErrorCode, ServerError, Variables,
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

/// How many errors a response has of the validation at most, unless the schema
/// says otherwise. Without a limit there can be one for each pair of an operation
/// and a fragment.
pub(crate) const MAX_ERRORS: usize = 100;

/// What is known of a document that passed.
#[derive(Debug)]
pub(crate) struct Checked {
    pub(crate) costs: ValidationResult,
    /// Which values of variables have to be looked for when it is used again.
    pub(crate) misfits: Misfits,
}

/// Checks the operation that is to run against the limits, and then the document
/// against the schema. The first takes one short walk, so a document that is too
/// large for the limits costs little.
///
/// `known` is for when `doc` is a document that passed before (see
/// [`SchemaBuilder::document_cache`](crate::SchemaBuilder::document_cache)):
/// only what depends on the values of variables, and the limits, run.
///
/// `variables` is `None` if they are wrong, so that the request is refused in any
/// case. Then a complexity that depends on them is not checked.
pub(crate) fn check_rules(
    registry: &Registry,
    doc: &ExecutableDocument,
    variables: Option<&Variables>,
    operation_name: Option<&str>,
    mode: ValidationMode,
    limits: &Limits,
    known: Option<&KnownDocument>,
) -> Result<Checked, Vec<ServerError>> {
    // Without an operation there is an error once it is to be prepared.
    let operation = selected_operation(doc, operation_name);
    let costs_known = known
        .zip(operation)
        .and_then(|(known, operation)| known.costs(operation));
    // Whether what passed before passes again.
    let is_sure = known.is_some_and(|known| {
        variables.is_none_or(|variables| !known.misfits.may_include(variables))
    });
    if let Some(costs) = costs_known
        && is_sure
    {
        limits.check(&costs, true).map_err(|err| vec![err])?;
        return Ok(Checked {
            costs,
            misfits: Misfits::None,
        });
    }

    let mut ctx = VisitorContext::new(registry, doc, variables, operation_name);
    ctx.max_errors = limits.errors;
    ctx.max_comparisons = limits.comparisons;
    let (costs, is_exact, cost_errors) = match (costs_known, operation) {
        (Some(costs), _) => (costs, true, Vec::new()),
        (None, Some(operation)) => {
            let costs = costs::calculate(&ctx, operation, limits).map_err(|err| vec![err])?;
            if let Some(known) = known
                && variables.is_some()
                && !costs.computed
            {
                known.set_costs(operation, costs.result);
            }
            let is_exact = variables.is_some() || !costs.computed;
            (costs.result, is_exact, costs.errors)
        }
        (None, None) => Default::default(),
    };
    limits.check(&costs, is_exact).map_err(|err| vec![err])?;

    match (mode, known) {
        (_, Some(_)) if is_sure => {}
        (_, Some(_)) => {
            // The one rule that reads the values of variables.
            let mut visitor = VisitorNil.with(rules::ArgumentsOfCorrectType::default());
            visit(&mut visitor, &mut ctx, doc);
        }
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
        return Err(vec![ServerError::coded(
            ErrorCode::ValidationFailed,
            "Too many operations use the same fragments.",
            None,
        )]);
    }
    if ctx.too_many_comparisons {
        return Err(vec![
            ServerError::coded(
                ErrorCode::TooManyFieldComparisons,
                "Too many combinations of fields that are merged with each other.",
                None,
            )
            .with_limit(limits.comparisons, None),
        ]);
    }
    if variables.is_some() {
        ctx.append_errors(cost_errors);
    }
    let is_stopped = ctx.is_stopped();
    let mut errors = ctx.errors.into_iter().map(Into::into).collect::<Vec<_>>();
    if is_stopped {
        errors.push(
            ServerError::coded(
                ErrorCode::TooManyValidationErrors,
                "Too many validation errors. The rest of the document was not checked.",
                None,
            )
            .with_limit(limits.errors, None),
        );
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(Checked {
        costs,
        misfits: ctx.misfits,
    })
}

#[cfg(test)]
mod tests {
    use super::{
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

        fn exit_document(&mut self, _: &mut VisitorContext<'a>, _: &'a ExecutableDocument) {
            // More than any limit here, so that it would be seen.
            *self.0 += 1_000_000;
        }
    }

    #[test]
    fn the_visit_stops_where_there_are_too_many_errors() {
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
        let many = |text: fn(usize) -> String| (0..5000).map(text).collect::<String>();
        for query in [
            format!("{{ {} }}", many(|n| format!("f{n} "))),
            format!("{{ value({}) }}", many(|n| format!("a{n}: 1 "))),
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
        let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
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
