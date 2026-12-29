// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#[cfg(test)]
#[macro_use]
mod test_harness;

mod costs;
#[cfg(test)]
pub(crate) mod limit_tests;
mod limits;
mod rules;
mod suggestion;
mod usage;
mod utils;
mod visitor;

pub(crate) use costs::{Measured, too_many_nested_selections};
pub use limits::{LimitMode, ValidationMode};
pub(crate) use limits::{Limits, PerMode};
pub(crate) use usage::{DefinitionIndex, Variables as Definitions};
pub(crate) use utils::{Input, InputCheck, UniqueNames, invalid_default, is_valid_input_value};
pub(crate) use visitor::Misfits;
pub use visitor::VisitorContext;
use visitor::{VisitorNil, visit};

#[cfg(feature = "dynamic-schema")]
use crate::dynamic::Types;
use crate::{
    CacheControl, ErrorCode, ServerError, Variables,
    budget::{Steps, Values},
    document_cache::{KnownDocument, selected_operation},
    parser::types::ExecutableDocument,
    registry::Registry,
    schema::{Checks, SchemaEnvInner},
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

    /// How many selections the operation has with its fragments written out
    pub selections: usize,
}

/// What is known of a document that passed.
#[derive(Debug)]
pub(crate) struct Checked {
    pub(crate) costs: ValidationResult,
    /// Which values of variables have to be looked for when it is used again.
    pub(crate) misfits: Misfits,
    /// How many steps the rules took to compare fields, if all of them ran.
    pub(crate) compared: usize,
}

/// What a request asks for.
#[derive(Clone, Copy)]
pub(crate) struct Asked<'a> {
    pub(crate) document: &'a ExecutableDocument,
    pub(crate) operation_name: Option<&'a str>,
    /// `None` if they are wrong, so that the request is refused in any case. Then a
    /// complexity that depends on them is not checked.
    pub(crate) variables: Option<&'a Variables>,
    /// For when it is a document that passed before (see
    /// [`SchemaBuilder::document_cache`](crate::SchemaBuilder::document_cache)):
    /// only what depends on the values of variables, and the limits, run. It counts as new
    /// with limits that it did not pass yet, and as one that passed from then on.
    pub(crate) known: Option<&'a KnownDocument>,
}

/// What a request is checked against: the schema, and the limits that it is held to.
#[derive(Clone, Copy)]
pub(crate) struct InForce<'a> {
    pub(crate) registry: &'a Registry,
    /// Those of a dynamic schema.
    #[cfg(feature = "dynamic-schema")]
    pub(crate) types: &'a Types,
    pub(crate) mode: LimitMode,
    pub(crate) limits: &'a Limits,
}

impl<'a> InForce<'a> {
    /// The limits of a mode that [`Checks::in_force`] found.
    #[inline]
    pub(crate) fn new(env: &'a SchemaEnvInner, mode: LimitMode) -> Self {
        Self {
            registry: &env.registry,
            #[cfg(feature = "dynamic-schema")]
            types: &env.types,
            mode,
            limits: env.limits_of(mode),
        }
    }

    /// What goes over a document with these.
    #[inline]
    fn visitor(
        self,
        doc: &'a ExecutableDocument,
        variables: Option<&'a Variables>,
        operation_name: Option<&'a str>,
    ) -> VisitorContext<'a> {
        let mut ctx = VisitorContext::new(self.registry, doc, variables, operation_name);
        ctx.limits = *self.limits;
        #[cfg(feature = "dynamic-schema")]
        {
            ctx.types = Some(self.types);
        }
        ctx
    }
}

impl Checks {
    /// Which limits are in force, here and nowhere else: those that a request is marked
    /// with, or else those of the schema.
    pub(crate) fn in_force<'a>(
        &self,
        env: &'a SchemaEnvInner,
        marked: Option<LimitMode>,
    ) -> InForce<'a> {
        InForce::new(env, marked.unwrap_or(self.limit_mode))
    }
}

/// Checks the operation that is to run against the limits, and then the document
/// against the schema. The first takes one short walk, so a document that is too
/// large for the limits costs little.
///
/// `measured` is for who asks for what the limits are compared with.
pub(crate) fn check_rules(
    in_force: InForce<'_>,
    asked: Asked<'_>,
    checks: &Checks,
    values: Values<'_>,
    measured: Option<&mut Option<Measured>>,
) -> Result<Checked, Vec<ServerError>> {
    let Asked {
        document: doc,
        operation_name,
        variables,
        known,
    } = asked;
    let InForce { mode, limits, .. } = in_force;
    // Without an operation there is an error once it is to be prepared.
    let operation = selected_operation(doc, operation_name);
    let costs_known = known
        .zip(operation)
        .and_then(|(known, operation)| known.costs(operation, mode));
    // Costs are only there for a mode that it passed.
    let passed = known.filter(|known| costs_known.is_some() || known.has_passed(mode));
    // Whether what passed before passes again.
    let is_sure = passed.is_some_and(|known| variables.is_none() || known.misfits == Misfits::None);
    if let Some(costs) = costs_known
        && is_sure
    {
        limits.check(&costs, true).map_err(|err| vec![err])?;
        if let Some(measured) = measured {
            *measured = known.zip(operation).and_then(|(known, operation)| {
                Some(known.with_compared(known.measured_costs(operation, mode)?))
            });
        }
        return Ok(Checked {
            costs,
            misfits: Misfits::None,
            compared: 0,
        });
    }

    let mut ctx = in_force.visitor(doc, variables, operation_name);
    ctx.values = values;
    ctx.comparisons = Steps::new(limits.comparisons);
    // For once it passed, as only then the costs say so.
    let mut keep = None;
    let mut taken = Measured::default();
    let (costs, is_exact, cost_errors) = match (costs_known, operation) {
        (Some(costs), operation) => {
            if measured.is_some() {
                let known = known.zip(operation);
                taken = known
                    .and_then(|(known, operation)| known.measured_costs(operation, mode))
                    .unwrap_or_default();
            }
            (costs, true, Vec::new())
        }
        (None, Some(operation)) => {
            let costs = match costs::calculate(&ctx, operation, limits) {
                Ok(costs) => costs,
                Err(err) => return Err(refused(ctx, doc, err)),
            };
            taken = costs.measured;
            if variables.is_some() && !costs.computed {
                match passed {
                    Some(known) => known.set_costs(operation, mode, costs.result, taken),
                    None => keep = Some((operation, costs.result)),
                }
            }
            ctx.comparisons = costs.steps;
            let is_exact = variables.is_some() || !costs.computed;
            (costs.result, is_exact, costs.errors)
        }
        (None, None) => Default::default(),
    };
    limits.check(&costs, is_exact).map_err(|err| vec![err])?;

    let before = ctx.comparisons.left();
    match (checks.validation_mode, passed) {
        (_, Some(_)) if is_sure => {}
        (_, Some(_)) => {
            // The one rule that reads the values of variables.
            let mut visitor = VisitorNil.with(rules::ArgumentsOfCorrectType::default());
            visit(&mut visitor, &mut ctx, doc);
        }
        (ValidationMode::Strict, None) => visit_all_rules(&mut ctx, doc),
        (ValidationMode::Fast, None) => {
            #[cfg_attr(feature = "incremental-delivery", expect(unused_mut))]
            let mut visitor = VisitorNil
                .with(rules::NoFragmentCycles)
                .with(rules::SingleRootField::default())
                .with(rules::UploadFile);
            // The labels have a limit, which is one for any document.
            #[cfg(feature = "incremental-delivery")]
            let mut visitor = visitor
                .with(rules::IncrementalOperations::default())
                .with(rules::IncrementalDirectives::default());
            visit(&mut visitor, &mut ctx, doc);
        }
    }

    if variables.is_some() {
        ctx.append_errors(cost_errors);
    }
    let compared = before - ctx.comparisons.left();
    let misfits = outcome(ctx, limits)?;
    if let Some(known) = known {
        known.set_passed(mode);
        if let Some((operation, costs)) = keep {
            known.set_costs(operation, mode, costs, taken);
        }
    }
    if let Some(measured) = measured {
        *measured = Some(match known {
            // It has those of the rules, which may not have run again.
            Some(known) => known.with_compared(taken),
            None => Measured {
                comparisons: taken.comparisons + compared,
                ..taken
            },
        });
    }
    Ok(Checked {
        costs,
        misfits,
        compared,
    })
}

/// Checks a document against the schema, for any request: what depends on the
/// values of variables is left out, and so is the limit of the complexity. It also gives
/// how many steps the rules took to compare fields.
#[cfg(feature = "persisted-queries")]
pub(crate) fn check_document(
    in_force: InForce<'_>,
    doc: &ExecutableDocument,
) -> Result<(Misfits, usize), Vec<ServerError>> {
    let mut ctx = in_force.visitor(doc, None, None);
    let limits = Limits {
        complexity: None,
        ..*in_force.limits
    };
    ctx.limits = limits;
    ctx.comparisons = Steps::new(limits.comparisons);
    for (_, operation) in doc.operations.iter() {
        let checked = costs::calculate(&ctx, operation, &limits).and_then(|costs| {
            limits.check(&costs.result, false)?;
            Ok(costs.steps)
        });
        match checked {
            Ok(steps) => ctx.comparisons = steps,
            Err(err) => return Err(refused(ctx, doc, err)),
        }
    }
    let before = ctx.comparisons.left();
    visit_all_rules(&mut ctx, doc);
    let compared = before - ctx.comparisons.left();
    Ok((outcome(ctx, &limits)?, compared))
}

/// The errors for an operation that does not keep a limit: a fragment that spreads
/// itself is too deep for any limit, and that is not what is wrong with it.
#[cold]
fn refused<'a>(
    mut ctx: VisitorContext<'a>,
    doc: &'a ExecutableDocument,
    err: ServerError,
) -> Vec<ServerError> {
    if matches!(
        err.code,
        Some(ErrorCode::RecursionLimitExceeded | ErrorCode::TooManyNestedSelections)
    ) {
        visit(&mut VisitorNil.with(rules::NoFragmentCycles), &mut ctx, doc);
    }
    match ctx.errors.is_empty() {
        true => vec![err],
        false => ctx.errors.into_iter().map(Into::into).collect(),
    }
}

fn visit_all_rules<'a>(ctx: &mut VisitorContext<'a>, doc: &'a ExecutableDocument) {
    #[cfg_attr(feature = "incremental-delivery", expect(unused_mut))]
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
        .with(rules::SingleRootField::default())
        .with(rules::UploadFile);
    #[cfg(feature = "incremental-delivery")]
    let mut visitor = visitor
        .with(rules::IncrementalOperations::default())
        .with(rules::IncrementalDirectives::default());
    visit(&mut visitor, ctx, doc);
}

/// What the rules found.
fn outcome(ctx: VisitorContext<'_>, limits: &Limits) -> Result<Misfits, Vec<ServerError>> {
    if ctx.reached.is_exhausted() {
        return Err(vec![ServerError::coded(
            ErrorCode::TooManyFragmentVisits,
            "Too many operations use the same fragments.",
            None,
        )]);
    }
    if ctx.comparisons.is_exhausted() {
        return Err(vec![limits.refuse(
            ErrorCode::TooManyFieldComparisons,
            "Too many combinations of fields that are merged with each other.",
            None,
            None,
        )]);
    }
    if ctx.values.is_used_up() {
        return Err(vec![ctx.values.error(None)]);
    }
    let is_stopped = ctx.is_stopped();
    let misfits = ctx.misfits;
    let mut errors = ctx.errors.into_iter().map(Into::into).collect::<Vec<_>>();
    if is_stopped {
        errors.push(limits.refuse(
            ErrorCode::TooManyValidationErrors,
            "Too many validation errors. The rest of the document was not checked.",
            None,
            None,
        ));
    }
    if errors.is_empty() {
        Ok(misfits)
    } else {
        Err(errors)
    }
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
        assert_eq!(errors!(rules::NoUnusedFragments), unused_fragments);
        assert_eq!(errors!(rules::NoUnusedVariables), unused_variables);
        assert_eq!(errors!(rules::NoUndefinedVariables), undefined_variables);
        assert_eq!(errors!(rules::VariableInAllowedPosition), wrong_variables);
    }

    #[test]
    fn no_more_errors_are_made_than_are_kept() {
        const MANY: usize = 500;
        let many = |text: fn(usize) -> String| (0..MANY).map(text).collect::<String>();
        let mut too_many = Vec::new();
        macro_rules! check {
            ($rule:expr, $query:expr, $expected:expr $(,)?) => {{
                let document = parse_query(&$query).unwrap();
                let before = visitor::ERRORS_MADE.get();
                let (errors, is_stopped) =
                    super::test_harness::validate_with_limit(&document, || $rule, 3);
                let made = visitor::ERRORS_MADE.get() - before;
                let messages = errors.iter().map(|err| &*err.message).collect::<Vec<_>>();
                assert_eq!(messages, $expected);
                assert!(is_stopped);
                // One more may show that there are too many.
                if made > 4 {
                    too_many.push((stringify!($rule), made));
                }
            }};
        }

        let wrong = "Variable \"v\" of type \"Int\" used in position expecting type \"String\"";
        let list = format!(
            "query Q($v: Int) {{ complicatedArgs {{ stringListArgField(stringListArg: [{}]) }} }}",
            "$v ".repeat(MANY),
        );
        check!(rules::VariableInAllowedPosition, list, [wrong; 3]);
        // Also in an operation that is not the first one.
        let second = format!("query First {{ __typename }} {list}");
        check!(rules::VariableInAllowedPosition, second, [wrong; 3]);

        let cycles = format!(
            "{{ __typename }} fragment A on Dog {{ {} }}",
            "...A ".repeat(MANY)
        );
        let cycle = "Cannot spread fragment \"A\"";
        check!(rules::NoFragmentCycles, cycles, [cycle; 3]);

        check!(
            rules::NoUndefinedVariables,
            format!(
                "{{ complicatedArgs {{ stringListArgField(stringListArg: [{}]) }} }}",
                many(|n| format!("$u{n} ")),
            ),
            [0, 1, 2].map(|n| format!("Variable \"$u{n}\" is not defined")),
        );
        check!(
            rules::NoUnusedVariables,
            format!(
                "query({}) {{ __typename }}",
                many(|n| format!("$z{n}: Int "))
            ),
            [0, 1, 2].map(|n| format!("Variable \"$z{n}\" is not used")),
        );
        check!(
            rules::NoUnusedFragments,
            many(|n| format!("fragment F{n} on Dog {{ name }} ")) + "{ __typename }",
            [0, 1, 2].map(|n| format!("Fragment \"F{n}\" is never used")),
        );
        assert_eq!(too_many, []);
    }

    #[test]
    fn an_undefined_variable_is_reported_where_it_is_used_last() {
        let query =
            "query Q { dog { a: name(surname: $u) b: name(surname: $w) c: name(surname: $u) } }";
        let document = parse_query(query).unwrap();
        let errors =
            super::test_harness::validate(&document, || rules::NoUndefinedVariables).unwrap_err();
        let errors = errors.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(
            errors,
            [
                "[1:1, 1:67] Variable \"$u\" is not defined by operation \"Q\"",
                "[1:1, 1:46] Variable \"$w\" is not defined by operation \"Q\"",
            ]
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
            ctx.limits.errors = 50;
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
        ctx.limits.errors = 3;
        let mut visited = 0;
        visit(&mut Counter(&mut visited), &mut ctx, &document);
        assert!(!ctx.is_stopped());
        assert_eq!(visited, 1_000_003);
        assert_eq!(ctx.errors, [0; 3].map(|_| RuleError::new(vec![], "wrong")));
    }
}
