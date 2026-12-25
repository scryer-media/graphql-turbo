use graphql_turbo_value::ConstValue;

use crate::{
    parser::types::{BaseType, ExecutableDocument, Type},
    registry::MetaTypeName,
    validation::{
        usage::Variables,
        visitor::{Misfits, RuleError, Visitor, VisitorContext},
    },
};

pub struct VariableInAllowedPosition;

impl<'a> Visitor<'a> for VariableInAllowedPosition {
    fn exit_document(&mut self, ctx: &mut VisitorContext<'a>, _doc: &'a ExecutableDocument) {
        let mut reached = std::mem::take(&mut ctx.reached);
        let (usage, registry) = (&ctx.usage, ctx.registry);
        let mut errors = Vec::new();
        let mut is_null_wrong = false;
        for index in usage.operations() {
            if errors.len() > ctx.max_errors {
                break;
            }
            let definitions = &usage.operation(index).1.node.variable_definitions;
            if definitions.is_empty() {
                continue;
            }
            let variables = Variables::new(definitions);
            for index in reached.only_from(usage, index) {
                for used in usage.positions(*index) {
                    let Some(at) = variables.find(used.name) else {
                        continue;
                    };
                    let definition = &definitions[at];
                    let ty = &definition.node.var_type.node;
                    let default = definition.node.default_value.as_ref();
                    let has_value = used.has_default
                        || default.is_some_and(|value| value.node != ConstValue::Null);
                    // A default makes a nullable variable fit where null does not.
                    let position = match used.ty {
                        MetaTypeName::NonNull(ty) if has_value => MetaTypeName::create(ty),
                        ty => ty,
                    };
                    // It can be null all the same.
                    is_null_wrong |= used.ty.is_non_null() && ty.nullable;
                    let message = if registry.concrete_type_by_parsed_type(ty).is_none() {
                        // Reported for the definition.
                        continue;
                    } else if !accepts(position, ty) {
                        format!(
                            "Variable \"{}\" of type \"{}\" used in position expecting type \"{}\"",
                            crate::echo(&used.name),
                            crate::echo(ty),
                            used.ty
                        )
                    } else if let Some(one_of) = used.one_of
                        && ty.nullable
                        && !has_value
                    {
                        // Its one field may be neither null nor left out. With a
                        // default, null is an error once it is given.
                        format!(
                            "Variable \"{}\" of type \"{}\" must be non-nullable to be used for OneOf Input Object \"{}\"",
                            crate::echo(&used.name),
                            crate::echo(ty),
                            one_of
                        )
                    } else {
                        continue;
                    };
                    errors.push(RuleError::new(vec![definition.pos, used.pos], message));
                }
            }
        }
        ctx.append_errors(errors);
        ctx.reached = reached;
        ctx.misfits = if ctx.usage.has_untyped_variables() {
            Misfits::Any
        } else if is_null_wrong {
            Misfits::Null
        } else {
            Misfits::None
        };
    }
}

/// Whether the values of a variable of type `ty` may be used in the position.
fn accepts(position: MetaTypeName<'_>, ty: &Type) -> bool {
    if position.is_non_null() && ty.nullable {
        return false;
    }
    match (position.unwrap_non_null(), &ty.base) {
        (MetaTypeName::Named(position), BaseType::Named(ty)) => position == ty.as_str(),
        (MetaTypeName::List(position), BaseType::List(ty)) => {
            accepts(MetaTypeName::create(position), ty)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn factory() -> VariableInAllowedPosition {
        VariableInAllowedPosition
    }

    #[test]
    fn boolean_into_boolean() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($booleanArg: Boolean)
          {
            complicatedArgs {
              booleanArgField(booleanArg: $booleanArg)
            }
          }
        "#,
        );
    }

    #[test]
    fn boolean_into_boolean_within_fragment() {
        expect_passes_rule!(
            factory,
            r#"
          fragment booleanArgFrag on ComplicatedArgs {
            booleanArgField(booleanArg: $booleanArg)
          }
          query Query($booleanArg: Boolean)
          {
            complicatedArgs {
              ...booleanArgFrag
            }
          }
        "#,
        );

        expect_passes_rule!(
            factory,
            r#"
          query Query($booleanArg: Boolean)
          {
            complicatedArgs {
              ...booleanArgFrag
            }
          }
          fragment booleanArgFrag on ComplicatedArgs {
            booleanArgField(booleanArg: $booleanArg)
          }
        "#,
        );
    }

    #[test]
    fn non_null_boolean_into_boolean() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($nonNullBooleanArg: Boolean!)
          {
            complicatedArgs {
              booleanArgField(booleanArg: $nonNullBooleanArg)
            }
          }
        "#,
        );
    }

    #[test]
    fn non_null_boolean_into_boolean_within_fragment() {
        expect_passes_rule!(
            factory,
            r#"
          fragment booleanArgFrag on ComplicatedArgs {
            booleanArgField(booleanArg: $nonNullBooleanArg)
          }
          query Query($nonNullBooleanArg: Boolean!)
          {
            complicatedArgs {
              ...booleanArgFrag
            }
          }
        "#,
        );
    }

    #[test]
    fn int_into_non_null_int_with_default() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($intArg: Int = 1)
          {
            complicatedArgs {
              nonNullIntArgField(nonNullIntArg: $intArg)
            }
          }
        "#,
        );
    }

    #[test]
    fn string_list_into_string_list() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($stringListVar: [String])
          {
            complicatedArgs {
              stringListArgField(stringListArg: $stringListVar)
            }
          }
        "#,
        );
    }

    #[test]
    fn non_null_string_list_into_string_list() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($stringListVar: [String!])
          {
            complicatedArgs {
              stringListArgField(stringListArg: $stringListVar)
            }
          }
        "#,
        );
    }

    #[test]
    fn string_into_string_list_in_item_position() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($stringVar: String)
          {
            complicatedArgs {
              stringListArgField(stringListArg: [$stringVar])
            }
          }
        "#,
        );
    }

    #[test]
    fn non_null_string_into_string_list_in_item_position() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($stringVar: String!)
          {
            complicatedArgs {
              stringListArgField(stringListArg: [$stringVar])
            }
          }
        "#,
        );
    }

    #[test]
    fn complex_input_into_complex_input() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($complexVar: ComplexInput)
          {
            complicatedArgs {
              complexArgField(complexArg: $complexVar)
            }
          }
        "#,
        );
    }

    #[test]
    fn complex_input_into_complex_input_in_field_position() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($boolVar: Boolean = false)
          {
            complicatedArgs {
              complexArgField(complexArg: {requiredArg: $boolVar})
            }
          }
        "#,
        );
    }

    #[test]
    fn non_null_boolean_into_non_null_boolean_in_directive() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($boolVar: Boolean!)
          {
            dog @include(if: $boolVar)
          }
        "#,
        );
    }

    #[test]
    fn boolean_in_non_null_in_directive_with_default() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($boolVar: Boolean = false)
          {
            dog @include(if: $boolVar)
          }
        "#,
        );
    }

    #[test]
    fn int_into_non_null_int() {
        expect_fails_rule!(
            factory,
            r#"
          query Query($intArg: Int) {
            complicatedArgs {
              nonNullIntArgField(nonNullIntArg: $intArg)
            }
          }
        "#,
        );
    }

    #[test]
    fn int_into_non_null_int_within_fragment() {
        expect_fails_rule!(
            factory,
            r#"
          fragment nonNullIntArgFieldFrag on ComplicatedArgs {
            nonNullIntArgField(nonNullIntArg: $intArg)
          }
          query Query($intArg: Int) {
            complicatedArgs {
              ...nonNullIntArgFieldFrag
            }
          }
        "#,
        );
    }

    #[test]
    fn int_into_non_null_int_within_nested_fragment() {
        expect_fails_rule!(
            factory,
            r#"
          fragment outerFrag on ComplicatedArgs {
            ...nonNullIntArgFieldFrag
          }
          fragment nonNullIntArgFieldFrag on ComplicatedArgs {
            nonNullIntArgField(nonNullIntArg: $intArg)
          }
          query Query($intArg: Int) {
            complicatedArgs {
              ...outerFrag
            }
          }
        "#,
        );
    }

    #[test]
    fn string_over_boolean() {
        expect_fails_rule!(
            factory,
            r#"
          query Query($stringVar: String) {
            complicatedArgs {
              booleanArgField(booleanArg: $stringVar)
            }
          }
        "#,
        );
    }

    #[test]
    fn string_into_string_list() {
        expect_fails_rule!(
            factory,
            r#"
          query Query($stringVar: String) {
            complicatedArgs {
              stringListArgField(stringListArg: $stringVar)
            }
          }
        "#,
        );
    }

    #[test]
    fn boolean_into_non_null_boolean_in_directive() {
        expect_fails_rule!(
            factory,
            r#"
          query Query($boolVar: Boolean) {
            dog @include(if: $boolVar)
          }
        "#,
        );
    }

    #[test]
    fn string_into_non_null_boolean_in_directive() {
        expect_fails_rule!(
            factory,
            r#"
          query Query($stringVar: String) {
            dog @include(if: $stringVar)
          }
        "#,
        );
    }

    #[test]
    fn non_null_list_into_list() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($list: [String!]!)
          {
            complicatedArgs {
              stringListArgField(stringListArg: $list)
            }
          }
        "#,
        );
    }

    #[test]
    fn nullable_into_non_null_with_default() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($opt: Int)
          {
            complicatedArgs {
              multipleOpts(opt1: $opt)
            }
          }
        "#,
        );
    }

    #[test]
    fn null_default_into_non_null() {
        expect_fails_rule!(
            factory,
            r#"
          query Query($int: Int = null)
          {
            complicatedArgs {
              nonNullIntArgField(nonNullIntArg: $int)
            }
          }
        "#,
        );
    }

    #[test]
    fn non_null_variable_in_one_of() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($a: Int!, $b: String!) {
            oneofArg(arg: { a: $a })
            oneofOpt(arg: { b: $b })
          }
        "#,
        );
    }

    #[test]
    fn nullable_variable_in_one_of() {
        expect_fails_rule!(
            factory,
            r#"
          query Query($a: Int) {
            oneofArg(arg: { a: $a })
          }
        "#,
        );
    }

    #[test]
    fn nullable_variable_with_default_in_one_of() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($b: String = "b") {
            oneofOpt(arg: { b: $b })
          }
        "#,
        );
        expect_fails_rule!(
            factory,
            r#"
          query Query($b: String = null) {
            oneofOpt(arg: { b: $b })
          }
        "#,
        );
    }

    #[test]
    fn nullable_variable_for_one_of() {
        expect_passes_rule!(
            factory,
            r#"
          query Query($arg: OneofArg) {
            oneofOpt(arg: $arg)
          }
        "#,
        );
    }
}
