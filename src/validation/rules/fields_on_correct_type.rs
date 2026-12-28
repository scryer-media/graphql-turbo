// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use crate::{
    ErrorCode, Positioned,
    parser::types::Field,
    validation::visitor::{Visitor, VisitorContext},
};

#[derive(Default)]
pub struct FieldsOnCorrectType;

impl<'a> Visitor<'a> for FieldsOnCorrectType {
    fn enter_field(&mut self, ctx: &mut VisitorContext<'a>, field: &'a Positioned<Field>) {
        if let Some(parent_type) = ctx.parent_type()
            && !ctx.is_stopped()
            && ctx.field.is_none()
        {
            let introspection = matches!(field.node.name.node.as_str(), "__schema" | "__type")
                && parent_type.name() == ctx.registry.query_type;
            let code = if introspection {
                ErrorCode::IntrospectionDisabled
            } else {
                ErrorCode::ValidationFailed
            };
            let names = parent_type
                .fields()
                .into_iter()
                .flat_map(|fields| fields.keys());
            let suggestion = ctx.suggestion(
                std::ptr::from_ref(parent_type).addr(),
                names.map(AsRef::as_ref),
                &field.node.name.node,
            );
            ctx.report_coded_error(
                code,
                vec![field.pos],
                format!(
                    "Unknown field \"{}\" on type \"{}\".{suggestion}",
                    crate::echo(&field.node.name),
                    parent_type.name(),
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        parser::parse_query,
        registry::{MetaField, ObjectBuilder, Registry},
        validation::{suggestion::LETTERS_COMPARED, visitor::visit},
    };

    pub fn factory() -> FieldsOnCorrectType {
        FieldsOnCorrectType
    }

    #[test]
    fn suggestions_take_so_much_and_no_more() {
        const FIELDS: usize = 500;
        let long = "a".repeat(59);
        let fields = (0..FIELDS).map(|n| {
            let name = format!("f{long}{n:04}");
            (name.clone().into(), MetaField::new(name, "Int"))
        });
        let query = ObjectBuilder::new("Query", fields.collect()).build();
        let mut registry = Registry {
            query_type: "Query".into(),
            enable_suggestions: true,
            ..Default::default()
        };
        registry.types.insert("Query".into(), query);
        let run = |names: &dyn Fn(usize) -> String| {
            let names = (0..20).map(names).collect::<String>();
            let document = parse_query(format!("{{ {names} }}")).unwrap();
            let mut ctx = VisitorContext::new(&registry, &document, None, None);
            let before = LETTERS_COMPARED.get();
            visit(&mut FieldsOnCorrectType, &mut ctx, &document);
            let messages = ctx.errors.into_iter().map(|err| err.message);
            let compared = LETTERS_COMPARED.get() - before;
            (messages.collect::<Vec<_>>(), compared)
        };

        // The same name is looked for once.
        let (messages, compared) = run(&|_| format!("f{long}000x "));
        let known = [0, 1, 2, 3, 4]
            .map(|n| format!("\"f{long}000{n}\""))
            .join(", ");
        let message =
            format!("Unknown field \"f{long}000x\" on type \"Query\". Did you mean {known}?");
        assert_eq!(messages, vec![message; 20]);
        assert!(compared <= FIELDS * 64 * 64, "{compared} for one name");

        // Others are still errors once there was too much to do.
        let (messages, compared) = run(&|n| format!("f{long}00x{} ", char::from(b'a' + n as u8)));
        assert_eq!(messages.len(), 20);
        assert!(messages[0].contains("Did you mean"), "{}", messages[0]);
        assert_eq!(
            messages[19],
            format!("Unknown field \"f{long}00xt\" on type \"Query\".")
        );
        assert!(compared <= 4_000_000, "{compared} for all of them");
    }

    #[test]
    fn a_few_wrong_names_have_suggestions() {
        let document = parse_query("{ dog { nam barkVolum nam zzzzzz } }").unwrap();
        let errors = crate::validation::test_harness::validate(&document, factory).unwrap_err();
        let messages = errors.iter().map(|err| &*err.message).collect::<Vec<_>>();
        assert_eq!(
            messages,
            [
                "Unknown field \"nam\" on type \"Dog\". Did you mean \"name\"?",
                "Unknown field \"barkVolum\" on type \"Dog\". Did you mean \"barkVolume\"?",
                "Unknown field \"nam\" on type \"Dog\". Did you mean \"name\"?",
                "Unknown field \"zzzzzz\" on type \"Dog\".",
            ]
        );
    }

    #[test]
    fn selection_on_object() {
        expect_passes_rule!(
            factory,
            r#"
          fragment objectFieldSelection on Dog {
            __typename
            name
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn aliased_selection_on_object() {
        expect_passes_rule!(
            factory,
            r#"
          fragment aliasedObjectFieldSelection on Dog {
            tn : __typename
            otherName : name
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn selection_on_interface() {
        expect_passes_rule!(
            factory,
            r#"
          fragment interfaceFieldSelection on Pet {
            __typename
            name
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn aliased_selection_on_interface() {
        expect_passes_rule!(
            factory,
            r#"
          fragment interfaceFieldSelection on Pet {
            otherName : name
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn lying_alias_selection() {
        expect_passes_rule!(
            factory,
            r#"
          fragment lyingAliasSelection on Dog {
            name : nickname
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn ignores_unknown_type() {
        expect_passes_rule!(
            factory,
            r#"
          fragment unknownSelection on UnknownType {
            unknownField
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn nested_unknown_fields() {
        expect_fails_rule!(
            factory,
            r#"
          fragment typeKnownAgain on Pet {
            unknown_pet_field {
              ... on Cat {
                unknown_cat_field
              }
            }
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn unknown_field_on_fragment() {
        expect_fails_rule!(
            factory,
            r#"
          fragment fieldNotDefined on Dog {
            meowVolume
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn ignores_deeply_unknown_field() {
        expect_fails_rule!(
            factory,
            r#"
          fragment deepFieldNotDefined on Dog {
            unknown_field {
              deeper_unknown_field
            }
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn unknown_subfield() {
        expect_fails_rule!(
            factory,
            r#"
          fragment subFieldNotDefined on Human {
            pets {
              unknown_field
            }
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn unknown_field_on_inline_fragment() {
        expect_fails_rule!(
            factory,
            r#"
          fragment fieldNotDefined on Pet {
            ... on Dog {
              meowVolume
            }
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn unknown_aliased_target() {
        expect_fails_rule!(
            factory,
            r#"
          fragment aliasedFieldTargetNotDefined on Dog {
            volume : mooVolume
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn unknown_aliased_lying_field_target() {
        expect_fails_rule!(
            factory,
            r#"
          fragment aliasedLyingFieldTargetNotDefined on Dog {
            barkVolume : kawVolume
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn not_defined_on_interface() {
        expect_fails_rule!(
            factory,
            r#"
          fragment notDefinedOnInterface on Pet {
            tailLength
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn defined_in_concrete_types_but_not_interface() {
        expect_fails_rule!(
            factory,
            r#"
          fragment definedOnImplementorsButNotInterface on Pet {
            nickname
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn meta_field_on_union() {
        expect_passes_rule!(
            factory,
            r#"
          fragment definedOnImplementorsButNotInterface on Pet {
            __typename
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn fields_on_union() {
        expect_fails_rule!(
            factory,
            r#"
          fragment definedOnImplementorsQueriedOnUnion on CatOrDog {
            name
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn typename_on_union() {
        expect_passes_rule!(
            factory,
            r#"
          fragment objectFieldSelection on Pet {
            __typename
            ... on Dog {
              name
            }
            ... on Cat {
              name
            }
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn valid_field_in_inline_fragment() {
        expect_passes_rule!(
            factory,
            r#"
          fragment objectFieldSelection on Pet {
            ... on Dog {
              name
            }
            ... {
              name
            }
          }
          { __typename }
        "#,
        );
    }

    #[test]
    fn typename_in_subscription_root() {
        expect_fails_rule!(factory, "subscription { __typename }");
    }
}
