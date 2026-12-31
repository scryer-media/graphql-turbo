// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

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
        (
            "rename_args(snake_case)",
            &["Unknown option: `rename_args`"],
        ),
        (
            "nam = \"B\"",
            &["Unknown option: `nam`. Did you mean `name`?"],
        ),
        ("fake_it", &["Unknown option: `fake_it`"]),
        ("a::b = 1", &["Unknown option: `a::b`"]),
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
                "Unknown option: `kebab`. Available values: `PascalCase`, `SCREAMING_SNAKE_CASE`, \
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
                "Unknown option: `serail`. Did you mean `serial`?",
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

/// It was an error when the schema was built.
#[test]
fn names_that_no_schema_can_have() {
    const LETTERS: &str = "a name has the letters `a` to `z` and `A` to `Z`, `_`, and digits \
                           after the first of these";
    const RESERVED: &str = "names with `__` in front are for introspection";
    use MacroKind::*;
    for (kind, args, item, named, why) in [
        (
            SimpleObject,
            "",
            "#[graphql(name = \"A-b\")] struct A { a: i32 }",
            "`A-b` cannot be the name of a type",
            LETTERS,
        ),
        (
            SimpleObject,
            "",
            "#[graphql(name = \"__A\")] struct A { a: i32 }",
            "`__A` cannot be the name of a type",
            RESERVED,
        ),
        (
            SimpleObject,
            "",
            "struct A { #[graphql(name = \"\")] a: i32 }",
            "`` cannot be the name of a field",
            LETTERS,
        ),
        (
            SimpleObject,
            "",
            "struct A { é: i32 }",
            "`é` cannot be the name of a field",
            LETTERS,
        ),
        (
            SimpleObject,
            "",
            "#[graphql(concrete(name = \"1st\", params(i32)))] struct A<T> { a: T }",
            "`1st` cannot be the name of a type",
            LETTERS,
        ),
        (
            InputObject,
            "",
            "struct A { #[graphql(name = \"1st\")] a: i32 }",
            "`1st` cannot be the name of a field",
            LETTERS,
        ),
        (
            InputObject,
            "",
            "#[graphql(input_name = \"a b\")] struct A { a: i32 }",
            "`a b` cannot be the name of a type",
            LETTERS,
        ),
        (
            OneofObject,
            "",
            "enum A { #[graphql(name = \"__b\")] B(i32) }",
            "`__b` cannot be the name of a field",
            RESERVED,
        ),
        (
            Enum,
            "",
            "enum A { #[graphql(name = \"true\")] B }",
            "`true` cannot be the name of an item",
            "it is a value of its own",
        ),
        (
            Enum,
            "",
            "enum A { #[graphql(name = \"B.C\")] B }",
            "`B.C` cannot be the name of an item",
            LETTERS,
        ),
        (
            Union,
            "",
            "#[graphql(name = \"A!\")] enum A { B(B) }",
            "`A!` cannot be the name of a type",
            LETTERS,
        ),
        (
            Interface,
            "",
            "#[graphql(field(name = \"a-b\", method = \"a\", ty = \"i32\"))] enum A { B(B) }",
            "`a-b` cannot be the name of a field",
            LETTERS,
        ),
        (
            Interface,
            "",
            "#[graphql(field(name = \"a\", ty = \"i32\", arg(name = \"1b\", ty = \"i32\")))] enum A { B(B) }",
            "`1b` cannot be the name of an argument",
            LETTERS,
        ),
        (
            Object,
            "name = \"__Type\"",
            "impl A { fn a(&self) -> i32 { 1 } }",
            "`__Type` cannot be the name of a type",
            RESERVED,
        ),
        (
            Object,
            "",
            "impl A { #[graphql(name = \"__type\")] fn a(&self) -> i32 { 1 } }",
            "`__type` cannot be the name of a field",
            RESERVED,
        ),
        (
            Object,
            "",
            "impl A { #[cfg(a)] #[graphql(name = \"a b\")] fn a(&self) -> i32 { 1 } }",
            "`a b` cannot be the name of a field",
            LETTERS,
        ),
        (
            Object,
            "",
            "impl A { fn a(&self, #[graphql(name = \"b:\")] b: i32) -> i32 { 1 } }",
            "`b:` cannot be the name of an argument",
            LETTERS,
        ),
        (
            Subscription,
            "",
            "impl A { #[graphql(name = \"a/b\")] async fn a(&self) -> impl Stream<Item = i32> { b() } }",
            "`a/b` cannot be the name of a field",
            LETTERS,
        ),
        (
            Scalar,
            "name = \"Da-te\"",
            "impl ScalarType for A {}",
            "`Da-te` cannot be the name of a type",
            LETTERS,
        ),
        (
            NewType,
            "",
            "#[graphql(name = \"2d\")] struct A(i32);",
            "`2d` cannot be the name of a type",
            LETTERS,
        ),
        (
            TypeDirective,
            "location = \"Object\", name = \"a b\"",
            "fn a() {}",
            "`a b` cannot be the name of a directive",
            LETTERS,
        ),
    ] {
        assert_eq!(
            errors(kind, args, item),
            [format!("{named}: {why}")],
            "{item}"
        );
    }
    // The names of introspection are those of the library.
    let item = "#[graphql(internal, name = \"__A\")] struct A { _a1: i32 }";
    assert_eq!(errors(SimpleObject, "", item), [""; 0]);
}

#[test]
fn arguments_of_fields_are_read_with_those_of_the_type() {
    let item = "#[graphql(foo)] #[graphql(name = \"B\")] #[graphql]
        struct A { #[graphql(bar)] a: i32, #[graphql(name = 1)] b: i32 }";
    assert_eq!(
        errors(MacroKind::SimpleObject, "", item),
        [
            "Unknown option: `foo`",
            "Unknown option: `bar`",
            "Unexpected type `int`"
        ]
    );
}

#[test]
fn arguments_of_attribute_macros() {
    let item = "impl A { async fn a(&self) -> i32 { 0 } }";
    assert_eq!(
        errors(MacroKind::Object, "extend", item),
        ["Unknown option: `extend`. Did you mean `extends`?"]
    );
    let item = "impl A { #[graphql(foo)] async fn a(&self) -> i32 { 0 } }";
    assert_eq!(
        errors(MacroKind::Object, "", item),
        ["Unknown option: `foo`"]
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

/// It is asked before the arguments of a field are read. What only has the name of one is
/// no use of it.
#[test]
fn the_guard_of_a_type_uses_no_arguments() {
    let item =
        "impl A { #[graphql(guard = \"Below(most)\")] async fn a(&self, most: i32) -> i32 { 0 } }";
    let entity = "impl A { #[graphql(entity)] async fn a(&self, most: i32) -> A { A } }";
    let expected = "The guard of a whole type cannot use the argument `most`, as it is asked \
        before the arguments are read. Put this guard on the field `a`: `#[graphql(guard = \"...\")]`.";
    let kinds = [
        (MacroKind::Object, item),
        (MacroKind::Object, entity),
        (MacroKind::ComplexObject, item),
        (MacroKind::Subscription, item),
    ];
    for (kind, item) in kinds {
        for guard in [
            "Below(most)",
            "Admin.and(Below(most + 1))",
            "Below { of: most }",
            "A(&most)",
        ] {
            let found = errors(kind, &format!("guard = \"{guard}\""), item);
            assert_eq!(found, [expected], "{kind:?}: {guard}");
        }
        for guard in [
            "most",
            "Below(self.most)",
            "Below(limits::most)",
            "most(1)",
            "Below { most: 1 }",
            "by(|most| most > 1)",
        ] {
            let found = errors(kind, &format!("guard = \"{guard}\""), item);
            assert_eq!(found, [""; 0], "{kind:?}: {guard}");
        }
    }
}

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
    assert_eq!(entity(", skip_object_guard", all), [""; 0]);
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
        ("flatten", "flatten"),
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

/// `Description` has no arguments of its own, so those of the type are for the others.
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

#[test]
fn only_text_is_borrowed() {
    let only_text = "Only text can be borrowed from the request: take a `&str`, or the value \
                     itself. An alias for `str` or `&str` is not recognised.";
    for ty in [
        "&[u8]",
        "&Foo",
        "&'a [String]",
        "&(i32, i32)",
        "&mut str",
        "&&str",
    ] {
        let item = format!("impl A {{ async fn a(&self, b: {ty}) -> i32 {{ 0 }} }}");
        for kind in [
            MacroKind::Object,
            MacroKind::ComplexObject,
            MacroKind::Subscription,
        ] {
            assert_eq!(errors(kind, "", &item), [only_text], "{ty}");
        }
    }
    let item = "impl A { async fn a(&self, b: i32, ctx: &Context<'_>) -> i32 { 0 } }";
    assert_eq!(
        errors(MacroKind::Object, "", item),
        ["The `&Context` must come right after `&self`."]
    );
    let item = "impl A { async fn a(&self, _: &Context<'_>, b: &str) -> i32 { 0 } }";
    assert_eq!(errors(MacroKind::Object, "", item), [""; 0]);
}

/// They are read as one, wherever they are.
#[test]
fn two_attributes_on_one_item() {
    use MacroKind::*;
    let twice = |method: &str| {
        format!(
            "impl A {{ #[graphql(name = \"b\",)] #[graphql()] #[graphql(deprecation = \"x\")] {method} }}"
        )
    };
    let argument = "async fn a(&self, #[graphql(name = \"c\")] #[graphql(default = 1)] b: i32)";
    for (kind, of) in [(Object, "i32"), (ComplexObject, "i32"), (Subscription, "S")] {
        let item = twice(&format!("{argument} -> {of} {{ x }}"));
        let expansion = expand(
            kind,
            Mode::Full,
            TokenStream::new(),
            item.parse().expect("an item is tokens"),
            || parse_quote!(::graphql_turbo),
        )
        .expect("there is nothing wrong with it");
        let expansion = expansion.to_string();
        assert!(!expansion.contains("# [graphql"), "{kind:?}: {expansion}");
    }
    for (attributes, expected) in [
        (
            "#[graphql(name = \"b\")] #[graphql(name = \"c\")]",
            "Duplicate field `name`",
        ),
        (
            "#[graphql(name = \"b\")] #[graphql(nam = \"c\")]",
            "Unknown option: `nam`. Did you mean `name`?",
        ),
    ] {
        let item = format!("impl A {{ {attributes} async fn a(&self) -> i32 {{ 1 }} }}");
        assert_eq!(errors(Object, "", &item), [expected]);
    }
}

/// The last one would take the place of the first otherwise.
#[test]
fn two_of_the_same_name() {
    let error = |what: &str| {
        vec![format!(
            "There is {what} `a` already. Give one of them another name with \
             `#[graphql(name = \"...\")]`"
        )]
    };
    use MacroKind::*;
    for (kind, item, expected) in [
        (
            SimpleObject,
            "struct A { a: i32, #[graphql(name = \"a\")] b: i32 }",
            error("a field"),
        ),
        (
            SimpleObject,
            "#[graphql(rename_fields = \"lowercase\")] struct A { a: i32, A: i32 }",
            error("a field"),
        ),
        (
            InputObject,
            "struct A { a: i32, #[graphql(name = \"a\")] b: i32 }",
            error("a field"),
        ),
        (
            OneofObject,
            "enum A { A(i32), #[graphql(name = \"a\")] B(i32) }",
            error("a field"),
        ),
        (
            Enum,
            "enum A { #[graphql(name = \"a\")] A, #[graphql(name = \"a\")] B }",
            error("an item"),
        ),
        (
            Interface,
            "#[graphql(field(name = \"a\", ty = \"i32\"), field(name = \"a\", ty = \"i32\"))] \
             enum A { B(B) }",
            error("a field"),
        ),
        (
            Object,
            "impl A { async fn a(&self) -> i32 { 1 } \
             #[graphql(name = \"a\")] async fn b(&self) -> i32 { 1 } }",
            error("a field"),
        ),
        (
            ComplexObject,
            "impl A { async fn a(&self) -> i32 { 1 } \
             #[graphql(name = \"a\")] async fn b(&self) -> i32 { 1 } }",
            error("a field"),
        ),
        (
            Subscription,
            "impl A { async fn a(&self) -> S { S } \
             #[graphql(name = \"a\")] async fn b(&self) -> S { S } }",
            error("a field"),
        ),
        (
            Object,
            "impl A { async fn f(&self, a: i32, #[graphql(name = \"a\")] b: i32) -> i32 { 1 } }",
            error("an argument"),
        ),
        // Only one of the two is there.
        (
            Object,
            "impl A { #[cfg(a)] async fn a(&self) -> i32 { 1 } \
             #[cfg(not(a))] async fn a(&self) -> i32 { 1 } }",
            vec![],
        ),
        // What is left out has no name, and neither has what is flattened.
        (
            SimpleObject,
            "struct A { a: i32, #[graphql(skip, name = \"a\")] b: i32, \
             #[graphql(flatten, name = \"a\")] c: C }",
            vec![],
        ),
    ] {
        assert_eq!(errors(kind, "", item), expected, "{item}");
    }
}

#[test]
fn a_field_without_a_type() {
    let expected = "Resolver must have a return type: every field has a value. \
                    A mutation without a result can return `bool`";
    for kind in [
        MacroKind::Object,
        MacroKind::ComplexObject,
        MacroKind::Subscription,
    ] {
        assert_eq!(
            errors(kind, "", "impl A { async fn a(&self) {} }"),
            [expected]
        );
    }
}

/// Letters that changed places are a likely mistake.
#[test]
fn swapped_letters() {
    assert_eq!(
        errors(
            MacroKind::SimpleObject,
            "",
            "struct A { #[graphql(nmae = \"b\")] a: i32 }"
        ),
        ["Unknown option: `nmae`. Did you mean `name`?"]
    );
}

/// The macros for enums whose variants have one type each say the same of a wrong one.
#[test]
fn variants_with_one_type() {
    for (kind, name) in [
        (MacroKind::Interface, "Interface"),
        (MacroKind::Union, "Union"),
        (MacroKind::OneofObject, "OneofObject"),
    ] {
        let of = |item: &str| errors(kind, "", item);
        let wrong = format!("{name} can only be applied to an enum.");
        assert_eq!(of("struct A { a: B }"), [wrong]);
        for (item, message) in [
            (
                "enum A { B(B, C) }",
                "Only single value variants are supported",
            ),
            ("enum A { B }", "Empty variants are not supported"),
            (
                "enum A { B { b: B } }",
                "Variants with named fields are not supported",
            ),
            ("enum A { B((B, C)) }", "Invalid type"),
        ] {
            assert_eq!(of(item), [message], "{name}");
        }
    }
    for kind in [MacroKind::Interface, MacroKind::Union] {
        assert_eq!(
            errors(kind, "", "enum A { B(C), D(C) }"),
            ["This type is already used in another variant"]
        );
    }
}

/// What a macro cannot make sense of is an error of the compiler, and not a panic.
#[test]
fn what_is_not_understood_is_an_error() {
    for (kind, item, expected) in [
        (
            MacroKind::SimpleObject,
            "#[graphql(directive = twice(1))] struct A { b: i32 }",
            "A directive is applied as `[path::]directive_name::apply(arguments)`.",
        ),
        (
            MacroKind::Union,
            "#[graphql(concrete(name = \"B\", params(i32)))] enum A<T> { B(names!(T)), C(D<T>) }",
            "A member of a union with type parameters is a type with a name.",
        ),
    ] {
        assert_eq!(errors(kind, "", item), [expected], "{item}");
    }
}

/// Both kinds of directives refuse the same arguments.
#[test]
fn arguments_of_directives() {
    for (args, why) in [
        (
            "#[graphql(name = \"b\")] a: i32, b: i32",
            "There is an argument `b` already. Give one of them another name with `#[graphql(name = \"...\")]`",
        ),
        (
            "#[graphql(key)] a: i32",
            "Only an argument of an `entity` resolver can be a `key`.",
        ),
    ] {
        for (kind, location) in [
            (MacroKind::Directive, "location = \"Field\""),
            (MacroKind::TypeDirective, "location = \"Object\""),
        ] {
            let item = format!("fn it({args}) {{}}");
            assert_eq!(errors(kind, location, &item), [why], "{item}");
        }
    }
}

/// The name of an input type is the whole one or has a suffix, and not both.
#[test]
fn a_suffix_for_the_name_of_an_input() {
    const WHOLE: &str =
        "`input_name` is the whole name, so `input_name_suffix` cannot be there as well.";
    const TYPE: &str = "With `name_type` the name is that of `TypeName`, which has no suffix.";
    const NAME: &str = "`AIn-` cannot be the name of a type: a name has the letters `a` to `z` \
                        and `A` to `Z`, `_`, and digits after the first of these";
    for (args, expected) in [
        ("input_name_suffix = \"In\"", &[][..]),
        ("input_name = \"B\", input_name_suffix = \"In\"", &[WHOLE]),
        ("name_type, input_name_suffix = \"In\"", &[TYPE]),
        ("input_name_suffix = \"In-\"", &[NAME]),
        ("input_name_suffix = 1", &["Unexpected type `int`"]),
        (
            "concrete(name = \"A\", params(i32), input_name = \"B\", input_name_suffix = \"In\")",
            &[WHOLE],
        ),
    ] {
        for (kind, item) in [
            (MacroKind::InputObject, "struct A { a: i32 }"),
            (MacroKind::OneofObject, "enum A { B(i32) }"),
        ] {
            let item = format!("#[graphql({args})] {item}");
            assert_eq!(errors(kind, "", &item), expected, "{item}");
        }
    }
    let args = "concrete(name = \"B\", params(i32), input_name_suffix = \"In\")";
    assert_eq!(
        errors(
            MacroKind::Object,
            args,
            "impl<T> A<T> { fn a(&self) -> i32 { 1 } }"
        ),
        ["`input_name_suffix` is for the derive macros, not for `#[Object]`."]
    );
}

/// The fields of its type are in the schema instead of a flattened argument.
#[test]
fn a_flattened_argument_has_nothing_to_say_about_itself() {
    let no_use = |name: &str| {
        format!(
            "An argument with `flatten` has no use for `{name}`: the fields of its type are in the \
             schema instead of it."
        )
    };
    let marks = [
        ("desc = \"b\"", "desc"),
        ("default", "default"),
        ("default_with = \"a()\"", "default_with"),
        ("visible = false", "visible"),
        ("inaccessible", "inaccessible"),
        ("deprecation", "deprecation"),
        ("tag = \"b\"", "tag"),
        ("directive = a::apply()", "directive"),
        ("cost = 1", "cost"),
        ("from_context = \"$b { c }\"", "from_context"),
    ];
    for kind in [
        MacroKind::Object,
        MacroKind::ComplexObject,
        MacroKind::Subscription,
    ] {
        let of = |mark: &str, ty: &str| {
            let item = format!(
                "impl A {{ async fn a(&self, #[graphql(flatten, {mark})] b: {ty}) -> i32 {{ 0 }} }}"
            );
            errors(kind, "", &item)
        };
        assert_eq!(of("secret, process_with = \"f\"", "B"), [""; 0]);
        for (mark, name) in marks.into_iter().chain([("name = \"c\"", "name")]) {
            assert_eq!(of(mark, "B"), [no_use(name)], "{kind:?}: {mark}");
        }
        for text in ["&str", "Option<Cow<'_, str>>"] {
            assert_eq!(
                of("", text),
                ["Only an input object has fields that can be flattened."],
                "{kind:?}: {text}"
            );
        }
    }
    let interface = |mark: &str| {
        let item = format!(
            "#[graphql(field(name = \"a\", ty = \"i32\", arg(name = \"b\", ty = \"B\", flatten, {mark})))]
             enum A {{ C(C) }}"
        );
        errors(MacroKind::Interface, "", &item)
    };
    assert_eq!(interface("secret"), [""; 0]);
    for (mark, name) in marks {
        assert_eq!(interface(mark), [no_use(name)], "{mark}");
    }
    let item = "fn a(#[graphql(flatten)] b: B) {}";
    assert_eq!(
        errors(MacroKind::Directive, "location = \"Field\"", item),
        ["An argument of a directive cannot be flattened."]
    );
}

#[test]
fn a_flattened_input_field_has_no_guard() {
    let errors = errors(
        MacroKind::InputObject,
        "",
        "struct A { #[graphql(flatten, guard = \"D\")] b: B }",
    );
    let expected = "A flattened field is not in the schema, so no request gives it: put the guard \
                    on the fields of its input object.";
    assert_eq!(errors, [expected]);
}

/// The directives of federation that few things have.
#[test]
fn arguments_of_federation_directives() {
    let field = |attribute: &str| format!("struct A {{ #[graphql({attribute})] a: i32 }}");
    let object = |attribute: &str| {
        format!("impl A {{ #[graphql({attribute})] async fn a(&self, b: i32) -> i32 {{ 1 }} }}")
    };
    let missing = "`override_label` is a part of `override_from`, which is missing.";
    for (attribute, expected) in [
        (
            "authenticated, cost = -1, policy = \"a\", policy = \"b\"",
            None,
        ),
        ("list_size", Some("Unexpected meta-item format `word`")),
        (
            "list_size(slicing_arguments(\"b\"), assumed_size = 1)",
            None,
        ),
        ("override_from = \"b\", override_label = \"c\"", None),
        ("override_label = \"c\"", Some(missing)),
        ("cost = \"1\"", Some("Unexpected type `string`")),
        ("cost = 1, cost = 2", Some("Duplicate field `cost`")),
        (
            "list_size(size = 1)",
            Some(
                "Unknown option: `size`. Available values: `assumed_size`, \
                 `require_one_slicing_argument`, `sized_fields`, `slicing_arguments`",
            ),
        ),
    ] {
        for (kind, item) in [
            (MacroKind::SimpleObject, field(attribute)),
            (MacroKind::Object, object(attribute)),
        ] {
            let found = errors(kind, "", &item);
            let found: Vec<_> = found.iter().map(String::as_str).collect();
            assert_eq!(found, Vec::from_iter(expected), "{item}");
        }
    }

    let merged = |attributes: &str| {
        let item = format!("#[graphql({attributes})] struct A(B);");
        errors(MacroKind::MergedObject, "", &item)
    };
    let all = "authenticated, requires_scopes = \"a\", requires_scopes = \"b c\", \
               policy = \"a\", cost = 1, cache_tag = \"a\", context = \"a\"";
    assert_eq!(merged(all), [""; 0]);
    assert_eq!(merged("requires_scopes = 1"), ["Unexpected type `int`"]);
    let newtype = |attributes: &str| {
        let item = format!("#[graphql({attributes})] struct A(i32);");
        errors(MacroKind::NewType, "", &item)
    };
    let all = "name, authenticated, requires_scopes = \"a\", requires_scopes = \"b c\", \
               policy = \"a\", cost = 1";
    assert_eq!(newtype(all), [""; 0]);
    assert_eq!(
        newtype("name, requires_scopes = 1"),
        ["Unexpected type `int`"]
    );

    // What no router reads there.
    for (kind, item) in [
        (MacroKind::Union, "#[graphql(cost = 1)] enum A { B(B) }"),
        (
            MacroKind::InputObject,
            "#[graphql(cost = 1)] struct A { a: i32 }",
        ),
        (
            MacroKind::Interface,
            "#[graphql(cost = 1, field(name = \"a\", ty = \"i32\"))] enum A { B(B) }",
        ),
    ] {
        assert_eq!(errors(kind, "", item), ["Unknown option: `cost`"], "{item}");
    }

    // Those that federation had before are not for these either.
    let subscription = |attribute: &str| {
        let method = "async fn a(&self) -> impl Stream<Item = i32> { todo!() }";
        let item = format!("impl A {{ #[graphql({attribute})] {method} }}");
        errors(MacroKind::Subscription, "", &item)
    };
    for attribute in ["cost", "authenticated", "inaccessible", "requires_scopes"] {
        let expected = format!("Unknown option: `{attribute}`");
        let found = subscription(&format!("{attribute} = \"a\""));
        assert_eq!(found.len(), 1);
        assert!(found[0].starts_with(&expected), "{found:?}");
    }
    // Nor is one for a member, whose other attributes are let through.
    for (kind, item) in [
        (
            MacroKind::MergedObject,
            "struct A(#[graphql(cost = 1, b)] B);",
        ),
        (
            MacroKind::MergedSubscription,
            "struct A(#[graphql(cost = 1, b)] B);",
        ),
        (
            MacroKind::NewType,
            "#[graphql(name)] struct A(#[graphql(cost = 1, b)] i32);",
        ),
        (MacroKind::Union, "enum A { B(#[graphql(cost = 1, b)] B) }"),
    ] {
        assert_eq!(errors(kind, "", item), ["Unknown option: `cost`"], "{item}");
    }
    let variant = |attribute: &str| {
        let interface = "#[graphql(field(name = \"a\", ty = \"i32\"))]";
        let item = format!("{interface} enum A {{ #[graphql({attribute})] B(B) }}");
        errors(MacroKind::Interface, "", &item)
    };
    assert_eq!(
        variant("authenticated"),
        ["Unknown option: `authenticated`"]
    );
    assert_eq!(variant("cost = 1"), [""; 0]);

    // What is not in the schema itself.
    let flattened = "A flattened field has no use for `cost`: it is not in the schema.";
    for (kind, item) in [
        (MacroKind::SimpleObject, field("flatten, cost = 1")),
        (MacroKind::InputObject, field("flatten, cost = 1")),
        (
            MacroKind::ComplexObject,
            "impl A { #[graphql(flatten, cost = 1)] async fn a(&self) -> B { B } }".to_owned(),
        ),
    ] {
        assert_eq!(errors(kind, "", &item), [flattened], "{item}");
    }
    for attribute in ["policy", "requires_scopes"] {
        let expected = format!(
            "A newtype without a name of its own has no use for `{attribute}`: it is not in the \
             schema."
        );
        assert_eq!(newtype(&format!("{attribute} = \"a\"")), [expected]);
    }
    let directive = "fn a(#[graphql(from_context = \"$b { c }\")] b: i32) {}";
    let expected = "Only an argument of a field can have a value `from_context`.";
    let options = "location = \"Object\"";
    assert_eq!(
        errors(MacroKind::TypeDirective, options, directive),
        [expected]
    );

    // An entity resolver is not in the schema, and neither are its arguments.
    let entity = "impl A { #[graphql(entity, cost = 1)] async fn a(&self, b: i32) -> B { B } }";
    let expected = "An entity resolver has no use for `cost`: it is not in the schema.";
    assert_eq!(errors(MacroKind::Object, "", entity), [expected]);
    let entity = "impl A { #[graphql(entity)]
        async fn a(&self, #[graphql(from_context = \"$b { c }\")] b: i32) -> B { B } }";
    let expected =
        "An argument of an entity resolver has no use for `from_context`: it is not in the schema.";
    assert_eq!(errors(MacroKind::Object, "", entity), [expected]);
}

/// With `batch`, it takes a list of each key and returns one of the entities.
#[test]
fn an_entity_resolver_for_many() {
    let batch = |attribute: &str, signature: &str| {
        let item =
            format!("impl A {{ #[graphql({attribute})] async fn a{signature} {{ todo!() }} }}");
        errors(MacroKind::Object, "", &item)
    };
    let good =
        "(&self, ids: Vec<i32>, #[graphql(key)] b: std::vec::Vec<ID>) -> Result<Vec<Option<B>>>";
    assert_eq!(batch("entity, batch, guard = C", good), [""; 0]);
    assert_eq!(
        batch("entity, batch", "(&self, id: i32) -> Vec<B>"),
        [
            "An argument of a batch entity resolver must be a `Vec`, which has one value for \
             each representation."
        ]
    );
    assert_eq!(
        batch("entity, batch", "(&self, ids: Vec<i32>) -> Option<B>"),
        ["A batch resolver must return a `Vec` with one value for each representation."]
    );
    // It is not in the schema, so there is nothing to flatten.
    assert_eq!(
        batch(
            "entity, batch",
            "(&self, #[graphql(flatten)] by: Vec<By>) -> Vec<B>"
        ),
        ["An argument of an entity resolver has no use for `flatten`: it is not in the schema."]
    );
    // It is for entities only.
    assert_eq!(
        batch("batch", "(&self, ids: Vec<i32>) -> Vec<B>"),
        ["Unknown option: `batch`"]
    );
}
