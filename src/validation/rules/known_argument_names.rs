// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use graphql_turbo_value::Value;

use crate::{
    Name, Positioned,
    parser::types::{Directive, Field},
    validation::visitor::{Visitor, VisitorContext},
};

/// Has what the arguments belong to.
#[derive(Default)]
pub struct KnownArgumentNames<'a> {
    of: Option<Of<'a>>,
}

#[derive(Copy, Clone)]
enum Of<'a> {
    Directive(&'a str),
    Field {
        field_name: &'a str,
        type_name: &'a str,
    },
}

impl<'a> Visitor<'a> for KnownArgumentNames<'a> {
    fn enter_directive(
        &mut self,
        _ctx: &mut VisitorContext<'a>,
        directive: &'a Positioned<Directive>,
    ) {
        self.of = Some(Of::Directive(&directive.node.name.node));
    }

    fn enter_argument(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        name: &'a Positioned<Name>,
        _value: &'a Positioned<Value>,
    ) {
        if !ctx.is_stopped()
            && ctx.argument.is_none()
            && let Some(arguments) = ctx.arguments
            && let Some(of) = self.of
        {
            let suggestion = ctx.suggestion(
                std::ptr::from_ref(arguments).addr(),
                arguments.keys().map(AsRef::as_ref),
                &name.node,
            );
            let message = match of {
                Of::Field {
                    field_name,
                    type_name,
                } => format!(
                    "Unknown argument \"{}\" on field \"{}\" of type \"{}\".{suggestion}",
                    crate::echo(name),
                    field_name,
                    type_name,
                ),
                Of::Directive(directive_name) => format!(
                    "Unknown argument \"{}\" on directive \"{}\".{suggestion}",
                    crate::echo(name),
                    directive_name,
                ),
            };
            ctx.report_error(vec![name.pos], message);
        }
    }

    fn enter_field(&mut self, ctx: &mut VisitorContext<'a>, field: &'a Positioned<Field>) {
        self.of = ctx.parent_type().map(|parent_type| Of::Field {
            field_name: &field.node.name.node,
            type_name: parent_type.name(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn factory<'a>() -> KnownArgumentNames<'a> {
        KnownArgumentNames::default()
    }

    #[test]
    fn single_arg_is_known() {
        expect_passes_rule!(
            factory,
            r#"
          fragment argOnRequiredArg on Dog {
            doesKnowCommand(dogCommand: SIT)
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn multiple_args_are_known() {
        expect_passes_rule!(
            factory,
            r#"
          fragment multipleArgs on ComplicatedArgs {
            multipleReqs(req1: 1, req2: 2)
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn ignores_args_of_unknown_fields() {
        expect_passes_rule!(
            factory,
            r#"
          fragment argOnUnknownField on Dog {
            unknownField(unknownArg: SIT)
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn multiple_args_in_reverse_order_are_known() {
        expect_passes_rule!(
            factory,
            r#"
          fragment multipleArgsReverseOrder on ComplicatedArgs {
            multipleReqs(req2: 2, req1: 1)
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn no_args_on_optional_arg() {
        expect_passes_rule!(
            factory,
            r#"
          fragment noArgOnOptionalArg on Dog {
            isHousetrained
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn args_are_known_deeply() {
        expect_passes_rule!(
            factory,
            r#"
          {
            dog {
              doesKnowCommand(dogCommand: SIT)
            }
            human {
              pet {
                ... on Dog {
                  doesKnowCommand(dogCommand: SIT)
                }
              }
            }
          }
        "#,
        );
    }

    #[test]
    fn directive_args_are_known() {
        expect_passes_rule!(
            factory,
            r#"
          {
            dog @skip(if: true)
          }
        "#,
        );
    }

    #[test]
    fn undirective_args_are_invalid() {
        expect_fails_rule!(
            factory,
            r#"
          {
            dog @skip(unless: true)
          }
        "#,
        );
    }

    #[test]
    fn invalid_arg_name() {
        expect_fails_rule!(
            factory,
            r#"
          fragment invalidArgName on Dog {
            doesKnowCommand(unknown: true)
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn unknown_args_amongst_known_args() {
        expect_fails_rule!(
            factory,
            r#"
          fragment oneGoodArgOneInvalidArg on Dog {
            doesKnowCommand(whoknows: 1, dogCommand: SIT, unknown: true)
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn unknown_args_deeply() {
        expect_fails_rule!(
            factory,
            r#"
          {
            dog {
              doesKnowCommand(unknown: true)
            }
            human {
              pet {
                ... on Dog {
                  doesKnowCommand(unknown: true)
                }
              }
            }
          }
        "#,
        );
    }

    #[test]
    fn a_few_wrong_names_have_suggestions() {
        let query = "{ dog { name(surnam: true, surnam: true, z: 1) @skip(iff: true) } }";
        let document = crate::parser::parse_query(query).unwrap();
        let errors = crate::validation::test_harness::validate(&document, factory).unwrap_err();
        let messages = errors.iter().map(|err| &*err.message).collect::<Vec<_>>();
        let surname = "Unknown argument \"surnam\" on field \"name\" of type \"Dog\". Did you mean \"surname\"?";
        assert_eq!(
            messages,
            [
                surname,
                surname,
                "Unknown argument \"z\" on field \"name\" of type \"Dog\".",
                "Unknown argument \"iff\" on directive \"skip\".",
            ]
        );
    }
}
