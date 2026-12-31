// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! What the macros expand to, without building it: that it is Rust, and how
//! much of it there is.
//!
//! Every crate that uses the macros compiles their output, so its size is held
//! to a limit here. A change that makes an expansion smaller lowers the limit.
//! `cargo nextest run -p graphql-turbo-codegen --no-capture` prints the sizes.

use std::path::Path;

use graphql_turbo_codegen::{MacroKind, Mode, expand};
use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use quote::{ToTokens, quote};
use syn::parse_quote;

/// An object with ten fields, each with a description.
fn simple_object() -> String {
    let types = [
        "String",
        "i32",
        "Option<String>",
        "Vec<String>",
        "bool",
        "f64",
        "Option<i32>",
        "ID",
        "Option<Kind>",
        "Vec<Other>",
    ];
    let mut item = "/// An object.\npub struct Simple {\n".to_owned();
    for (at, ty) in types.iter().enumerate() {
        item += &format!("/// Field {at}.\npub field_{at}: {ty},\n");
    }
    item + "}"
}

/// An object with ten methods: three without arguments, six with, and one that
/// returns another object.
const OBJECT: &str = "
/// An object.
impl Methods {
    /// Plain 0.
    async fn plain_0(&self) -> i32 { 0 }
    /// Plain 1.
    async fn plain_1(&self) -> i32 { 1 }
    /// Plain 2.
    async fn plain_2(&self) -> i32 { 2 }
    async fn arg_3(&self, first: i32, #[graphql(default = 3)] second: i32) -> Result<i32> { Ok(first + second) }
    async fn arg_4(&self, first: i32, #[graphql(default = 3)] second: i32) -> Result<i32> { Ok(first + second) }
    async fn ctx_5(&self, ctx: &Context<'_>, name: Option<String>) -> Result<String> { todo(ctx, name) }
    async fn ctx_6(&self, ctx: &Context<'_>, name: Option<String>) -> Result<String> { todo(ctx, name) }
    async fn list_7(&self, input: Option<Input>) -> Vec<Simple> { todo(input) }
    async fn list_8(&self, input: Option<Input>) -> Vec<Simple> { todo(input) }
    async fn one_9(&self) -> Option<Simple> { None }
}";

const COMPLEX_OBJECT: &str = "
impl Simple {
    async fn plain(&self) -> i32 { 0 }
    #[graphql(guard = \"Admin\")]
    async fn guarded(&self, ctx: &Context<'_>, first: i32) -> Result<Vec<Simple>> { todo(ctx, first) }
}";

fn input_object() -> String {
    let types = [
        "String",
        "i32",
        "Option<String>",
        "Vec<String>",
        "bool",
        "f64",
        "Option<i32>",
        "ID",
    ];
    let mut item = "pub struct Input {\n".to_owned();
    for (at, ty) in types.iter().enumerate() {
        item += &format!("/// Input field {at}.\npub field_{at}: {ty},\n");
    }
    item + "}"
}

fn enumeration() -> String {
    let items: String = (0..8).map(|at| format!("Item{at},\n")).collect();
    format!("pub enum Kind {{\n{items}}}")
}

const INTERFACE: &str = "
#[graphql(field(name = \"id\", ty = \"&i32\"), field(name = \"name\", ty = \"String\"))]
pub enum Node { A(A), B(B), C(C) }";

const UNION: &str = "pub enum Any { A(A), B(B), C(C) }";

const MERGED_OBJECT: &str = "pub struct Merged(A, B, C);";

const SUBSCRIPTION: &str = "
impl Subscription {
    async fn ticks(&self, count: i32) -> impl Stream<Item = i32> { ticks(count) }
}";

fn size(kind: MacroKind, item: &str) -> usize {
    let tokens = expand(
        kind,
        Mode::Full,
        Default::default(),
        item.parse().unwrap(),
        || parse_quote!(::graphql_turbo),
    )
    .unwrap_or_else(|errors| panic!("{kind:?}: {errors}"));
    let file: syn::File =
        syn::parse2(tokens.clone()).unwrap_or_else(|err| panic!("{kind:?}: {err}"));
    assert!(!file.items.is_empty());
    tokens.to_string().len()
}

#[test]
fn expansions_stay_small() {
    let mut over = Vec::new();
    for (kind, item, limit) in [
        (MacroKind::SimpleObject, &*simple_object(), 380),
        (MacroKind::Object, OBJECT, 12_597),
        (MacroKind::ComplexObject, COMPLEX_OBJECT, 3_277),
        (MacroKind::InputObject, &*input_object(), 385),
        (MacroKind::Enum, &*enumeration(), 190),
        (MacroKind::Interface, INTERFACE, 5_511),
        (MacroKind::Union, UNION, 2_009),
        (MacroKind::MergedObject, MERGED_OBJECT, 1_777),
        (MacroKind::Subscription, SUBSCRIPTION, 2_112),
    ] {
        let size = size(kind, item);
        println!("{kind:?}: {size} bytes, limit {limit}");
        if size > limit {
            over.push((kind, size, limit));
        }
    }
    assert!(over.is_empty(), "larger than their limit: {over:?}");
}

/// The guard of an object is there once, however many fields have one of their own, and a
/// field that skips it is a number.
#[test]
fn the_guard_of_an_object_is_no_code_of_its_fields() {
    let item = |arguments: &str, field: &str| {
        let fields: String = (0..10)
            .map(|at| format!("#[graphql({field})] async fn field_{at}(&self) -> i32 {{ {at} }}"))
            .collect();
        format!("{arguments} impl Whole {{ {fields} }}")
    };
    for kind in [
        MacroKind::Object,
        MacroKind::ComplexObject,
        MacroKind::Subscription,
    ] {
        let of = |args: &str, field: &str| {
            let tokens = expand(
                kind,
                Mode::Full,
                args.parse().unwrap(),
                item("", field).parse().unwrap(),
                || parse_quote!(::graphql_turbo),
            );
            let tokens = tokens.unwrap_or_else(|errors| panic!("{kind:?}: {errors}"));
            tokens.to_string()
        };
        let own = of("", "guard = \"Own\"");
        let both = of("guard = \"Shared\"", "guard = \"Own\"");
        let skips = of("guard = \"Shared\"", "guard = \"Own\", skip_object_guard");
        assert_eq!(both.matches("Shared").count(), 1, "{kind:?}: {both}");
        assert_eq!(skips.matches("Shared").count(), 1, "{kind:?}: {skips}");
        // One guard and one entry of the table, for ten fields.
        assert!(
            both.len() - own.len() < 700,
            "{kind:?}: {}",
            both.len() - own.len()
        );
        assert!(
            skips.len() - both.len() < 60,
            "{kind:?}: {}",
            skips.len() - both.len()
        );
    }
}

fn text(kind: MacroKind, item: &str) -> String {
    text_in(Mode::Full, kind, item)
}

fn text_in(mode: Mode, kind: MacroKind, item: &str) -> String {
    expand(
        kind,
        mode,
        Default::default(),
        item.parse().unwrap(),
        || parse_quote!(::graphql_turbo),
    )
    .unwrap_or_else(|errors| panic!("{kind:?}: {errors}"))
    .to_string()
}

/// An incremental build compiles an item again only if its expansion is another
/// one, so it depends on the item and nothing else: not on what was expanded
/// before it, on how often, or on the order of a hash map.
#[test]
fn an_expansion_depends_on_its_item_only() {
    let items = [
        (MacroKind::SimpleObject, simple_object()),
        (MacroKind::Object, OBJECT.to_owned()),
        (MacroKind::ComplexObject, COMPLEX_OBJECT.to_owned()),
        (MacroKind::InputObject, input_object()),
        (MacroKind::Enum, enumeration()),
        (MacroKind::Interface, INTERFACE.to_owned()),
        (MacroKind::Union, UNION.to_owned()),
        (MacroKind::MergedObject, MERGED_OBJECT.to_owned()),
        (MacroKind::Subscription, SUBSCRIPTION.to_owned()),
    ];
    let first: Vec<_> = items.iter().map(|(kind, item)| text(*kind, item)).collect();
    // The crate changes: other items come first, and there are more of them.
    text(MacroKind::Object, &OBJECT.replace("plain_0", "renamed"));
    text(
        MacroKind::SimpleObject,
        "pub struct Another { pub a: Simple }",
    );
    text(MacroKind::Enum, "pub enum Another { A, B }");
    for ((kind, item), first) in items.iter().zip(&first).rev() {
        assert_eq!(&text(*kind, item), first, "{kind:?}");
        // A new process starts with another state of the hash maps; a new thread
        // has the same effect.
        let (kind, item) = (*kind, item.clone());
        let elsewhere = std::thread::spawn(move || text(kind, &item))
            .join()
            .unwrap();
        assert_eq!(&elsewhere, first, "{kind:?}");
    }
}

/// The macros of the crate that measures compile times, and what they expand to:
/// the kind, the item and the expansion.
fn expand_crate(files: &[(String, String)], mode: Mode) -> Vec<(MacroKind, String, String)> {
    let kind_of = |path: &syn::Path| {
        Some(match &*path.segments.last()?.ident.to_string() {
            "ComplexObject" => MacroKind::ComplexObject,
            "Enum" => MacroKind::Enum,
            "InputObject" => MacroKind::InputObject,
            "Interface" => MacroKind::Interface,
            "MergedObject" => MacroKind::MergedObject,
            "MergedSubscription" => MacroKind::MergedSubscription,
            "Object" => MacroKind::Object,
            "SimpleObject" => MacroKind::SimpleObject,
            "Subscription" => MacroKind::Subscription,
            "Union" => MacroKind::Union,
            _ => return None,
        })
    };
    let mut expansions = Vec::new();
    for (name, source) in files {
        let file = syn::parse_file(source).unwrap_or_else(|err| panic!("{name}: {err}"));
        for mut item in file.items {
            let attributes = match &mut item {
                syn::Item::Enum(item) => &mut item.attrs,
                syn::Item::Impl(item) => &mut item.attrs,
                syn::Item::Struct(item) => &mut item.attrs,
                _ => continue,
            };
            let mut kinds = Vec::new();
            attributes.retain(|attribute| {
                if attribute.path().is_ident("derive") {
                    let derives = attribute
                        .parse_args_with(
                            syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
                        )
                        .unwrap();
                    kinds.extend(derives.iter().filter_map(kind_of));
                    return true;
                }
                let kind = kind_of(attribute.path());
                kinds.extend(kind);
                kind.is_none()
            });
            let item = item.to_token_stream().to_string();
            for kind in kinds {
                let expansion = text_in(mode, kind, &item);
                expansions.push((kind, item.clone(), expansion));
            }
        }
    }
    expansions
}

/// The functions in an expansion, and what else there is of it.
fn functions(expansion: &str) -> Vec<String> {
    fn of(items: &[syn::Item], functions: &mut Vec<String>) {
        for item in items {
            match item {
                syn::Item::Impl(item) => {
                    functions.extend(
                        item.items
                            .iter()
                            .map(|item| item.to_token_stream().to_string()),
                    );
                }
                syn::Item::Const(item) => match &*item.expr {
                    syn::Expr::Block(block) => {
                        for stmt in &block.block.stmts {
                            if let syn::Stmt::Item(item) = stmt {
                                of(std::slice::from_ref(item), functions);
                            }
                        }
                    }
                    _ => functions.push(item.to_token_stream().to_string()),
                },
                item => functions.push(item.to_token_stream().to_string()),
            }
        }
    }
    let mut functions = Vec::new();
    of(
        &syn::parse_str::<syn::File>(expansion).unwrap().items,
        &mut functions,
    );
    functions
}

/// In a whole crate: it expands to the same twice, a change to one item changes
/// the expansion of that item alone, and there only what the change is about.
#[test]
fn a_change_stays_where_it_is() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../benches/compile-schema/src");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let source = std::fs::read_to_string(entry.path()).unwrap();
            (entry.file_name().into_string().unwrap(), source)
        })
        .collect();
    files.sort();

    for mode in [Mode::Full, Mode::SchemaOnly] {
        let before = expand_crate(&files, mode);
        assert!(before.len() > 100);
        assert!(before == expand_crate(&files, mode), "{mode:?}");

        for (file, from, to, item, parts) in [
            // The body of a resolver, which the schema alone does not have.
            (
                "roots.rs",
                "ctx.data::<Store>()?.count(",
                "ctx.data::<Store>()?.clone().count(",
                "impl Query0",
                usize::from(mode == Mode::Full),
            ),
            // What a field is described as.
            (
                "part0.rs",
                "    /// The ",
                "    /// Another ",
                "struct AmberAmberAmber",
                1,
            ),
        ] {
            let mut files = files.clone();
            let source = files.iter_mut().find(|(name, _)| name == file).unwrap();
            let changed = source.1.replacen(from, to, 1);
            assert_ne!(changed, source.1);
            source.1 = changed;

            let after = expand_crate(&files, mode);
            assert_eq!(after.len(), before.len());
            let differ: Vec<_> = before
                .iter()
                .zip(&after)
                .filter(|(before, after)| before.2 != after.2)
                .collect();
            assert_eq!(differ.len(), parts, "{mode:?} {file}");
            for (before, after) in differ {
                assert!(before.1.contains(item), "{}", before.1);
                let (before, after) = (functions(&before.2), functions(&after.2));
                assert_eq!(before.len(), after.len());
                let differ = before.iter().zip(&after).filter(|(a, b)| a != b).count();
                assert_eq!(differ, parts, "{mode:?} {file}");
            }
        }

        // An `async` block or function is a state machine that the compiler
        // builds, so the only ones are those of the item that wait, or
        // return a type that only they know.
        let mut most = 0;
        for (kind, item, expansion) in &before {
            let count = |text: &str| {
                text.split_whitespace()
                    .filter(|word| *word == "async")
                    .count()
            };
            let waits = syn::parse_str::<syn::ItemImpl>(item).map_or(0, |item| {
                item.items
                    .iter()
                    .map(|item| item.to_token_stream().to_string())
                    .filter(|item| item.contains(". await") || item.contains("-> impl"))
                    .map(|item| count(&item))
                    .sum()
            });
            assert!(count(expansion) <= waits, "{mode:?} {kind:?}: {item}");
            most = most.max(count(item) - waits);
        }
        assert!(most > 0);
    }
}

#[test]
fn errors_name_what_is_wrong() {
    let errors = expand(
        MacroKind::SimpleObject,
        Mode::Full,
        Default::default(),
        "struct Unit;".parse().unwrap(),
        || parse_quote!(::graphql_turbo),
    )
    .unwrap_err();
    assert!(errors.to_string().contains("compile_error"));
}

/// A crate that has the library under another name says so, or is the library.
#[test]
fn description_uses_the_crate_it_is_told() {
    for (attribute, path) in [
        ("", ":: graphql_turbo :: Description"),
        (
            "#[graphql(crate = \"other::name\")]",
            "other :: name :: Description",
        ),
        ("#[graphql(internal)]", "crate :: Description"),
    ] {
        let expanded = text(
            MacroKind::Description,
            &format!("/// Text.\n{attribute} struct A;"),
        );
        assert!(
            expanded.contains(&format!("impl {path} for A")),
            "{attribute}: {expanded}"
        );
    }
}

/// Without execution nothing is left of a resolver but its signature and what
/// describes it.
#[test]
fn a_schema_alone_has_no_resolvers() {
    const ITEM: &str = "
    impl Methods {
        /// Described.
        #[graphql(guard = \"Guarded\", complexity = \"costs(child_complexity)\", deprecation = \"old\")]
        async fn field(
            &self,
            #[graphql(default_with = \"kept()\", validator(custom = \"Validated\"))] first: i32,
        ) -> Result<i32> { body(first) }
        #[graphql(skip)]
        fn helper(&self) -> i32 { helped() }
    }";
    let dropped = ["Guarded", "costs", "Validated", "body"];
    let kept = ["kept", "Described", "old", "helped"];
    for kind in [MacroKind::Object, MacroKind::ComplexObject] {
        let full = text(kind, ITEM);
        let schema = text_in(Mode::SchemaOnly, kind, ITEM);
        for name in dropped {
            assert!(full.contains(name), "{kind:?} {name}");
            assert!(!schema.contains(name), "{kind:?} {name}: {schema}");
        }
        for name in kept {
            assert!(schema.contains(name), "{kind:?} {name}: {schema}");
        }
    }

    // Nor what else names something that only the resolvers need.
    let remote = "#[graphql(remote = \"app::Kind\")] pub enum Kind { A, B }";
    let filter = "#[graphql(validator = \"app::Whole\")] pub struct Filter {
        #[graphql(process_with = \"app::trim\", validator(custom = \"app::Checked\"))]
        pub text: String,
    }";
    let film = "pub struct Film {
        #[graphql(owned, derived(name = \"name\", into = \"Name\", with = \"app::name\"))]
        pub title: String,
    }";
    for (kind, item) in [
        (MacroKind::Enum, remote),
        (MacroKind::InputObject, filter),
        (MacroKind::SimpleObject, film),
    ] {
        assert!(text(kind, item).contains("app ::"), "{kind:?}");
        let schema = text_in(Mode::SchemaOnly, kind, item);
        assert!(!schema.contains("app ::"), "{kind:?}: {schema}");
    }

    // A type only says what is in the schema.
    let input = "pub struct Filter { pub text: String }";
    let checked = "#[graphql(concrete(name = \"Filter\", params(i32)))] pub struct Filter<T: InputType> { pub text: T }";
    let one = "pub enum By { Id(i32) }";
    let whole = "pub enum Any { A(A), B(B) }";
    let node = "#[graphql(field(name = \"id\", ty = \"i32\"))] pub enum Node { A(A) }";
    let getters = "#[graphql(getters)] pub struct Film { pub title: String }";
    for (kind, item, dropped) in [
        (MacroKind::InputObject, input, "__read_object !"),
        (MacroKind::InputObject, checked, "__read_fields !"),
        (MacroKind::OneofObject, one, "fn parse"),
        (MacroKind::Union, whole, "From <"),
        (MacroKind::Union, whole, "fn view"),
        (MacroKind::Interface, node, "From <"),
        (MacroKind::Interface, node, "fn r#id"),
        (MacroKind::SimpleObject, getters, "fn title"),
        (MacroKind::Enum, "pub enum Kind { A }", "[value] Kind"),
        (
            MacroKind::NewType,
            "pub struct Name(String);",
            "Into < String > for Name",
        ),
    ] {
        assert!(text(kind, item).contains(dropped), "{kind:?} {dropped}");
        let schema = text_in(Mode::SchemaOnly, kind, item);
        assert!(!schema.contains(dropped), "{kind:?} {dropped}: {schema}");
    }

    // Neither do the types of the library itself, but its scalars write default values.
    let internal = "#[graphql(internal)] pub struct Known { pub a: i32 }";
    let schema = text_in(Mode::SchemaOnly, MacroKind::SimpleObject, internal);
    assert!(!schema.contains("__held_object !"), "{schema}");
    let scalar =
        "impl ScalarType for Text { fn to_value(&self) -> Value { self.0.clone().into() } }";
    let texts = |args: &str| {
        [Mode::Full, Mode::SchemaOnly].map(|mode| {
            let args = args.parse().unwrap();
            let item = scalar.parse().unwrap();
            let path = || syn::parse_quote!(::graphql_turbo);
            expand(MacroKind::Scalar, mode, args, item, path)
                .unwrap()
                .to_string()
        })
    };
    let [full, schema] = texts("internal");
    assert_eq!(schema, full);
    let [full, schema] = texts("");
    assert_ne!(schema, full);
}

/// A resolver whose type only its body knows still has one.
#[test]
fn a_schema_alone_has_streams() {
    for (returns, instead) in [
        (
            "impl Stream<Item = i32>",
            "ready (:: graphql_turbo :: __private :: pending ())",
        ),
        (
            "Result<impl Stream<Item = i32> + use<>>",
            "Result :: Ok (:: graphql_turbo",
        ),
        ("BoxStream<'static, i32>", "__private :: schema_only ()"),
        ("impl Ticks<Item = i32>", "ticks ()"),
    ] {
        let item =
            format!("impl Subscription {{ async fn ticks(&self) -> {returns} {{ ticks() }} }}");
        let schema = text_in(Mode::SchemaOnly, MacroKind::Subscription, &item);
        assert!(schema.contains(instead), "{returns}: {schema}");
    }
}

/// All that an entity resolver adds is there only if the method is, in a schema too.
#[test]
fn an_entity_is_compiled_with_its_method() {
    let item = |cfg: &str| {
        format!(
            "impl Query {{
                {cfg} #[graphql(entity)]
                async fn find(
                    &self,
                    #[graphql(validator(regex = \"a\"))] id: String,
                ) -> Item {{ Item }}
            }}"
        )
    };
    let gated = item("#[cfg(on)]");
    for mode in [Mode::Full, Mode::SchemaOnly] {
        let expanded = text_in(mode, MacroKind::Object, &gated);
        for registered in [
            "{ registry . check_entity_pattern (",
            "{ let params = [",
            "{ < Item as :: graphql_turbo :: OutputType > :: create_type_info (",
        ] {
            let gated = format!("# [cfg (on)] {registered}");
            assert_eq!(expanded.matches(registered).count(), 1, "{expanded}");
            assert!(expanded.contains(&gated), "{registered}: {expanded}");
        }
        // Without the attribute there is nothing around them.
        let plain = text_in(mode, MacroKind::Object, &item(""));
        assert!(!plain.contains("{ let params = ["), "{plain}");
    }
}

/// A derived field waits for its method if that is `async`, and is no future otherwise.
#[test]
fn a_derived_field_is_async_as_its_method_is() {
    let item = |method: &str| {
        format!(
            "impl Item {{
                #[graphql(derived(name = \"wide\", into = \"i64\"))]
                {method} id(&self) -> i32 {{ 1 }}
            }}"
        )
    };
    for kind in [MacroKind::Object, MacroKind::ComplexObject] {
        let sync = text(kind, &item("fn"));
        assert!(!sync.contains("await"), "{kind:?}: {sync}");
        let waits = text(kind, &item("async fn"));
        assert!(waits.contains(". await"), "{kind:?}: {waits}");
    }
}

/// The type of a variant that a `macro_rules!` macro is given as a `ty` comes in a group
/// that no text shows, and can be in more than one.
#[test]
fn the_type_of_a_variant_can_come_from_a_macro() {
    fn grouped(tokens: TokenStream) -> TokenStream {
        TokenTree::Group(Group::new(Delimiter::None, tokens)).into()
    }

    for (kind, attributes) in [
        (
            MacroKind::Interface,
            quote!(#[graphql(field(name = "id", ty = "&i32"))]),
        ),
        (MacroKind::Union, quote!()),
        (MacroKind::OneofObject, quote!()),
    ] {
        let expanded = |ty: TokenStream| {
            let item = quote!(#attributes enum Any { One(#ty) });
            expand(kind, Mode::Full, Default::default(), item, || {
                parse_quote!(::graphql_turbo)
            })
            .unwrap_or_else(|errors| panic!("{kind:?}: {errors}"))
            .to_string()
        };
        let plain = expanded(quote!(a::Thing));
        assert_eq!(expanded(grouped(quote!(a::Thing))), plain, "{kind:?}");
        assert_eq!(
            expanded(grouped(grouped(quote!(a::Thing)))),
            plain,
            "{kind:?}"
        );
    }
}

/// What is not the same for all subscribers is a value in the table of its type, and nothing
/// else. Without the feature nothing is written for it.
#[test]
fn a_field_that_is_not_shared_has_a_mark() {
    let has = cfg!(feature = "shared-subscriptions");
    let marks = |kind, mode, item: &str| {
        let text = text_in(mode, kind, item);
        let marks = ["unshared : true", "guarded : true"].map(|mark| text.matches(mark).count());
        assert!(!text.contains(": false"), "{text}");
        marks.iter().sum::<usize>()
    };
    let object = |attributes: &str| {
        format!(
            "impl Thing {{ {attributes} async fn a(&self) -> i32 {{ 1 }} \
             async fn b(&self) -> i32 {{ 1 }} }}"
        )
    };
    let plain = object("");
    for kind in [MacroKind::Object, MacroKind::ComplexObject] {
        assert_eq!(marks(kind, Mode::Full, &plain), 0);
        for attributes in ["#[graphql(shared = false)]", "#[graphql(guard = no)]"] {
            let item = object(attributes);
            let expected = usize::from(has);
            assert_eq!(marks(kind, Mode::Full, &item), expected, "{attributes}");
            assert_eq!(marks(kind, Mode::SchemaOnly, &item), 0, "{attributes}");
        }
        let marked = text(kind, &object("#[graphql(shared = false)]"));
        let gained = marked.len() - text(kind, &plain).len();
        println!("{kind:?}, `shared = false`: {gained} bytes");
        assert!(gained < 350, "{kind:?}: {gained}");
    }
    for (item, expected) in [
        ("struct Thing { a: i32, b: i32 }", 0),
        (
            "struct Thing { #[graphql(shared = false)] a: i32, b: i32 }",
            1,
        ),
        (
            "#[graphql(shared = false)] struct Thing { a: i32, b: i32 }",
            2,
        ),
        ("#[graphql(guard = no)] struct Thing { a: i32, b: i32 }", 2),
    ] {
        let found = marks(MacroKind::SimpleObject, Mode::Full, item);
        assert_eq!(found, expected * usize::from(has), "{item}");
    }
}

/// A field with `shared` names another function, and has the mark.
#[test]
fn a_shared_subscription_takes_another_constructor() {
    let item = |arguments: &str, returned: &str| {
        format!("impl Thing {{ #[graphql({arguments})] async fn a(&self) -> {returned} {{ b }} }}")
    };
    let expand = |item: &str| {
        expand(
            MacroKind::Subscription,
            Mode::Full,
            Default::default(),
            item.parse().unwrap(),
            || parse_quote!(::graphql_turbo),
        )
        .map(|tokens| tokens.to_string())
    };
    for (arguments, returned, constructor) in [
        ("shared", "SharedStream<i32>", "subscribe_shared"),
        (
            "shared",
            "Result<SharedStream<i32>>",
            "try_subscribe_shared",
        ),
        (
            "shared, guard = no",
            "SharedStream<i32>",
            "subscribe_guarded_shared",
        ),
    ] {
        let shared = expand(&item(arguments, returned));
        if !cfg!(feature = "shared-subscriptions") {
            let errors = shared.unwrap_err().to_string();
            assert!(errors.contains("`shared-subscriptions`"), "{errors}");
            continue;
        }
        let shared = shared.unwrap();
        assert!(shared.contains(&format!(":: {constructor} (")), "{shared}");
        assert!(shared.contains("shared : true"), "{shared}");
        let own = arguments.replace("shared", "visible = false");
        let own = expand(&item(&own, returned)).unwrap();
        assert!(!own.contains("shared"), "{own}");
        let guard = arguments
            .trim_start_matches("shared")
            .trim_start_matches(", ");
        let plain = expand(&item(guard, returned)).unwrap();
        let gained = shared.len() - plain.len();
        println!("{arguments}, {returned}: {gained} bytes");
        assert!(gained < 400, "{arguments}: {gained}");
    }
    for (kind, item) in [
        (
            MacroKind::Object,
            "impl Thing { #[graphql(shared)] async fn a(&self) -> i32 { 1 } }",
        ),
        (
            MacroKind::SimpleObject,
            "struct Thing { #[graphql(shared = true)] a: i32 }",
        ),
    ] {
        let expanded = graphql_turbo_codegen::expand(
            kind,
            Mode::Full,
            Default::default(),
            item.parse().unwrap(),
            || parse_quote!(::graphql_turbo),
        );
        let errors = expanded.unwrap_err().to_string();
        assert!(errors.contains("only have `shared = false`"), "{errors}");
    }
}

/// A suffix is part of a name in the expansion, and nothing more.
#[test]
fn a_suffix_makes_no_code() {
    let of =
        |kind, attribute: &str, item: &str| text(kind, &format!("#[graphql({attribute})] {item}"));
    for (kind, item) in [
        (MacroKind::InputObject, "struct A { a: i32 }"),
        (MacroKind::OneofObject, "enum A { B(i32) }"),
    ] {
        assert_eq!(
            of(kind, "input_name_suffix = \"In\"", item),
            of(kind, "input_name = \"AIn\"", item),
            "{kind:?}"
        );
    }
}

/// What the arguments are is read from the description of the type, so the resolver has a
/// call and an entry in its table for all of them.
#[test]
fn a_flattened_argument_is_one_call() {
    for kind in [
        MacroKind::Object,
        MacroKind::ComplexObject,
        MacroKind::Subscription,
    ] {
        let of = |mark: &str| {
            let item =
                format!("impl A {{ async fn a(&self, {mark} b: B, c: i32) -> i32 {{ 0 }} }}");
            text(kind, &item)
        };
        // This one is read alone too.
        let (alone, flat) = (of("#[graphql(secret)]"), of("#[graphql(flatten)]"));
        assert_eq!(flat.matches("flat_arg").count(), 1, "{kind:?}: {flat}");
        assert!(!alone.contains("flat_arg"), "{kind:?}: {alone}");
        assert!(!flat.contains("flatten_args"), "{kind:?}: {flat}");
        assert_eq!(
            flat.matches("async").count(),
            alone.matches("async").count(),
            "{kind:?}"
        );
        assert!(
            flat.len() <= alone.len(),
            "{kind:?}: {} {}",
            flat.len(),
            alone.len()
        );
    }
}

#[test]
fn a_guard_of_an_input_field_is_one_function() {
    for (kind, of) in [
        (MacroKind::InputObject, "struct A { [mark] b: i32, c: i32 }"),
        (MacroKind::OneofObject, "enum A { [mark] B(i32), C(i32) }"),
    ] {
        let of = |mark: &str| text(kind, &of.replace("[mark]", mark));
        let (plain, guarded) = (of(""), of("#[graphql(guard = \"D\")]"));
        assert!(
            !plain.contains("guard") && !plain.contains("Guard"),
            "{kind:?}: {plain}"
        );
        assert_eq!(
            guarded.matches("Call :: guard").count(),
            1,
            "{kind:?}: {guarded}"
        );
        assert_eq!(
            guarded.matches("async").count(),
            plain.matches("async").count(),
            "{kind:?}"
        );
    }
    // Nothing asks it in a build that has no resolvers.
    let item = "struct A { #[graphql(guard = \"D\")] b: i32 }";
    let text = text_in(Mode::SchemaOnly, MacroKind::InputObject, item);
    assert!(!text.contains("guard"), "{text}");
}

/// What has none of the newer directives of federation has nothing of them: neither a part
/// of a table nor a call.
#[test]
fn only_what_has_a_federation_directive_mentions_them() {
    let object = "struct A { a: i32, #[graphql(shareable)] b: i32 }";
    let one = "struct A { a: i32, #[graphql(cost = 1)] b: i32 }";
    let generic = "struct A<T: OutputType> { a: T, #[graphql(shareable)] b: i32 }";
    for item in [object, generic, &simple_object()] {
        let expansion = text(MacroKind::SimpleObject, item);
        assert!(!expansion.contains("ederation"), "{expansion}");
    }
    let methods = text(MacroKind::Object, OBJECT);
    assert!(!methods.contains("ederation"), "{methods}");
    let input = text(MacroKind::InputObject, &input_object());
    assert!(!input.contains("ederation"), "{input}");
    let scalar = "impl ScalarType for A {}";
    assert!(!text(MacroKind::Scalar, scalar).contains("ederation"));
    for (kind, item) in [
        (
            MacroKind::MergedObject,
            "#[graphql(tag = \"a\")] struct A(B, C);",
        ),
        (
            MacroKind::NewType,
            "#[graphql(name, tag = \"a\")] struct A(i32);",
        ),
        (
            MacroKind::Interface,
            "#[graphql(field(name = \"a\", ty = \"i32\", arg(name = \"b\", ty = \"i32\")))] enum A { B(B) }",
        ),
    ] {
        let expansion = text(kind, item);
        assert!(!expansion.contains("ederation"), "{expansion}");
    }
    // The one field that has it.
    let expansion = text(MacroKind::SimpleObject, one);
    assert_eq!(expansion.matches("FederationDirective").count(), 1);
}

/// What takes many representations at once is there only if a resolver does.
#[test]
fn only_a_batch_entity_resolver_takes_many() {
    let one = "impl Query {
        #[graphql(entity)]
        async fn find(&self, id: ID) -> Item { Item }
    }";
    let many = "impl Query {
        #[graphql(entity, batch)]
        async fn find(&self, id: Vec<ID>) -> Vec<Item> { Vec::new() }
    }";
    let expansion = text(MacroKind::Object, one);
    assert!(expansion.contains("fn find_entity"));
    assert!(!expansion.contains("batch"), "{expansion}");
    let expansion = text(MacroKind::Object, many);
    assert!(expansion.contains("fn entity_batch"));
    assert!(expansion.contains("fn batch_entities"));
    assert!(!expansion.contains("fn find_entity"), "{expansion}");
}
