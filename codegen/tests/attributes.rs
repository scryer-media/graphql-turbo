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
        ("rename_fields = \"lowercase\"", &[]),
        // Its fields have no arguments.
        ("rename_args(snake_case)", &["Unknown field: `rename_args`"]),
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

/// What would do nothing is refused.
#[test]
fn arguments_without_a_use() {
    for (kind, item, expected) in [
        (
            MacroKind::Object,
            "impl A { async fn a(&self, #[graphql(key)] b: i32) -> i32 { b } }",
            "Only an argument of an `entity` resolver can be a `key`.",
        ),
        (
            MacroKind::SimpleObject,
            "struct A { #[graphql(derived(name = \"c\"))] b: i32 }",
            "Missing field `into`",
        ),
        (
            MacroKind::Object,
            "impl A { #[graphql(derived(into = \"B\"))] async fn a(&self) -> i32 { 0 } }",
            "Missing field `name`",
        ),
    ] {
        assert_eq!(errors(kind, "", item), [expected], "{item}");
    }
    let args = "concrete(name = \"B\", params(i32), input_name = \"C\")";
    let item = "impl<T: OutputType> A<T> { async fn a(&self) -> i32 { 0 } }";
    assert_eq!(
        errors(MacroKind::Object, args, item),
        ["`input_name` is for the derive macros, not for `#[Object]`."]
    );
}

/// `Description` has no arguments of its own, so those of the type are for the others.
/// It is no field of the schema, and its arguments are none either.
#[test]
fn arguments_of_an_entity_resolver() {
    let entity = |more: &str, arg: &str| {
        let item = format!(
            "impl A {{ #[graphql(entity{more})] async fn a(&self, {arg} b: i32) -> A {{ A }} }}"
        );
        errors(MacroKind::Object, "", &item)
    };
    let all = "#[graphql(key, name = \"c\", validator(maximum = 1), process_with = f, secret)]";
    assert_eq!(entity(", guard = A", all), [""; 0]);
    for (more, name) in [
        ("skip", "skip"),
        ("name = \"b\"", "name"),
        ("deprecation = \"no\"", "deprecation"),
        ("cache_control(max_age = 1)", "cache_control"),
        ("visible = false", "visible"),
        ("complexity = 5", "complexity"),
        ("flatten", "flatten"),
        ("tag = \"b\"", "tag"),
        ("shareable", "shareable"),
    ] {
        let expected =
            format!("An entity resolver has no use for `{name}`: it is not in the schema.");
        assert_eq!(entity(&format!(", {more}"), ""), [expected], "{more}");
    }
    for (arg, name) in [
        ("desc = \"b\"", "desc"),
        ("default = 1", "default"),
        ("default", "default"),
        ("default_with = \"1\"", "default_with"),
        ("visible = false", "visible"),
        ("inaccessible", "inaccessible"),
        ("deprecation", "deprecation"),
        ("tag = \"b\"", "tag"),
        ("directive = a::apply()", "directive"),
    ] {
        let expected = format!(
            "An argument of an entity resolver has no use for `{name}`: it is not in the schema."
        );
        assert_eq!(
            entity("", &format!("#[graphql({arg})]")),
            [expected],
            "{arg}"
        );
    }
}

#[test]
fn arguments_of_a_description() {
    let item =
        "#[graphql(name = \"B\", tag = \"a\", crate = \"a::b\", validator(c))] struct A(i32);";
    assert_eq!(errors(MacroKind::Description, "", item), [""; 0]);
    let item = "#[graphql(crate = 1)] struct A(i32);";
    assert_eq!(
        errors(MacroKind::Description, "", item),
        ["Unexpected type `int`"]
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

#[test]
fn validators_that_make_no_sense() {
    for (args, expected) in [
        ("minimum = 1, maximum = 1, multiple_of = -2", None),
        ("minimum = -1.5, maximum = 3", None),
        ("min_length = 2, max_length = 2, regex = \"a\"", None),
        ("max_items = 3, list, max_length = 2", None),
        ("list, custom = \"check\"", None),
        ("", Some("There is no validator here")),
        ("list", Some("`list` needs a validator for the items")),
        (
            "list, max_items = 3",
            Some("`list` needs a validator for the items"),
        ),
        ("multiple_of = 0", Some("Nothing is a multiple of 0")),
        ("multiple_of = 0.0", Some("Nothing is a multiple of 0")),
        ("maximum = 1e999", Some("A limit is too large for a number")),
        (
            "minimum = 2, maximum = 1.5",
            Some("`minimum` is greater than `maximum`"),
        ),
        (
            "min_length = 3, max_length = 2",
            Some("`min_length` is greater than `max_length`"),
        ),
        (
            "chars_min_length = 3, chars_max_length = 2",
            Some("`chars_min_length` is greater than `chars_max_length`"),
        ),
        (
            "min_items = 3, max_items = 2",
            Some("`min_items` is greater than `max_items`"),
        ),
    ] {
        let expected: Vec<&str> = expected.into_iter().collect();
        let argument = format!(
            "impl A {{ async fn a(&self, #[graphql(validator({args}))] b: i32) -> i32 {{ b }} }}"
        );
        assert_eq!(errors(MacroKind::Object, "", &argument), expected, "{args}");
        let field = format!("struct A {{ #[graphql(validator({args}))] b: i32 }}");
        assert_eq!(
            errors(MacroKind::InputObject, "", &field),
            expected,
            "{args}"
        );
    }
}

#[test]
fn text_that_cannot_be_borrowed() {
    let forever = "A text argument is borrowed from the request, so it cannot be `'static`.";
    for ty in [
        "&'static str",
        "Cow<'static, str>",
        "Option<&'static str>",
        "std::option::Option<std::borrow::Cow<'static, str>>",
    ] {
        let item = format!("impl A {{ async fn a(&self, b: {ty}) -> i32 {{ 0 }} }}");
        for kind in [MacroKind::Object, MacroKind::ComplexObject] {
            assert_eq!(errors(kind, "", &item), [forever], "{ty}");
        }
    }

    for ty in ["&str", "&'a str", "Cow<'_, str>", "Option<&str>"] {
        let item = format!("impl A {{ async fn a(&self, b: {ty}) -> i32 {{ 0 }} }}");
        assert_eq!(errors(MacroKind::Object, "", &item), [""; 0], "{ty}");

        let item = format!("fn a(b: {ty}) -> impl CustomDirective {{ A }}");
        assert_eq!(
            errors(MacroKind::Directive, "location = \"Field\"", &item),
            ["An argument of a directive cannot be borrowed, use `String`."],
            "{ty}"
        );
        let item = format!("fn a(b: {ty}) {{}}");
        assert_eq!(
            errors(MacroKind::TypeDirective, "location = \"Object\"", &item),
            ["An argument of a directive cannot be borrowed, use `String`."],
            "{ty}"
        );

        let item =
            format!("impl A {{ #[graphql(entity)] async fn a(&self, b: {ty}) -> i32 {{ 0 }} }}");
        assert_eq!(
            errors(MacroKind::Object, "", &item),
            ["An argument of an entity resolver cannot be borrowed, use `String`."],
            "{ty}"
        );
    }
}
