// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use graphql_turbo_value::Value;

use crate::{
    Name, Positioned,
    hash::{HashSet, IndexMap},
    parser::types::{Directive, Field},
    registry::{MetaInputValue, MetaTypeName, Text},
    validation::visitor::{RuleError, Visitor, VisitorContext},
};

#[cfg(test)]
thread_local! {
    /// How many names of arguments were looked at on this thread.
    static NAMES_READ: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Default)]
pub struct ProvidedNonNullArguments;

impl<'a> Visitor<'a> for ProvidedNonNullArguments {
    fn enter_directive(
        &mut self,
        ctx: &mut VisitorContext<'a>,
        directive: &'a Positioned<Directive>,
    ) {
        if let Some(schema_directive) = ctx.directive {
            for arg in missing(&schema_directive.args, &directive.node.arguments) {
                let has_room = ctx.report(|| {
                    RuleError::new(
                        vec![directive.pos],
                        format!(
                            "Directive \"@{}\" argument \"{}\" of type \"{}\" is required but not provided",
                            directive.node.name, arg.name(), arg.ty()
                        ),
                    )
                });
                if !has_room {
                    return;
                }
            }
        }
    }

    fn enter_field(&mut self, ctx: &mut VisitorContext<'a>, field: &'a Positioned<Field>) {
        if let Some(schema_field) = ctx.field {
            for arg in missing(schema_field.args(), &field.node.arguments) {
                let has_room = ctx.report(|| {
                    RuleError::new(
                        vec![field.pos],
                        format!(
                            r#"Field "{}" argument "{}" of type "{}" is required but not provided"#,
                            field.node.name,
                            arg.name(),
                            arg.ty()
                        ),
                    )
                });
                if !has_room {
                    return;
                }
            }
        }
    }
}

type Arguments = [(Positioned<Name>, Positioned<Value>)];

/// Up to this many arguments are compared sooner than hashed.
const FEW: usize = 16;

/// The arguments of the schema that have to be written, and are not.
fn missing<'a>(
    args: &'a IndexMap<Text, MetaInputValue>,
    arguments: &'a Arguments,
) -> impl Iterator<Item = &'a MetaInputValue> {
    // Of many, so that these are gone through once and not for each of the schema: the
    // same one may be there any number of times.
    let mut many = None;
    args.values().filter(move |arg| {
        if !MetaTypeName::create(arg.ty()).is_non_null() || arg.default_value().is_some() {
            return false;
        }
        if arguments.len() <= FEW {
            return !names(arguments).any(|name| name == arg.name());
        }
        let many = many.get_or_insert_with(|| names(arguments).collect::<HashSet<_>>());
        !many.contains(arg.name())
    })
}

fn names(arguments: &Arguments) -> impl Iterator<Item = &str> {
    arguments.iter().map(|(name, _)| {
        #[cfg(test)]
        NAMES_READ.set(NAMES_READ.get() + 1);
        name.node.as_str()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::__DirectiveLocation,
        parser::{parse_query, types::Selection},
        registry,
    };

    pub fn factory() -> ProvidedNonNullArguments {
        ProvidedNonNullArguments
    }

    #[test]
    fn ignores_unknown_arguments() {
        expect_passes_rule!(
            factory,
            r#"
          {
            dog {
              isHousetrained(unknownArgument: true)
            }
          }
        "#,
        );
    }

    #[test]
    fn arg_on_optional_arg() {
        expect_passes_rule!(
            factory,
            r#"
            {
              dog {
                isHousetrained(atOtherHomes: true)
              }
            }
        "#,
        );
    }

    #[test]
    fn no_arg_on_optional_arg() {
        expect_passes_rule!(
            factory,
            r#"
            {
              dog {
                isHousetrained
              }
            }
        "#,
        );
    }

    #[test]
    fn multiple_args() {
        expect_passes_rule!(
            factory,
            r#"
            {
              complicatedArgs {
                multipleReqs(req1: 1, req2: 2)
              }
            }
        "#,
        );
    }

    #[test]
    fn multiple_args_reverse_order() {
        expect_passes_rule!(
            factory,
            r#"
            {
              complicatedArgs {
                multipleReqs(req2: 2, req1: 1)
              }
            }
        "#,
        );
    }

    #[test]
    fn no_args_on_multiple_optional() {
        expect_passes_rule!(
            factory,
            r#"
            {
              complicatedArgs {
                multipleOpts
              }
            }
        "#,
        );
    }

    #[test]
    fn one_arg_on_multiple_optional() {
        expect_passes_rule!(
            factory,
            r#"
            {
              complicatedArgs {
                multipleOpts(opt1: 1)
              }
            }
        "#,
        );
    }

    #[test]
    fn second_arg_on_multiple_optional() {
        expect_passes_rule!(
            factory,
            r#"
            {
              complicatedArgs {
                multipleOpts(opt2: 1)
              }
            }
        "#,
        );
    }

    #[test]
    fn muliple_reqs_on_mixed_list() {
        expect_passes_rule!(
            factory,
            r#"
            {
              complicatedArgs {
                multipleOptAndReq(req1: 3, req2: 4)
              }
            }
        "#,
        );
    }

    #[test]
    fn multiple_reqs_and_one_opt_on_mixed_list() {
        expect_passes_rule!(
            factory,
            r#"
            {
              complicatedArgs {
                multipleOptAndReq(req1: 3, req2: 4, opt1: 5)
              }
            }
        "#,
        );
    }

    #[test]
    fn all_reqs_on_opts_on_mixed_list() {
        expect_passes_rule!(
            factory,
            r#"
            {
              complicatedArgs {
                multipleOptAndReq(req1: 3, req2: 4, opt1: 5, opt2: 6)
              }
            }
        "#,
        );
    }

    #[test]
    fn missing_one_non_nullable_argument() {
        expect_fails_rule!(
            factory,
            r#"
            {
              complicatedArgs {
                multipleReqs(req2: 2)
              }
            }
        "#,
        );
    }

    #[test]
    fn missing_multiple_non_nullable_arguments() {
        expect_fails_rule!(
            factory,
            r#"
            {
              complicatedArgs {
                multipleReqs
              }
            }
        "#,
        );
    }

    #[test]
    fn incorrect_value_and_missing_argument() {
        expect_fails_rule!(
            factory,
            r#"
            {
              complicatedArgs {
                multipleReqs(req1: "one")
              }
            }
        "#,
        );
    }

    #[test]
    fn ignores_unknown_directives() {
        expect_passes_rule!(
            factory,
            r#"
            {
              dog @unknown
            }
        "#,
        );
    }

    #[test]
    fn with_directives_of_valid_types() {
        expect_passes_rule!(
            factory,
            r#"
            {
              dog @include(if: true) {
                name
              }
              human @skip(if: false) {
                name
              }
            }
        "#,
        );
    }

    #[test]
    fn with_directive_with_missing_types() {
        expect_fails_rule!(
            factory,
            r#"
            {
              dog @include {
                name @skip
              }
            }
        "#,
        );
    }

    /// A field, and the same with a directive, whose first argument is there `repeated`
    /// times, with each of the other required ones but the last after it.
    fn check_repeated(repeated: usize) {
        const REQUIRED: usize = 64;
        let args = (0..REQUIRED)
            .map(|n| Text::from(format!("a{n}")))
            .map(|name| (name.clone(), registry::MetaInputValue::new(name, "Int!")))
            .collect::<IndexMap<_, _>>();
        let mut arguments = "a0: 0 ".repeat(repeated);
        for n in 1..REQUIRED - 1 {
            arguments += &format!("a{n}: 0 ");
        }
        let document = parse_query(format!("{{ value({arguments}) @wide({arguments}) }}")).unwrap();
        let operation = document.operations.iter().next().unwrap().1;
        let Selection::Field(field) = &operation.node.selection_set.node.items[0].node else {
            unreachable!();
        };

        let mut schema_field = registry::MetaField::new("value", "Int");
        schema_field.set_args(args.clone());
        let directive = registry::MetaDirective {
            name: "wide".into(),
            description: None,
            locations: vec![__DirectiveLocation::FIELD],
            args,
            is_repeatable: false,
            deprecation: registry::Deprecation::NoDeprecated,
            visible: None,
            composable: None,
        };
        let registry = registry::Registry::default();
        let mut ctx = VisitorContext::new(&registry, &document, None, None);
        ctx.field = Some(&schema_field);
        ctx.directive = Some(&directive);

        let before = NAMES_READ.get();
        ProvidedNonNullArguments.enter_field(&mut ctx, field);
        ProvidedNonNullArguments.enter_directive(&mut ctx, &field.node.directives[0]);
        let read = NAMES_READ.get() - before;
        let messages = ctx
            .errors
            .iter()
            .map(|err| &*err.message)
            .collect::<Vec<_>>();
        assert_eq!(
            messages,
            [
                r#"Field "value" argument "a63" of type "Int!" is required but not provided"#,
                r#"Directive "@wide" argument "a63" of type "Int!" is required but not provided"#,
            ]
        );
        // Once for the field, and once for the directive.
        let written = 2 * (repeated + REQUIRED - 2);
        assert!(read <= written, "{read} names were read of {written}");
    }

    #[test]
    fn arguments_are_read_once_however_often_one_is_repeated() {
        check_repeated(1);
        check_repeated(1000);
    }
}
