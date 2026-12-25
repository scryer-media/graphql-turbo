use std::collections::HashMap;

use graphql_turbo_parser::types::{ExecutableDocument, OperationDefinition, VariableDefinition};
use graphql_turbo_value::Name;

use crate::{
    ErrorCode, Positioned,
    parser::types::Field,
    registry::{MetaType, MetaTypeName},
    validation::visitor::{InlinedFragment, VisitMode, Visitor, VisitorContext},
};

pub struct ComplexityCalculate<'ctx, 'a> {
    pub complexity: &'a mut usize,
    pub complexity_stack: Vec<usize>,
    /// The complexity of each fragment.
    fragments: HashMap<InlinedFragment<'ctx>, usize>,
    pub variable_definition: Option<&'ctx [Positioned<VariableDefinition>]>,
    /// Set when a field computes its complexity, which may read variables.
    pub computed: Option<&'a mut bool>,
}

impl<'a> ComplexityCalculate<'_, 'a> {
    pub fn new(complexity: &'a mut usize) -> Self {
        Self {
            complexity,
            complexity_stack: Default::default(),
            fragments: Default::default(),
            variable_definition: None,
            computed: None,
        }
    }

    /// Notes in `computed` whether a field computes its complexity.
    pub fn note_computed(self, computed: &'a mut bool) -> Self {
        Self {
            computed: Some(computed),
            ..self
        }
    }

    fn add(&mut self, complexity: usize) {
        // Fragments that spread others more than once double it with each.
        let sum = self.complexity_stack.last_mut().unwrap();
        *sum = sum.saturating_add(complexity);
    }
}

impl<'ctx> Visitor<'ctx> for ComplexityCalculate<'ctx, '_> {
    fn mode(&self) -> VisitMode {
        VisitMode::Inline
    }

    fn enter_document(&mut self, _ctx: &mut VisitorContext<'ctx>, _doc: &'ctx ExecutableDocument) {
        self.complexity_stack.push(0);
    }

    fn exit_document(&mut self, _ctx: &mut VisitorContext<'ctx>, _doc: &'ctx ExecutableDocument) {
        *self.complexity = self.complexity_stack.pop().unwrap();
    }

    fn enter_operation_definition(
        &mut self,
        _ctx: &mut VisitorContext<'ctx>,
        _name: Option<&'ctx Name>,
        operation_definition: &'ctx Positioned<OperationDefinition>,
    ) {
        self.variable_definition = Some(&operation_definition.node.variable_definitions);
    }

    fn enter_inlined(&mut self, _fragment: InlinedFragment<'ctx>) {
        self.complexity_stack.push(0);
    }

    fn exit_inlined(&mut self, fragment: InlinedFragment<'ctx>) {
        let complexity = self.complexity_stack.pop().unwrap();
        self.fragments.insert(fragment, complexity);
        self.add(complexity);
    }

    fn repeat_inlined(&mut self, fragment: InlinedFragment<'ctx>) {
        if let Some(complexity) = self.fragments.get(&fragment).copied() {
            self.add(complexity);
        }
    }

    fn enter_field(&mut self, _ctx: &mut VisitorContext<'_>, _field: &Positioned<Field>) {
        self.complexity_stack.push(0);
    }

    fn exit_field(&mut self, ctx: &mut VisitorContext<'ctx>, field: &'ctx Positioned<Field>) {
        let children_complex = self.complexity_stack.pop().unwrap();

        if let Some(MetaType::Object { fields, .. }) = ctx.parent_type()
            && let Some(meta_field) = fields.get(MetaTypeName::concrete_typename(
                field.node.name.node.as_str(),
            ))
            && let Some(f) = &meta_field.compute_complexity
        {
            if let Some(computed) = &mut self.computed {
                **computed = true;
            }
            match f(
                ctx,
                self.variable_definition.unwrap_or(&[]),
                &field.node,
                // Leaves the expression of the schema room to calculate.
                children_complex.min(u32::MAX as usize),
            ) {
                Ok(n) => {
                    self.add(n);
                }
                Err(err) => ctx.report_coded_error(
                    err.code.unwrap_or(ErrorCode::ValidationFailed),
                    vec![field.pos],
                    err.message,
                ),
            }
            return;
        }

        self.add(children_complex.saturating_add(1));
    }
}

#[cfg(test)]
#[allow(clippy::diverging_sub_expression)]
mod tests {
    use futures_util::stream::BoxStream;

    use super::*;
    use crate::{
        EmptyMutation, Object, Schema, SimpleObject, Subscription, parser::parse_query,
        validation::visit,
    };

    struct Query;

    #[derive(SimpleObject)]
    #[graphql(internal)]
    struct MySimpleObj {
        #[graphql(complexity = 0)]
        a: i32,
        #[graphql(complexity = 0)]
        b: String,
        #[graphql(complexity = 5)]
        c: i32,
    }

    #[derive(Copy, Clone)]
    struct MyObj;

    #[Object(internal)]
    #[allow(unreachable_code)]
    impl MyObj {
        async fn a(&self) -> i32 {
            todo!()
        }

        async fn b(&self) -> i32 {
            todo!()
        }

        async fn c(&self) -> MyObj {
            todo!()
        }
    }

    #[Object(internal)]
    #[allow(unreachable_code)]
    impl Query {
        async fn value(&self) -> i32 {
            todo!()
        }

        async fn simple_obj(&self) -> MySimpleObj {
            todo!()
        }

        #[graphql(complexity = "count * child_complexity + 2")]
        #[allow(unused_variables)]
        async fn simple_objs(
            &self,
            #[graphql(default_with = "5")] count: usize,
        ) -> Vec<MySimpleObj> {
            todo!()
        }

        async fn obj(&self) -> MyObj {
            todo!()
        }

        #[graphql(complexity = "5 * child_complexity")]
        async fn obj2(&self) -> MyObj {
            todo!()
        }

        #[graphql(complexity = "count * child_complexity")]
        #[allow(unused_variables)]
        async fn objs(&self, #[graphql(default_with = "5")] count: usize) -> Vec<MyObj> {
            todo!()
        }

        #[graphql(complexity = 3)]
        async fn d(&self) -> MyObj {
            todo!()
        }
    }

    struct Subscription;

    #[Subscription(internal)]
    impl Subscription {
        async fn value(&self) -> BoxStream<'static, i32> {
            todo!()
        }

        async fn obj(&self) -> BoxStream<'static, MyObj> {
            todo!()
        }

        #[graphql(complexity = "count * child_complexity")]
        #[allow(unused_variables)]
        async fn objs(
            &self,
            #[graphql(default_with = "5")] count: usize,
        ) -> BoxStream<'static, Vec<MyObj>> {
            todo!()
        }

        #[graphql(complexity = 3)]
        async fn d(&self) -> BoxStream<'static, MyObj> {
            todo!()
        }
    }

    #[track_caller]
    fn check_complexity(query: &str, expect_complexity: usize) {
        let registry =
            Schema::<Query, EmptyMutation, Subscription>::create_registry(Default::default());
        let doc = parse_query(query).unwrap();
        let mut ctx = VisitorContext::new(&registry, &doc, None, None);
        let mut complexity = 0;
        let mut complexity_calculate = ComplexityCalculate::new(&mut complexity);
        visit(&mut complexity_calculate, &mut ctx, &doc);
        assert_eq!(complexity, expect_complexity);
    }

    #[test]
    fn simple_object() {
        check_complexity(
            r#"{
                simpleObj { a b }
            }"#,
            1,
        );

        check_complexity(
            r#"{
                simpleObj { a b c }
            }"#,
            6,
        );

        check_complexity(
            r#"{
                simpleObjs(count: 7) { a b c }
            }"#,
            7 * 5 + 2,
        );
    }

    #[test]
    fn complex_object() {
        check_complexity(
            r#"
        {
            value #1
        }"#,
            1,
        );

        check_complexity(
            r#"
        {
            value #1
            d #3
        }"#,
            4,
        );

        check_complexity(
            r#"
        {
            value obj { #2
                a b #2
            }
        }"#,
            4,
        );

        check_complexity(
            r#"
        {
            value obj { #2
                a b obj { #3
                    a b obj { #3
                        a #1
                    }
                }
            }
        }"#,
            9,
        );

        check_complexity(
            r#"
        fragment A on MyObj {
            a b ... A2 #2
        }

        fragment A2 on MyObj {
            obj { # 1
                a # 1
            }
        }

        query {
            obj { # 1
                ... A
            }
        }"#,
            5,
        );

        check_complexity(
            r#"
        {
            obj { # 1
                ... on MyObj {
                    a b #2
                    ... on MyObj {
                        obj { #1
                            a #1
                        }
                    }
                }
            }
        }"#,
            5,
        );

        check_complexity(
            r#"
        {
            objs(count: 10) {
                a b
            }
        }"#,
            20,
        );

        check_complexity(
            r#"
        {
            objs {
                a b
            }
        }"#,
            10,
        );

        check_complexity(
            r#"
        fragment A on MyObj {
            a b
        }

        query {
            objs(count: 10) {
                ... A
            }
        }"#,
            20,
        );
    }

    /// Counts the fields that are visited.
    struct Fields(usize);

    impl<'a> Visitor<'a> for Fields {
        fn mode(&self) -> VisitMode {
            VisitMode::Inline
        }

        fn enter_field(&mut self, _ctx: &mut VisitorContext<'a>, _field: &'a Positioned<Field>) {
            self.0 += 1;
        }
    }

    /// A chain of fragments, each of which spreads the next one twice.
    fn doubling(fragments: usize) -> String {
        let mut query = "{ obj { ...F1 } } ".to_owned();
        for n in 1..fragments {
            let next = n + 1;
            query += &format!("fragment F{n} on MyObj {{ a ...F{next} ...F{next} }} ");
        }
        query + &format!("fragment F{fragments} on MyObj {{ a }}")
    }

    #[test]
    fn fragments_are_visited_once() {
        let query = doubling(10);
        check_complexity(&query, 1 << 10);

        let registry =
            Schema::<Query, EmptyMutation, Subscription>::create_registry(Default::default());
        let doc = parse_query(&query).unwrap();
        let mut ctx = VisitorContext::new(&registry, &doc, None, None);
        let mut fields = Fields(0);
        visit(&mut fields, &mut ctx, &doc);
        assert_eq!(fields.0, 11);
    }

    #[test]
    fn complexity_does_not_overflow() {
        check_complexity(&doubling(100), usize::MAX);
        check_complexity(
            &doubling(100).replacen("obj", "obj2", 1),
            5 * u32::MAX as usize,
        );
    }

    #[test]
    fn a_fragment_on_two_types() {
        // Each operation has values of its own for the variables, and what a
        // field costs is a matter of the type it is selected on.
        check_complexity(
            r#"
        fragment A on Query { obj { a } simpleObjs { c } }
        query A { ...A ...A }
        query B { ...A }
        "#,
            3 * (2 + 5 * 5 + 2),
        );
        check_complexity(
            r#"
        fragment A on MyObj { a b }
        { obj { ...A c { ...A } } d { ...A } simpleObj { ...A } }
        "#,
            (1 + 2 + 1 + 2) + 3 + (1 + 0),
        );
    }

    #[test]
    fn complex_subscription() {
        check_complexity(
            r#"
        subscription {
            value #1
        }"#,
            1,
        );

        check_complexity(
            r#"
        subscription {
            value #1
            d #3
        }"#,
            4,
        );

        check_complexity(
            r#"
        subscription {
            value obj { #2
                a b #2
            }
        }"#,
            4,
        );

        check_complexity(
            r#"
        subscription {
            value obj { #2
                a b obj { #3
                    a b obj { #3
                        a #1
                    }
                }
            }
        }"#,
            9,
        );

        check_complexity(
            r#"
        fragment A on MyObj {
            a b ... A2 #2
        }

        fragment A2 on MyObj {
            obj { # 1
                a # 1
            }
        }

        subscription query {
            obj { # 1
                ... A
            }
        }"#,
            5,
        );

        check_complexity(
            r#"
        subscription {
            obj { # 1
                ... on MyObj {
                    a b #2
                    ... on MyObj {
                        obj { #1
                            a #1
                        }
                    }
                }
            }
        }"#,
            5,
        );

        check_complexity(
            r#"
        subscription {
            objs(count: 10) {
                a b
            }
        }"#,
            20,
        );

        check_complexity(
            r#"
        subscription {
            objs {
                a b
            }
        }"#,
            10,
        );

        check_complexity(
            r#"
        fragment A on MyObj {
            a b
        }

        subscription query {
            objs(count: 10) {
                ... A
            }
        }"#,
            20,
        );

        check_complexity(
            r#"
            query {
                obj2 { a b }
            }"#,
            10,
        );
    }
}
