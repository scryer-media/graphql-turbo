// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::{
    parser::types::ExecutableDocument,
    validation::{
        usage::Definition,
        visitor::{RuleError, Visitor, VisitorContext},
    },
};

pub struct NoUnusedFragments;

impl<'a> Visitor<'a> for NoUnusedFragments {
    fn exit_document(&mut self, ctx: &mut VisitorContext<'a>, _doc: &'a ExecutableDocument) {
        if ctx.usage.fragments().is_empty() {
            return;
        }
        let mut reached = std::mem::take(&mut ctx.reached);
        let usage = std::mem::take(&mut ctx.usage);
        let mut operations = usage.operations();
        if let Some(operation) = operations.next() {
            reached.only_from(&usage, operation, &ctx.limits);
        }
        for operation in operations {
            reached.follow(&usage, operation);
        }

        for index in usage.fragments() {
            if let Definition::Fragment(name, fragment) = usage.definition(index)
                && !reached.contains(index)
                && !ctx.report(|| {
                    RuleError::new(
                        vec![fragment.pos],
                        format!(r#"Fragment "{}" is never used"#, crate::echo(name)),
                    )
                })
            {
                break;
            }
        }
        ctx.usage = usage;
        ctx.reached = reached;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn factory() -> NoUnusedFragments {
        NoUnusedFragments
    }

    #[test]
    fn all_fragment_names_are_used() {
        expect_passes_rule!(
            factory,
            r#"
          {
            human(id: 4) {
              ...HumanFields1
              ... on Human {
                ...HumanFields2
              }
            }
          }
          fragment HumanFields1 on Human {
            name
            ...HumanFields3
          }
          fragment HumanFields2 on Human {
            name
          }
          fragment HumanFields3 on Human {
            name
          }
        "#,
        );
    }

    #[test]
    fn all_fragment_names_are_used_by_multiple_operations() {
        expect_passes_rule!(
            factory,
            r#"
          query Foo {
            human(id: 4) {
              ...HumanFields1
            }
          }
          query Bar {
            human(id: 4) {
              ...HumanFields2
            }
          }
          fragment HumanFields1 on Human {
            name
            ...HumanFields3
          }
          fragment HumanFields2 on Human {
            name
          }
          fragment HumanFields3 on Human {
            name
          }
        "#,
        );
    }

    #[test]
    fn contains_unknown_fragments() {
        expect_fails_rule!(
            factory,
            r#"
          query Foo {
            human(id: 4) {
              ...HumanFields1
            }
          }
          query Bar {
            human(id: 4) {
              ...HumanFields2
            }
          }
          fragment HumanFields1 on Human {
            name
            ...HumanFields3
          }
          fragment HumanFields2 on Human {
            name
          }
          fragment HumanFields3 on Human {
            name
          }
          fragment Unused1 on Human {
            name
          }
          fragment Unused2 on Human {
            name
          }
        "#,
        );
    }

    #[test]
    fn contains_unknown_fragments_with_ref_cycle() {
        expect_fails_rule!(
            factory,
            r#"
          query Foo {
            human(id: 4) {
              ...HumanFields1
            }
          }
          query Bar {
            human(id: 4) {
              ...HumanFields2
            }
          }
          fragment HumanFields1 on Human {
            name
            ...HumanFields3
          }
          fragment HumanFields2 on Human {
            name
          }
          fragment HumanFields3 on Human {
            name
          }
          fragment Unused1 on Human {
            name
            ...Unused2
          }
          fragment Unused2 on Human {
            name
            ...Unused1
          }
        "#,
        );
    }

    #[test]
    fn contains_unknown_and_undef_fragments() {
        expect_fails_rule!(
            factory,
            r#"
          query Foo {
            human(id: 4) {
              ...bar
            }
          }
          fragment foo on Human {
            name
          }
        "#,
        );
    }
}
