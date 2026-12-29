// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Large requests, where what is taken for each item is all that counts.
//!
//! A case is what a server does with the body of an HTTP request: read it, run it and
//! write the response. Each is run in two sizes, of which the second is 4 times the
//! first, so that what grows by more than that is seen.

use std::{
    fmt::Write as _,
    hint::black_box,
    io::Write as _,
    panic::{AssertUnwindSafe, catch_unwind},
    time::Instant,
};

use serde_json::{Value, json};
use tokio::runtime::Runtime;

use crate::{Cost, measure_rounds, queries::INTROSPECTION, turbo, upstream};

/// The schemas of one library, and what is done with them.
macro_rules! side {
    ($side:ident, $library:ident) => {
        pub struct $side {
            heavy: $library::heavy::Heavy,
            extended: $library::heavy::Heavy,
            wide_root: $library::heavy::Wide,
            dynamic: library_of::$library::dynamic::Schema,
            many: [library_of::$library::dynamic::Schema; 2],
        }

        impl $side {
            pub fn new() -> Self {
                Self {
                    heavy: $library::heavy::heavy(false),
                    extended: $library::heavy::heavy(true),
                    wide_root: $library::heavy::wide_root(),
                    dynamic: $library::heavy::dynamic_heavy(),
                    many: [375, 1500].map($library::wide),
                }
            }

            /// The size of the response, and its text or the last one of several.
            pub fn run(&self, runtime: &Runtime, ask: &Ask) -> (usize, Vec<u8>) {
                use $library::{heavy, write};

                let one = |text: Vec<u8>| (text.len(), text);
                let json = "application/json";
                runtime.block_on(async {
                    match ask {
                        Ask::Heavy(body) => {
                            let request = heavy::read(body.as_bytes(), json).await;
                            one(write(self.heavy.execute(request).await))
                        }
                        Ask::Extended(body) => {
                            let request = heavy::read(body.as_bytes(), json).await;
                            one(write(self.extended.execute(request).await))
                        }
                        Ask::WideRoot(body) => {
                            let request = heavy::read(body.as_bytes(), json).await;
                            one(write(self.wide_root.execute(request).await))
                        }
                        Ask::Dynamic(body) => {
                            let request = heavy::read(body.as_bytes(), json).await;
                            one(write(self.dynamic.execute(request).await))
                        }
                        Ask::Multipart(body) => {
                            let form = "multipart/form-data; boundary=xx";
                            let request = heavy::read(body.as_bytes(), form).await;
                            one(write(self.heavy.execute(request).await))
                        }
                        Ask::Batch(body) => {
                            let request = heavy::read_batch(body.as_bytes()).await;
                            one(heavy::write_batch(self.heavy.execute_batch(request).await))
                        }
                        Ask::Events(body) => {
                            let request = heavy::read(body.as_bytes(), json).await;
                            heavy::collect(self.heavy.execute_stream(request)).await
                        }
                        Ask::DynamicEvents(body) => {
                            let request = heavy::read(body.as_bytes(), json).await;
                            heavy::collect(self.dynamic.execute_stream(request)).await
                        }
                        Ask::Socket(body) => {
                            let start = br#"{"type":"connection_init"}"#.to_vec();
                            let message =
                                format!(r#"{{"type":"subscribe","id":"1","payload":{body}}}"#);
                            heavy::socket(&self.heavy, vec![start, message.into_bytes()]).await
                        }
                        Ask::ReadOnly(body) => {
                            black_box(heavy::read(body.as_bytes(), json).await);
                            (0, Vec::new())
                        }
                        Ask::Build(types) => {
                            black_box($library::wide(*types));
                            (0, Vec::new())
                        }
                        Ask::BuildStatic => {
                            black_box((heavy::heavy(false), heavy::wide_root()));
                            (0, Vec::new())
                        }
                        Ask::Sdl(at) => one(self.many[*at].sdl().into_bytes()),
                        Ask::Introspection(at) => {
                            one(write(self.many[*at].execute(INTROSPECTION).await))
                        }
                    }
                })
            }
        }
    };
}

/// The crates by the names of the modules that use them.
mod library_of {
    pub use async_graphql as upstream;
    pub use graphql_turbo as turbo;
}
side!(Fork, turbo);
side!(Upstream, upstream);

/// What a case does. The text is the body of a request.
pub enum Ask {
    Heavy(String),
    /// With an extension that does nothing.
    Extended(String),
    WideRoot(String),
    Dynamic(String),
    Multipart(String),
    Batch(String),
    Events(String),
    DynamicEvents(String),
    /// As a message of a WebSocket.
    Socket(String),
    /// Only read, and not run.
    ReadOnly(String),
    /// A schema of so many types, made at run time.
    Build(usize),
    /// The schemas of the other cases.
    BuildStatic,
    /// Of the smaller or the larger of these schemas.
    Sdl(usize),
    Introspection(usize),
}

struct Case {
    name: String,
    /// The two sizes, which are the same if it does not grow.
    sizes: [usize; 2],
    ask: Box<dyn Fn(usize) -> Ask>,
}

/// `each` for every number below `count`.
fn many(count: usize, each: impl Fn(usize) -> String) -> String {
    (0..count).map(each).collect()
}

fn list(count: usize, each: impl Fn(usize) -> String) -> String {
    let items: Vec<_> = (0..count).map(each).collect();
    format!("[{}]", items.join(","))
}

pub fn body(query: &str, variables: &str) -> String {
    format!(
        r#"{{"query":{},"variables":{variables}}}"#,
        Value::from(query)
    )
}

/// `count` fields in each other, and `last` in the last one.
pub fn deep(field: &str, count: usize, last: &str) -> String {
    format!(
        "{}{last}{}",
        format!("{field} {{ ").repeat(count),
        " }".repeat(count)
    )
}

/// A value for a list of lists of lists of so many numbers.
fn nested(count: usize) -> String {
    let inner = format!("[{}]", vec![list(10, |at| at.to_string()); 10].join(","));
    format!("[{}]", vec![inner; count / 100].join(","))
}

/// Fragments in each other.
pub fn nested_fragments(count: usize) -> (String, String) {
    let fragments = many(count, |at| {
        let next = if at + 1 < count {
            format!("...F{}", at + 1)
        } else {
            String::new()
        };
        format!(" fragment F{at} on Branch {{ a{at}: id {next} }}")
    });
    ("me { ...F0 }".to_owned(), fragments)
}

/// The cases of which a name has this in it.
struct Cases(Vec<Case>);

impl Cases {
    fn add(&mut self, name: &str, sizes: [usize; 2], ask: impl Fn(usize) -> Ask + 'static) {
        self.0.push(Case {
            name: name.to_owned(),
            sizes,
            ask: Box::new(ask),
        });
    }

    /// A query of these fields, for the number 4 times as large as well.
    fn query(&mut self, name: &str, large: usize, fields: impl Fn(usize) -> String + 'static) {
        self.add(name, [large / 4, large], move |size| {
            Ask::Heavy(body(&format!("{{ {} }}", fields(size)), "{}"))
        });
    }

    /// A document that is only parsed and validated, and one that runs as well.
    fn document(
        &mut self,
        name: &str,
        sizes: [usize; 2],
        parts: impl Fn(usize) -> (String, String) + Clone + 'static,
    ) {
        for runs in [false, true] {
            let parts = parts.clone();
            let what = if runs { "run" } else { "only validated" };
            self.add(&format!("{name}, {what}"), sizes, move |size| {
                let (fields, rest) = parts(size);
                let query = if runs {
                    format!("{{ {fields} }}{rest}")
                } else {
                    format!("{{ value ... @skip(if: true) {{ {fields} }} }}{rest}")
                };
                Ask::Heavy(body(&query, "{}"))
            });
        }
    }

    /// The same value as a variable, and written in the query.
    fn input(
        &mut self,
        field: &'static str,
        ty: &'static str,
        large: usize,
        value: impl Fn(usize) -> String + Clone + 'static,
    ) {
        let sizes = [large / 4, large];
        let json = value.clone();
        self.add(&format!("input {field}, variable"), sizes, move |size| {
            let query = format!("query($list: {ty}) {{ {field}(list: $list) }}");
            Ask::Heavy(body(&query, &format!(r#"{{"list":{}}}"#, json(size))))
        });
        let json = value.clone();
        let name = format!("input {field}, variable, only read");
        self.add(&name, sizes, move |size| {
            Ask::ReadOnly(body("{ value }", &format!(r#"{{"list":{}}}"#, json(size))))
        });
        self.add(&format!("input {field}, literal"), sizes, move |size| {
            let value = value(size).replace("\"x\"", "x").replace("\"y\"", "y");
            Ask::Heavy(body(&format!("{{ {field}(list: {value}) }}"), "{}"))
        });
    }
}

fn point(at: usize) -> String {
    format!(r#"{{"x":{at},"y":1}}"#)
}

fn waiting_cases(cases: &mut Cases) {
    let rows = |fields: &'static str| move |size| format!("rows(first: {size}) {{ {fields} }}");
    cases.query("rows, none waits", 10_000, rows("id name"));
    cases.query("rows, one field waits", 10_000, rows("id name later"));
    cases.query("rows, only a field that waits", 10_000, rows("later"));
    cases.query("rows, all 10 fields wait", 10_000, |size| {
        format!("waiting(first: {size}) {{ a b c d e f g h i j }}")
    });
    cases.query("rows, a data loader", 10_000, rows("id loaded"));
    cases.query(
        "rows, a batch field (upstream: one that waits)",
        10_000,
        |size| format!("together(first: {size}) {{ id twice }}"),
    );
    cases.add(
        "100 x 100 nested, a leaf waits (small: 100 x 25)",
        [25, 100],
        |size| {
            let query = format!("{{ shelves(first: {size}) {{ rows {{ id later }} }} }}");
            Ask::Heavy(body(&query, "{}"))
        },
    );
}

fn shape_cases(cases: &mut Cases) {
    cases.query("10,000 errors", 10_000, |size| {
        format!("rows(first: {size}) {{ id fails }}")
    });
    cases.query("errors that propagate from depth 1", 10_000, |size| {
        format!("links(first: {size}) {{ id broken }}")
    });
    cases.query("errors that propagate from depth 5", 10_000, |size| {
        format!(
            "links(first: {size}) {{ {} }}",
            deep("next", 4, "id broken")
        )
    });
    for count in [1, 100] {
        let name = format!("root of 1,000 fields, {count} selected");
        cases.add(&name, [count; 2], move |_| {
            Ask::WideRoot(body(
                &format!("{{ {} }}", many(count, |at| format!("f{at} "))),
                "{}",
            ))
        });
    }
    cases.add("root of 1,000 fields, all selected", [250, 1000], |size| {
        Ask::WideRoot(body(
            &format!("{{ {} }}", many(size, |at| format!("f{at} "))),
            "{}",
        ))
    });
    cases.add(
        "root of 1,000 fields, 20,000 aliases of the last one",
        [5000, 20_000],
        |size| {
            let fields = many(size, |at| format!("a{at}: f999 "));
            Ask::WideRoot(body(&format!("{{ {fields} }}"), "{}"))
        },
    );
    cases.query("rows with 200 fields", 1000, |size| {
        let fields = many(200, |at| format!("f{at} "));
        format!("broad(first: {size}) {{ {fields} }}")
    });
    let parts = |count| many(count, |at| format!(" ... on K{at} {{ label }}"));
    cases.query("rows, a guarded field", 10_000, |size| {
        format!("rows(first: {size}) {{ id guarded }}")
    });
    cases.add("rows, with an extension", [2500, 10_000], |size| {
        Ask::Extended(body(
            &format!("{{ rows(first: {size}) {{ id name }} }}"),
            "{}",
        ))
    });
    cases.add(
        "rows, one waits, with an extension",
        [2500, 10_000],
        |size| {
            let query = format!("{{ rows(first: {size}) {{ id name later }} }}");
            Ask::Extended(body(&query, "{}"))
        },
    );
    cases.query("interface of 50 types", 5000, move |size| {
        format!("things(first: {size}) {{ __typename id {} }}", parts(50))
    });
    cases.query("union of 20 types", 5000, move |size| {
        format!("members(first: {size}) {{ __typename {} }}", parts(20))
    });
    for (name, field) in [
        ("floats", "floats"),
        ("strings to escape", "texts"),
        ("enums", "enums"),
        ("nulls", "nulls"),
    ] {
        cases.query(&format!("100,000 {name}"), 100_000, move |size| {
            format!("{field}(first: {size})")
        });
    }
    cases.query("1,000 objects of depth 30", 1000, |size| {
        format!("links(first: {size}) {{ {} }}", deep("next", 29, "id"))
    });
    cases.query("a string of 10 MB (small: none)", 1, |size| {
        if size == 0 { "value" } else { "long" }.to_owned()
    });
}

fn document_cases(cases: &mut Cases) {
    let none = String::new;
    cases.document("5,000 aliases", [1250, 5000], move |size| {
        (many(size, |at| format!("a{at}: value ")), none())
    });
    cases.document("a fragment used 1,000 times", [250, 1000], |size| {
        let fragment = " fragment F on Branch { id a: id b: id next { id } }";
        (
            many(size, |at| format!("a{at}: me {{ ...F }} ")),
            fragment.to_owned(),
        )
    });
    cases.document("fragments 20 deep", [5, 20], nested_fragments);
    cases.document("1 MB of one field again and again", [43_000, 172_000], {
        move |size| ("value ".repeat(size), none())
    });
    cases.document("1 MB of different fields", [17_500, 70_000], move |size| {
        (many(size, |at| format!("a{at:05}: value ")), none())
    });
    cases.add("100 operations, one runs", [25, 100], |size| {
        let query = many(size, |at| {
            format!("query Q{at} {{ me {{ id next {{ id }} }} value }} ")
        });
        let name = r#"{"operationName":"Q7","query":"#;
        Ask::Heavy(format!("{name}{}}}", Value::from(query)))
    });
}

fn input_cases(cases: &mut Cases) {
    let number = |at: usize| at.to_string();
    cases.input("ints", "[Int!]!", 100_000, move |size| list(size, number));
    cases.input("strings", "[String!]!", 100_000, |size| {
        list(size, |at| format!("\"text {at}\""))
    });
    cases.input("points", "[Point!]!", 50_000, |size| list(size, point));
    cases.input("nested", "[[[Int!]!]!]!", 100_000, nested);
}

/// Just below what is allowed by default.
fn limit_cases(cases: &mut Cases) {
    let none = String::new;
    cases.query("limit of the depth, 32", 32, |size| {
        format!("me {{ {} }}", deep("next", size - 1, "id"))
    });
    cases.document("limit of the selections, 250,000", [124, 497], |size| {
        let fields = many(500, |at| format!("b{at}: id "));
        (
            many(size, |at| format!("a{at}: me {{ ...F }} ")),
            format!(" fragment F on Branch {{ {fields} }}"),
        )
    });
    cases.query("limit of the document items, 250,000", 249_900, |size| {
        format!("ints(list: {})", list(size, |at| at.to_string()))
    });
    cases.query("limit of the errors, 100,000", 99_900, |size| {
        format!("rows(first: {size}) {{ fails }}")
    });
    cases.add(
        "limit of the input values, 10,000,000",
        [2475, 9900],
        |size| {
            let query =
                format!("query($n: [Int!]!) {{ rows(first: {size}) {{ count(numbers: $n) }} }}");
            let numbers = list(1000, |at| at.to_string());
            Ask::Heavy(body(&query, &format!(r#"{{"n":{numbers}}}"#)))
        },
    );
    cases.query("limit of the response, 256 MiB", 24, |size| {
        many(size, |at| format!("a{at}: long "))
    });
    cases.query("limit of what waits, 16,384", 16_000, |size| {
        format!("rows(first: {size}) {{ later }}")
    });
    cases.query("far beyond the limit of what waits", 100_000, |size| {
        format!("rows(first: {size}) {{ later }}")
    });
    cases.document(
        "limit of the comparisons, 1,000,000",
        [15_000, 60_000],
        move |size| ("me { id } ".repeat(size), none()),
    );
    cases.document("comparisons of fields with arguments", [2500, 10_000], {
        move |size| ("ints(list: [1, 2, 3, 4, 5, 6, 7, 8]) ".repeat(size), none())
    });
    cases.query(
        "beyond the limit of the validation errors",
        10_000,
        |size| many(size, |at| format!("wrong{at} ")),
    );
    cases.query("limit of the directives, 32 and 64", 1000, |size| {
        let around = "@around ".repeat(32);
        format!("links(first: {size}) {{ next {around} {{ id {around} }} }}")
    });
    cases.query("limit of the selections that are looked at", 1000, |size| {
        let fields = many(1000, |at| format!("b{at}: id "));
        format!("rows(first: {size}) {{ looks {{ {fields} }} }}")
    });
    cases.add("limit of the lists of introspection, 2", [1; 2], |_| {
        let fields = "fields { name type { name fields { name type { name } } } }";
        let query = format!("{{ __schema {{ types {{ name {fields} }} }} }}");
        Ask::Heavy(body(&query, "{}"))
    });
    cases.add(
        "limit of the JSON values, 1,000,000",
        [249_000, 996_000],
        |size| {
            let numbers = list(size, |at| at.to_string());
            let query = "query($list: [Int!]!) { ints(list: $list) }";
            Ask::Heavy(body(query, &format!(r#"{{"list":{numbers}}}"#)))
        },
    );
    // About a million bytes of each.
    let texts: [(&str, fn(usize) -> String); 4] = [
        ("one string", |size| "0123456789abcdef".repeat(65_000 * size)),
        ("one string, not ASCII", |size| {
            "Zażółć gęślą jaźń ".repeat(38_000 * size)
        }),
        ("one string, sentences", |size| {
            "A list, a map [1] and more, {so to say}. ".repeat(25_000 * size)
        }),
        ("strings of 8 to 32 bytes", |size| {
            let text = "one, two and three, four and five";
            let texts = many(40_000 * size, |at| {
                format!("{}\",\"", &text[..8 + at * 7 % 25])
            });
            texts.trim_end_matches("\",\"").to_owned()
        }),
    ];
    for (kind, text) in texts {
        for only_read in [false, true] {
            let name = if only_read { ", only read" } else { "" };
            let name = format!("limit of the JSON, 16 MiB, {kind}{name}");
            cases.add(&name, [4, 16], move |size| {
                let query = "query($list: [String!]!) { strings(list: $list) }";
                let body = body(query, &format!(r#"{{"list":["{}"]}}"#, text(size)));
                if only_read {
                    Ask::ReadOnly(body)
                } else {
                    Ask::Heavy(body)
                }
            });
        }
    }
    cases.query("one string of 10 MB, literal", 16, |size| {
        let text = "0123456789abcdef".repeat(40_000 * size);
        format!("strings(list: [\"{text}\"])")
    });
    cases.add("limit of a batch, 1,000 requests", [250, 1000], |size| {
        Ask::Batch(list(size, |_| body("{ me { id } value }", "{}")))
    });
}

fn http_cases(cases: &mut Cases) {
    cases.add("a batch of 100 small requests", [25, 100], |size| {
        Ask::Batch(list(size, |_| body("{ me { id } value }", "{}")))
    });
    cases.add("a multipart upload of 10 MB", [2500, 10_000], |size| {
        let query = "mutation($file: Upload!) { upload(file: $file) }";
        let part = |name: &str, content: &str| {
            format!("--xx\r\nContent-Disposition: form-data; {name}\r\n\r\n{content}\r\n")
        };
        Ask::Multipart(format!(
            "{}{}{}--xx--\r\n",
            part("name=\"operations\"", &body(query, r#"{"file":null}"#)),
            part("name=\"map\"", r#"{"0":["variables.file"]}"#),
            part(
                "name=\"0\"; filename=\"a.txt\"",
                &"0123456789".repeat(100 * size)
            ),
        ))
    });
    cases.add("a WebSocket message of 1 MB", [25_000, 100_000], |size| {
        let texts = list(size, |at| format!("\"{at:07}\""));
        let query = "query($list: [String!]!) { strings(list: $list) }";
        Ask::Socket(body(query, &format!(r#"{{"list":{texts}}}"#)))
    });
}

fn dynamic_cases(cases: &mut Cases) {
    let mut query = |name: &str, large: usize, fields: fn(usize) -> String| {
        cases.add(
            &format!("dynamic, {name}"),
            [large / 4, large],
            move |size| Ask::Dynamic(body(&format!("{{ {} }}", fields(size)), "{}")),
        );
    };
    query("100 objects, held", 100, |size| {
        format!("held(first: {size}) {{ id name }}")
    });
    query("100 objects, resolvers", 100, |size| {
        format!("called(first: {size}) {{ id name }}")
    });
    query("10,000 ints", 10_000, |size| format!("ints(first: {size})"));
    query("10,000 strings", 10_000, |size| {
        format!("strings(first: {size})")
    });
    query("10,000 objects", 10_000, |size| {
        format!("held(first: {size}) {{ id name }}")
    });
    query("1,000 input objects", 1000, |size| {
        let points = list(size, |at| format!("{{ x: {at}, y: 1 }}"));
        format!("points(list: {points})")
    });
}

fn event_cases(cases: &mut Cases) {
    for dynamic in [false, true] {
        let mut add = |name: &str, large: usize, field: &'static str| {
            let kind = if dynamic { "dynamic, " } else { "" };
            cases.add(&format!("{kind}{name}"), [large / 4, large], move |size| {
                let query = field.replace("$first", &size.to_string());
                let body = body(&format!("subscription {{ {query} }}"), "{}");
                if dynamic {
                    Ask::DynamicEvents(body)
                } else {
                    Ask::Events(body)
                }
            });
        };
        add(
            "10,000 events of an object",
            10_000,
            "small(first: $first) { id name }",
        );
        add(
            "1,000 events of 100 rows",
            1000,
            "shelves(first: $first) { rows { id name } }",
        );
    }
}

fn schema_cases(cases: &mut Cases) {
    cases.add(
        "build a dynamic schema of 1,500 types",
        [375, 1500],
        Ask::Build,
    );
    cases.add("build the static schemas of these cases", [1; 2], |_| {
        Ask::BuildStatic
    });
    let at = |size: usize| usize::from(size == 1500);
    cases.add("SDL of 1,500 types", [375, 1500], move |size| {
        Ask::Sdl(at(size))
    });
    cases.add("introspection of 1,500 types", [375, 1500], move |size| {
        Ask::Introspection(at(size))
    });
}

fn all_cases() -> Vec<Case> {
    let mut cases = Cases(Vec::new());
    waiting_cases(&mut cases);
    shape_cases(&mut cases);
    document_cases(&mut cases);
    input_cases(&mut cases);
    limit_cases(&mut cases);
    http_cases(&mut cases);
    dynamic_cases(&mut cases);
    event_cases(&mut cases);
    schema_cases(&mut cases);
    cases.0
}

/// What came of a case with one library.
struct Outcome {
    cost: Cost,
    response: usize,
    /// The errors, if there are any, and the data of a response that is not too long.
    errors: String,
    data: Option<Value>,
}

/// `None` is a panic.
fn measure(run: impl Fn() -> (usize, Vec<u8>)) -> Option<Outcome> {
    let start = Instant::now();
    let (response, text) = catch_unwind(AssertUnwindSafe(&run)).ok()?;
    let first = start.elapsed().as_secs_f64();
    let (mut errors, mut data) = (String::new(), None);
    if text.len() < 32 << 20
        && let Ok(mut answer) = serde_json::from_slice::<Value>(&text)
    {
        if let Some(list) = answer["errors"].as_array() {
            let first = list
                .first()
                .map_or(json!(null), |error| error["message"].clone());
            let _ = write!(errors, "{} errors: {first}", list.len());
        }
        data = answer.get_mut("data").map(Value::take);
    }
    drop(text);
    // A case takes a second or two, whatever its size.
    let (rounds, times) = match first {
        ..0.05 => (5, (0.05 / first).clamp(1.0, 100.0) as u32),
        ..1.0 => (3, 1),
        _ => (1, 1),
    };
    let cost = measure_rounds(rounds, times, || drop(black_box(run())));
    Some(Outcome {
        cost,
        response,
        errors,
        data,
    })
}

/// How many times as much the second one takes.
fn growth(costs: [Option<Cost>; 2], of: fn(Cost) -> u64) -> String {
    match costs {
        [Some(small), Some(large)] => {
            format!("{:.2}x", of(large) as f64 / of(small).max(1) as f64)
        }
        _ => "-".to_owned(),
    }
}

type Column = (&'static str, fn(Cost) -> u64);

const COLUMNS: [Column; 5] = [
    ("instructions", |cost| cost.instructions),
    ("allocations", |cost| cost.allocations),
    ("bytes", |cost| cost.bytes),
    ("us", |cost| cost.nanos / 1000),
    ("peak bytes", |cost| cost.peak),
];

/// Only the cases that have this in their name.
pub fn compare(part: &str) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (fork, upstream) = (Fork::new(), Upstream::new());
    let mut head = "| case | size | response".to_owned();
    for (name, _) in COLUMNS {
        let _ = write!(head, " | {name}: turbo | upstream | ratio");
    }
    println!(
        "{head} | peak of the response: turbo | upstream | instructions for 4 times the size: \
         turbo | upstream | peak for it: turbo | upstream | note |"
    );
    println!("|{}", "---|".repeat(25));
    for case in all_cases() {
        if !case.name.contains(part) {
            continue;
        }
        let grows = case.sizes[0] != case.sizes[1];
        let sizes = if grows {
            &case.sizes[..]
        } else {
            &case.sizes[1..]
        };
        // Those of both libraries for each size.
        let mut outcomes = Vec::new();
        for size in sizes {
            let ask = (case.ask)(*size);
            outcomes.push([
                measure(|| fork.run(&runtime, &ask)),
                measure(|| upstream.run(&runtime, &ask)),
            ]);
        }
        let [ours, theirs] = outcomes.last().unwrap();
        let cost = |outcome: &Option<Outcome>| outcome.as_ref().map(|it| it.cost);
        let size = ours
            .as_ref()
            .or(theirs.as_ref())
            .map_or(0, |it| it.response);
        let mut line = format!("| {} | {} | {size}", case.name, sizes[sizes.len() - 1]);
        for (_, of) in COLUMNS {
            match (cost(ours).map(of), cost(theirs).map(of)) {
                (Some(ours), Some(theirs)) => {
                    let ratio = theirs as f64 / ours.max(1) as f64;
                    let _ = write!(line, " | {ours} | {theirs} | {ratio:.2}x");
                }
                (ours, theirs) => {
                    let text = |cost: Option<u64>| cost.map_or("-".into(), |it| it.to_string());
                    let _ = write!(line, " | {} | {} | -", text(ours), text(theirs));
                }
            }
        }
        for outcome in [ours, theirs] {
            match outcome {
                Some(it) if it.response > 0 => {
                    let part = it.cost.peak as f64 / it.response as f64;
                    let _ = write!(line, " | {part:.2}");
                }
                _ => line.push_str(" | -"),
            }
        }
        for of in [COLUMNS[0].1, COLUMNS[4].1] {
            for side in 0..2 {
                let costs = [0, 1].map(|at| outcomes.get(at).and_then(|it| cost(&it[side])));
                let _ = write!(line, " | {}", growth(costs, of));
            }
        }
        let note = match (ours, theirs) {
            (Some(ours), Some(theirs)) => {
                let same = ours.data == theirs.data && ours.errors == theirs.errors;
                match (same, ours.errors.is_empty() && theirs.errors.is_empty()) {
                    (true, true) => String::new(),
                    (true, false) => ours.errors.clone(),
                    (false, true) => format!(
                        "answers differ, {} and {} bytes",
                        ours.response, theirs.response
                    ),
                    (false, false) => {
                        format!("turbo: {}; upstream: {}", ours.errors, theirs.errors)
                    }
                }
            }
            (None, Some(_)) => "turbo PANICS".to_owned(),
            (Some(_), None) => "upstream PANICS".to_owned(),
            (None, None) => "both PANIC".to_owned(),
        };
        println!("{line} | {note} |");
        let _ = std::io::stdout().flush();
    }
}
