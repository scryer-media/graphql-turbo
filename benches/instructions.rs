//! How many instructions a request takes, which is the same every time, also on a
//! machine that has other work.
//!
//! ```sh
//! cargo bench --bench instructions
//! ```
//!
//! With the name of a case, that one runs over and over, for a profiler.

#[path = "../tests/support/instructions.rs"]
mod instructions;
#[allow(dead_code)]
#[path = "static_schema.rs"]
mod star_wars;

use std::{future::ready, hint::black_box, time::Instant};

use futures_util::FutureExt;
use graphql_turbo::*;

/// A row that is there already, with fields of the usual types.
#[derive(SimpleObject, Clone)]
struct Held {
    a: i32,
    b: String,
    c: bool,
    d: f64,
    e: Option<i32>,
    f: String,
    g: i64,
    h: Option<String>,
    i: u32,
    j: String,
}

/// The same with a resolver for each field.
struct Called(Held);

/// The same with resolvers that wait.
struct Later(Held);

macro_rules! resolvers {
    ($object:ident { $($wait:tt)* }) => {
        #[Object]
        impl $object {
            async fn a(&self) -> i32 { $($wait)* self.0.a }
            async fn b(&self) -> &str { $($wait)* &self.0.b }
            async fn c(&self) -> bool { $($wait)* self.0.c }
            async fn d(&self) -> f64 { $($wait)* self.0.d }
            async fn e(&self) -> Option<i32> { $($wait)* self.0.e }
            async fn f(&self) -> &String { $($wait)* &self.0.f }
            async fn g(&self) -> i64 { $($wait)* self.0.g }
            async fn h(&self) -> &Option<String> { $($wait)* &self.0.h }
            async fn i(&self) -> u32 { $($wait)* self.0.i }
            async fn j(&self) -> &str { $($wait)* &self.0.j }
        }
    };
}
resolvers!(Called {});
resolvers!(Later { ready(()).await; });

#[derive(Enum, Clone, Copy, PartialEq, Eq)]
enum Kind {
    New,
    Open,
    Waiting,
    Done,
}

/// A row that a client sends.
#[derive(InputObject)]
struct Sent {
    a: i32,
    #[graphql(validator(max_length = 100))]
    b: String,
    c: bool,
    d: f64,
    e: Option<i32>,
    #[graphql(default)]
    f: String,
    g: Vec<i64>,
    h: Option<String>,
    kind: Kind,
    other: Option<Kind>,
}

/// Rows with one field.
#[derive(SimpleObject, Clone)]
struct Row {
    text: String,
    texts: Vec<String>,
    numbers: Vec<i32>,
}

/// A resolver that returns an object.
struct Nesting(Held);

#[Object]
impl Nesting {
    async fn child(&self) -> &Held {
        &self.0
    }
}

/// Resolvers that return an object whose type registers itself in code, for a
/// reason each.
#[derive(SimpleObject)]
#[graphql(complex)]
struct Shapes {
    id: i32,
    #[graphql(skip)]
    held: Held,
}

#[derive(SimpleObject)]
#[graphql(concrete(name = "HeldGeneric", params(Held)))]
struct Generic<T: OutputType> {
    value: T,
}

#[derive(MergedObject)]
struct Merged(Held, Text);

#[derive(SimpleObject)]
struct Text {
    text: String,
}

#[derive(Union)]
enum Inner {
    Held(Held),
    Text(Text),
}

#[derive(Union)]
enum Flattened {
    #[graphql(flatten)]
    Inner(Inner),
    Row(Row),
}

// The complexity is why the fields are not in a table.
#[ComplexObject]
impl Shapes {
    #[graphql(complexity = 1)]
    async fn plain(&self) -> Held {
        self.held.clone()
    }

    async fn generic(&self) -> Generic<Held> {
        Generic {
            value: self.held.clone(),
        }
    }

    async fn merged(&self) -> Merged {
        let text = self.held.b.clone();
        Merged(self.held.clone(), Text { text })
    }

    async fn flattened(&self) -> Flattened {
        let text = &self.held.b;
        match self.id % 3 {
            0 => Flattened::Inner(Inner::Held(self.held.clone())),
            1 => Flattened::Inner(Inner::Text(Text { text: text.clone() })),
            _ => Flattened::Row(Row {
                text: text.clone(),
                texts: Vec::new(),
                numbers: Vec::new(),
            }),
        }
    }
}

/// Resolvers with an argument.
struct Arguments;

#[Object]
impl Arguments {
    async fn none(&self) -> i32 {
        7
    }

    async fn int(&self, value: i32) -> i32 {
        value
    }

    async fn borrowed(&self, value: &str) -> usize {
        value.len()
    }

    async fn boolean(&self, value: bool) -> bool {
        value
    }

    async fn id(&self, value: ID) -> bool {
        value.is_empty()
    }

    async fn text(&self, value: String) -> bool {
        value.is_empty()
    }
}

struct Asked;

#[Object]
impl Asked {
    async fn arguments(&self) -> [Arguments; 100] {
        [const { Arguments }; 100]
    }
}

struct Lists {
    rows: Vec<Row>,
    held: Vec<Held>,
    nested: Vec<Nesting>,
    shapes: Vec<Shapes>,
    arguments: Vec<Arguments>,
    numbers: Vec<i32>,
    strings: Vec<String>,
    called: Vec<Called>,
    later: Vec<Later>,
}

#[Object]
impl Lists {
    async fn held(&self) -> &Vec<Held> {
        &self.held
    }

    async fn rows(&self) -> &Vec<Row> {
        &self.rows
    }

    async fn nested(&self) -> &Vec<Nesting> {
        &self.nested
    }

    async fn shapes(&self) -> &Vec<Shapes> {
        &self.shapes
    }

    async fn arguments(&self) -> &Vec<Arguments> {
        &self.arguments
    }

    async fn numbers(&self) -> &Vec<i32> {
        &self.numbers
    }

    async fn strings(&self) -> &Vec<String> {
        &self.strings
    }

    async fn called(&self) -> &Vec<Called> {
        &self.called
    }

    async fn later(&self) -> &Vec<Later> {
        &self.later
    }

    async fn sent(&self, rows: Vec<Sent>) -> usize {
        black_box(rows).len()
    }
}

fn measure(name: &str, times: u32, mut run: impl FnMut()) {
    if let Some(only) = std::env::args().skip(1).find(|arg| !arg.starts_with('-')) {
        while only == name {
            run();
        }
        return;
    }
    for _ in 0..times / 4 {
        run();
    }
    let mut best = (u64::MAX, u128::MAX);
    for _ in 0..3 {
        let (before, start) = (instructions::retired(), Instant::now());
        for _ in 0..times {
            run();
        }
        let time = start.elapsed().as_nanos() / u128::from(times);
        let after = instructions::retired();
        let count = after.unwrap_or(0) - before.unwrap_or(0);
        best = (best.0.min(count / u64::from(times)), best.1.min(time));
    }
    println!("{name:>12} | {:>8} instructions | {:>7} ns", best.0, best.1);
}

fn cache() -> DocumentCacheOptions {
    DocumentCacheOptions {
        entries: 16,
        ..Default::default()
    }
}

fn main() {
    measure("parse", 2000, || {
        black_box(parser::parse_query(star_wars::Q).unwrap());
    });

    let star = || {
        Schema::build(star_wars::QueryRoot, EmptyMutation, EmptySubscription)
            .data(star_wars::StarWars::new())
    };
    let uncached = star().finish().unwrap();
    let cached = star().document_cache(cache()).finish().unwrap();
    for (name, schema) in [("star", uncached), ("star-cached", cached)] {
        measure(name, 2000, || {
            let response = schema.execute(star_wars::Q).now_or_never().unwrap();
            assert!(response.is_ok());
        });
    }

    let row = Held {
        a: 1234,
        b: "hello world".to_owned(),
        c: true,
        d: 1.5,
        e: Some(7),
        f: "another string of text".to_owned(),
        g: 123_456_789,
        h: None,
        i: 42,
        j: "last".to_owned(),
    };
    let lists = Lists {
        rows: vec![
            Row {
                text: row.b.clone(),
                texts: vec![row.b.clone(); 2],
                numbers: vec![7, 1234],
            };
            100
        ],
        held: vec![row.clone(); 100],
        nested: (0..100).map(|_| Nesting(row.clone())).collect(),
        shapes: (0..100)
            .map(|id| Shapes {
                id,
                held: row.clone(),
            })
            .collect(),
        arguments: (0..100).map(|_| Arguments).collect(),
        numbers: (0..1000).collect(),
        strings: vec![row.b.clone(); 1000],
        called: (0..100).map(|_| Called(row.clone())).collect(),
        later: (0..100).map(|_| Later(row.clone())).collect(),
    };
    let schema = Schema::build(lists, EmptyMutation, EmptySubscription)
        .document_cache(cache())
        .finish()
        .unwrap();
    const FIELDS: &str = "a b c d e f g h i j";
    let cases = [
        ("held", format!("{{ held {{ {FIELDS} }} }}")),
        ("called", format!("{{ called {{ {FIELDS} }} }}")),
        ("later", format!("{{ later {{ {FIELDS} }} }}")),
        ("nested", format!("{{ nested {{ child {{ {FIELDS} }} }} }}")),
        (
            "in-code",
            format!("{{ shapes {{ plain {{ {FIELDS} }} }} }}"),
        ),
        (
            "generic",
            format!("{{ shapes {{ generic {{ value {{ {FIELDS} }} }} }} }}"),
        ),
        (
            "merged",
            format!("{{ shapes {{ merged {{ {FIELDS} }} }} }}"),
        ),
        (
            "flattened",
            format!(
                "{{ shapes {{ flattened {{ ... on Held {{ {FIELDS} }} ... on Text {{ text }} }} }} }}"
            ),
        ),
        ("no-argument", "{ arguments { none } }".to_owned()),
        ("int", "{ arguments { int(value: 7) } }".to_owned()),
        ("bool", "{ arguments { boolean(value: true) } }".to_owned()),
        ("id", r#"{ arguments { id(value: "7") } }"#.to_owned()),
        ("text", r#"{ arguments { text(value: "7") } }"#.to_owned()),
        (
            "borrowed",
            r#"{ arguments { borrowed(value: "7") } }"#.to_owned(),
        ),
        ("numbers", "{ numbers }".to_owned()),
        ("strings", "{ strings }".to_owned()),
        ("row", "{ rows { __typename } }".to_owned()),
        ("row-text", "{ rows { __typename text } }".to_owned()),
        ("row-texts", "{ rows { __typename texts } }".to_owned()),
        ("row-numbers", "{ rows { __typename numbers } }".to_owned()),
        ("nothing", "{ __typename }".to_owned()),
    ];
    for (name, query) in cases {
        measure(name, 1000, || {
            let response = schema.execute(&*query).now_or_never().unwrap();
            assert!(response.is_ok());
        });
    }

    let sent: Vec<Value> = (0..100)
        .map(|_| {
            value!({
                "a": 1, "b": "hello world", "c": true, "d": 1.5, "e": 7, "g": [1, 2, 3],
                "h": "text", "kind": "DONE", "other": "OPEN",
            })
        })
        .collect();
    let mut seven = Variables::default();
    seven.insert(Name::new("value"), Value::from(7));
    measure("variable", 1000, || {
        let request = Request::new("query($value: Int!) { arguments { int(value: $value) } }");
        let request = request.variables(seven.clone());
        let response = schema.execute(request).now_or_never().unwrap();
        assert!(response.is_ok());
    });
    let mut variables = Variables::default();
    variables.insert(Name::new("rows"), Value::List(sent));
    measure("sent", 1000, || {
        let request = Request::new("query($rows: [Sent!]!) { sent(rows: $rows) }");
        let response = schema
            .execute(request.variables(variables.clone()))
            .now_or_never()
            .unwrap();
        assert!(response.is_ok(), "{:?}", response.errors);
    });

    // An argument has to know the rules of a schema that has other ones.
    let schema = Schema::build(Asked, EmptyMutation, EmptySubscription)
        .document_cache(cache())
        .int_width(IntWidth::Bits64)
        .finish()
        .unwrap();
    for (name, query) in [
        ("wide-int", "{ arguments { int(value: 7) } }"),
        ("wide-text", r#"{ arguments { text(value: "7") } }"#),
    ] {
        measure(name, 1000, || {
            let response = schema.execute(query).now_or_never().unwrap();
            assert!(response.is_ok());
        });
    }
}
