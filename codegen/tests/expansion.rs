//! What the macros expand to, without building it: that it is Rust, and how
//! much of it there is.
//!
//! Every crate that uses the macros compiles their output, so its size is held
//! to a limit here. A change that makes an expansion smaller lowers the limit.
//! `cargo nextest run -p graphql-turbo-codegen --no-capture` prints the sizes.

use graphql_turbo_codegen::{MacroKind, Mode, expand};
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
        (MacroKind::SimpleObject, &*simple_object(), 5_433),
        (MacroKind::Object, OBJECT, 13_520),
        (MacroKind::ComplexObject, COMPLEX_OBJECT, 3_312),
        (MacroKind::InputObject, &*input_object(), 6_169),
        (MacroKind::Enum, &*enumeration(), 5_122),
        (MacroKind::Interface, INTERFACE, 5_454),
        (MacroKind::Union, UNION, 2_354),
        (MacroKind::MergedObject, MERGED_OBJECT, 2_466),
        (MacroKind::Subscription, SUBSCRIPTION, 2_526),
    ] {
        let size = size(kind, item);
        println!("{kind:?}: {size} bytes, limit {limit}");
        if size > limit {
            over.push((kind, size, limit));
        }
    }
    assert!(over.is_empty(), "larger than their limit: {over:?}");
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
    let one = "pub enum By { Id(i32) }";
    let whole = "pub enum Any { A(A), B(B) }";
    let node = "#[graphql(field(name = \"id\", ty = \"i32\"))] pub enum Node { A(A) }";
    let getters = "#[graphql(getters)] pub struct Film { pub title: String }";
    for (kind, item, dropped) in [
        (MacroKind::InputObject, input, "fn parse"),
        (MacroKind::InputObject, input, "fn create_type_info"),
        (MacroKind::OneofObject, one, "fn parse"),
        (MacroKind::Union, whole, "From <"),
        (MacroKind::Union, whole, "fn view"),
        (MacroKind::Interface, node, "From <"),
        (MacroKind::Interface, node, "fn r#id"),
        (MacroKind::SimpleObject, getters, "fn title"),
        (MacroKind::Enum, "pub enum Kind { A }", "fn parse"),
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

    // The types of the library itself are not part of this.
    let internal = "#[graphql(internal)] pub struct Known { pub a: i32 }";
    assert_eq!(
        text_in(Mode::SchemaOnly, MacroKind::SimpleObject, internal),
        text(MacroKind::SimpleObject, internal)
    );
}

/// A resolver whose type only its body knows still has one.
#[test]
fn a_schema_alone_has_streams() {
    for (returns, instead) in [
        (
            "impl Stream<Item = i32>",
            "ready (:: graphql_turbo :: futures_util :: stream :: pending ())",
        ),
        (
            "Result<impl Stream<Item = i32> + use<>>",
            "Result :: Ok (:: graphql_turbo",
        ),
        (
            "BoxStream<'static, i32>",
            "resolver_utils :: schema_only ()",
        ),
        ("impl Ticks<Item = i32>", "ticks ()"),
    ] {
        let item =
            format!("impl Subscription {{ async fn ticks(&self) -> {returns} {{ ticks() }} }}");
        let schema = text_in(Mode::SchemaOnly, MacroKind::Subscription, &item);
        assert!(schema.contains(instead), "{returns}: {schema}");
    }
}
