//! What the macros say about arguments that they cannot read.

use graphql_turbo_codegen::{MacroKind, Mode, expand};
use proc_macro2::{TokenStream, TokenTree};
use syn::parse_quote;

/// The messages of the `compile_error!` calls that a macro expands to, if it
/// does not expand to anything else.
fn errors(kind: MacroKind, args: &str, item: &str) -> Vec<String> {
    fn literals(tokens: TokenStream, messages: &mut Vec<String>) {
        for tree in tokens {
            match tree {
                TokenTree::Group(group) => literals(group.stream(), messages),
                TokenTree::Literal(literal) => {
                    let message: syn::LitStr = syn::parse_quote!(#literal);
                    messages.push(message.value());
                }
                _ => {}
            }
        }
    }

    let result = expand(
        kind,
        Mode::Full,
        args.parse().expect("arguments are tokens"),
        item.parse().expect("an item is tokens"),
        || parse_quote!(::graphql_turbo),
    );
    let mut messages = Vec::new();
    if let Err(tokens) = result {
        literals(tokens, &mut messages);
    }
    messages
}

#[test]
fn arguments_of_a_type() {
    for (args, expected) in [
        ("name = \"B\", complex, shareable = false", &[][..]),
        ("complex = \"true\"", &[]),
        ("tag = \"a\", tag = \"b\"", &[]),
        ("crate = \"a::b\"", &[]),
        ("crate = a::b, guard = A.and(B), visible = \"f\"", &[]),
        ("concrete(name = \"B\", params(i32, \"Vec<i32>\"))", &[]),
        (
            "cache_control(max_age = \"30\", private), unresolvable",
            &[],
        ),
        (
            "rename_fields = \"lowercase\", rename_args(snake_case)",
            &[],
        ),
        (
            "nam = \"B\"",
            &["Unknown field: `nam`. Did you mean `name`?"],
        ),
        ("fake_it", &["Unknown field: `fake_it`"]),
        ("a::b = 1", &["Unknown field: `a::b`"]),
        ("name = 1", &["Unexpected type `int`"]),
        ("name", &["Unexpected meta-item format `word`"]),
        ("name(x)", &["Unexpected meta-item format `list`"]),
        ("\"name\"", &["Unexpected meta-item format `literal`"]),
        ("name = x", &["Unexpected type `path`"]),
        ("name = \"B\", name = \"C\"", &["Duplicate field `name`"]),
        (
            "name =",
            &["unexpected end of input, expected an expression"],
        ),
        ("= 1", &["expected identifier or literal"]),
        ("name = #[x]", &["unexpected attribute inside of attribute"]),
        ("complex = \"yes\"", &["Unknown value: `yes`"]),
        (
            "cache_control(max_age = -1)",
            &["invalid digit found in string"],
        ),
        (
            "rename_fields = \"camel\"",
            &["Unknown value: `camel`. Did you mean `camelCase`?"],
        ),
        (
            "rename_fields(kebab)",
            &[
                "Unknown field: `kebab`. Available values: `PascalCase`, `SCREAMING_SNAKE_CASE`, \
               `UPPERCASE`, `camelCase`, `lowercase`, `snake_case`",
            ],
        ),
        ("rename_fields()", &["Too few items: Expected at least 1"]),
        (
            "rename_fields(camelCase, lowercase)",
            &["Too many items: Expected no more than 1"],
        ),
        (
            "concrete()",
            &["Missing field `name`", "Missing field `params`"],
        ),
        // An argument that cannot be read is not missing as well.
        (
            "concrete(name = 1, params(2))",
            &["Unexpected type `int`", "Invalid path list"],
        ),
        // Everything that is wrong is reported at once.
        (
            "name = 1, serail, complex = 4",
            &[
                "Unexpected type `int`",
                "Unknown field: `serail`. Did you mean `serial`?",
                "Unexpected type `int`",
            ],
        ),
    ] {
        let item = format!("#[graphql({args})] struct A {{ a: i32 }}");
        assert_eq!(
            errors(MacroKind::SimpleObject, "", &item),
            expected,
            "{args}"
        );
    }
}

#[test]
fn arguments_of_fields_are_read_with_those_of_the_type() {
    let item = "#[graphql(foo)] #[graphql(name = \"B\")] #[graphql]
        struct A { #[graphql(bar)] a: i32, #[graphql(name = 1)] b: i32 }";
    assert_eq!(
        errors(MacroKind::SimpleObject, "", item),
        [
            "Unknown field: `foo`",
            "Unknown field: `bar`",
            "Unexpected type `int`"
        ]
    );
}

#[test]
fn arguments_of_attribute_macros() {
    let item = "impl A { async fn a(&self) -> i32 { 0 } }";
    assert_eq!(
        errors(MacroKind::Object, "extend", item),
        ["Unknown field: `extend`. Did you mean `extends`?"]
    );
    let item = "impl A { #[graphql(foo)] async fn a(&self) -> i32 { 0 } }";
    assert_eq!(
        errors(MacroKind::Object, "", item),
        ["Unknown field: `foo`"]
    );
    let item = "impl A { async fn a(&self, #[graphql(default = x)] b: i32) -> i32 { b } }";
    assert_eq!(
        errors(MacroKind::Object, "", item),
        ["Unexpected type `path`"]
    );
}

#[test]
fn items_of_the_wrong_kind() {
    let union = "union A { a: i32 }";
    assert_eq!(
        errors(MacroKind::Union, "", union),
        ["Unions are not supported"]
    );
    let item = "#[graphql = 1] struct A { a: i32 }";
    assert_eq!(
        errors(MacroKind::SimpleObject, "", item),
        ["Name-value arguments are not supported. Use #[graphql(...)]"]
    );
}
