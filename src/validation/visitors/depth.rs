use std::collections::HashMap;

use graphql_turbo_parser::types::Field;

use crate::{
    Positioned,
    validation::visitor::{InlinedFragment, VisitMode, Visitor, VisitorContext},
};

pub struct DepthCalculate<'ctx, 'a> {
    max_depth: &'a mut usize,
    current_depth: usize,
    /// The greatest depths outside of the fragments that are entered.
    outside: Vec<usize>,
    /// How many levels each fragment has.
    fragments: HashMap<InlinedFragment<'ctx>, usize>,
}

impl<'a> DepthCalculate<'_, 'a> {
    pub fn new(max_depth: &'a mut usize) -> Self {
        Self {
            max_depth,
            current_depth: 0,
            outside: Default::default(),
            fragments: Default::default(),
        }
    }
}

impl<'ctx> Visitor<'ctx> for DepthCalculate<'ctx, '_> {
    fn mode(&self) -> VisitMode {
        VisitMode::Inline
    }

    fn enter_inlined(&mut self, _fragment: InlinedFragment<'ctx>) {
        self.outside.push(*self.max_depth);
        *self.max_depth = self.current_depth;
    }

    fn exit_inlined(&mut self, fragment: InlinedFragment<'ctx>) {
        self.fragments
            .insert(fragment, *self.max_depth - self.current_depth);
        let outside = self.outside.pop().unwrap_or_default();
        *self.max_depth = (*self.max_depth).max(outside);
    }

    fn repeat_inlined(&mut self, fragment: InlinedFragment<'ctx>) {
        if let Some(levels) = self.fragments.get(&fragment) {
            *self.max_depth = (*self.max_depth).max(self.current_depth + levels);
        }
    }

    fn enter_field(&mut self, _ctx: &mut VisitorContext<'ctx>, _field: &'ctx Positioned<Field>) {
        self.current_depth += 1;
        *self.max_depth = (*self.max_depth).max(self.current_depth);
    }

    fn exit_field(&mut self, _ctx: &mut VisitorContext<'ctx>, _field: &'ctx Positioned<Field>) {
        self.current_depth -= 1;
    }
}

#[cfg(test)]
#[allow(clippy::diverging_sub_expression)]
mod tests {
    use super::*;
    use crate::{
        EmptyMutation, EmptySubscription, Object, Schema, parser::parse_query, validation::visit,
    };

    struct Query;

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

        async fn obj(&self) -> MyObj {
            todo!()
        }
    }

    fn check_depth(query: &str, expect_depth: usize) {
        let registry =
            Schema::<Query, EmptyMutation, EmptySubscription>::create_registry(Default::default());
        let doc = parse_query(query).unwrap();
        let mut ctx = VisitorContext::new(&registry, &doc, None, None);
        let mut depth = 0;
        let mut depth_calculate = DepthCalculate::new(&mut depth);
        visit(&mut depth_calculate, &mut ctx, &doc);
        assert_eq!(depth, expect_depth);
    }

    #[test]
    fn a_fragment_at_two_depths() {
        let fragment = "fragment A on MyObj { c { a } }";
        check_depth(
            &format!("{fragment} {{ obj {{ ...A c {{ c {{ ...A }} }} }} }}"),
            5,
        );
        check_depth(
            &format!("{fragment} {{ obj {{ c {{ c {{ ...A }} }} ...A }} }}"),
            5,
        );
        check_depth(
            &format!("{fragment} {{ obj {{ c {{ c {{ c {{ a }} }} }} ...A }} }}"),
            5,
        );
    }

    #[test]
    fn depth() {
        check_depth(
            r#"{
            value #1
        }"#,
            1,
        );

        check_depth(
            r#"
        {
            obj { #1
                a b #2
            }
        }"#,
            2,
        );

        check_depth(
            r#"
        {
            obj { # 1
                a b c { # 2
                    a b c { # 3
                        a b # 4
                    }
                }
            }
        }"#,
            4,
        );

        check_depth(
            r#"
        fragment A on MyObj {
            a b ... A2 #2
        }

        fragment A2 on MyObj {
            obj {
                a #3
            }
        }

        query {
            obj { # 1
                ... A
            }
        }"#,
            3,
        );

        check_depth(
            r#"
        {
            obj { # 1
                ... on MyObj {
                    a b #2
                    ... on MyObj {
                        obj {
                            a #3
                        }
                    }
                }
            }
        }"#,
            3,
        );
    }
}
