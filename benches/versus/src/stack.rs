// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! How much stack a deep request takes. The threads of a server have 2 MiB most often.

use std::{hint::black_box, sync::Arc, thread};

use crate::heavy::{Ask, Fork, Upstream, body, deep, nested_fragments};

/// What each thread has. Neither library comes near to it.
const STACK: usize = 256 << 20;

/// How much of it is looked at, and what is left for the frames that are there already.
const PAINTED: usize = STACK - (1 << 20);
const ABOVE: usize = 4 << 10;

const PAINT: u64 = 0x5AFE_57AC_5AFE_57AC;

/// The most bytes that `run` has on the stack, beyond its caller, within 4 KiB.
fn stack_of(run: impl FnOnce() + Send + 'static) -> usize {
    let measured = move || {
        let here = 0_u64;
        let top = (&raw const here).addr() - ABOVE;
        let top = std::ptr::with_exposed_provenance_mut::<u64>(top & !7);
        let words = PAINTED / 8;
        for word in 1..=words {
            // SAFETY: the thread has this much more stack, and nothing is there yet: the
            // frames of this function end above, and those of others come later.
            unsafe { top.sub(word).write_volatile(PAINT) };
        }
        call(run);
        // SAFETY: as above, and what `run` had there are numbers to this.
        let used = (1..=words)
            .rev()
            .find(|word| unsafe { top.sub(*word).read_volatile() != PAINT });
        used.map_or(0, |words| words * 8 + ABOVE)
    };
    let thread = thread::Builder::new().stack_size(STACK);
    thread.spawn(measured).unwrap().join().unwrap()
}

#[inline(never)]
fn call(run: impl FnOnce()) {
    run();
    black_box(());
}

/// An input object in itself, as JSON or as it is written in a query.
fn tree(depth: usize, key: &str) -> String {
    let start = format!("{{{key}:").repeat(depth - 1);
    format!("{start}{{}}{}", "}".repeat(depth - 1))
}

fn cases() -> Vec<(String, Ask)> {
    let mut cases = Vec::new();
    let mut add = |name: &str, ask: Ask| cases.push((name.to_owned(), ask));
    let query = |fields: &str| body(&format!("{{ {fields} }}"), "{}");
    add("smallest query", Ask::Heavy(query("value")));
    for (name, field, last) in [
        ("objects", "next", "id"),
        ("objects, the last field waits", "next", "later"),
        ("objects that wait", "after", "later"),
        ("lists", "list", "id"),
        ("lists, the last field waits", "list", "later"),
        ("an error at the end", "next", "broken"),
    ] {
        for depth in [8, 32] {
            let fields = format!("me {{ {} }}", deep(field, depth - 1, last));
            add(&format!("{name}, {depth} deep"), Ask::Heavy(query(&fields)));
        }
    }
    for depth in [8, 31] {
        let (fields, fragments) = nested_fragments(depth);
        let text = body(&format!("{{ {fields} }}{fragments}"), "{}");
        add(&format!("fragments, {depth} deep"), Ask::Heavy(text));
    }
    for depth in [16, 60, 120] {
        let variables = format!(r#"{{"tree":{}}}"#, tree(depth, "\"next\""));
        let text = body("query($tree: Tree!) { tree(tree: $tree) }", &variables);
        add(
            &format!("input object, variable, {depth} deep"),
            Ask::Heavy(text),
        );
    }
    for depth in [16, 60] {
        let fields = format!("tree(tree: {})", tree(depth, "next"));
        add(
            &format!("input object, literal, {depth} deep"),
            Ask::Heavy(query(&fields)),
        );
    }
    for depth in [16, 60] {
        let inner = "{\"some\":[".repeat(depth - 1);
        let variables = format!(r#"{{"wood":{inner}{{}}{}}}"#, "]}".repeat(depth - 1));
        let text = body("query($wood: Wood!) { wood(wood: $wood) }", &variables);
        add(
            &format!("input object with lists, variable, {depth} deep"),
            Ask::Heavy(text),
        );
    }
    let around = "@around ".repeat(32);
    let fields = format!("me {around} {{ next {around} {{ id }} }}");
    add("64 directives in each other", Ask::Heavy(query(&fields)));
    let fields: String = (0..1000).map(|at| format!("f{at} ")).collect();
    add("root of 1,000 fields", Ask::WideRoot(query(&fields)));
    for field in ["next", "list"] {
        let fields = format!("me {{ {} }}", deep(field, 31, "id"));
        add(
            &format!("dynamic, {field}, 32 deep"),
            Ask::Dynamic(query(&fields)),
        );
    }
    add("build a dynamic schema", Ask::Build(1500));
    add("build the static schemas", Ask::BuildStatic);
    cases
}

pub fn compare() {
    let (fork, upstream) = (Arc::new(Fork::new()), Arc::new(Upstream::new()));
    println!("| case | KiB of stack: turbo | upstream | ratio | note |");
    println!("|---|---|---|---|---|");
    for (name, ask) in cases() {
        let ask = Arc::new(ask);
        macro_rules! stack {
            ($schemas:ident) => {{
                let (schemas, ask) = (Arc::clone(&$schemas), Arc::clone(&ask));
                let (send, answer) = std::sync::mpsc::channel();
                let used = stack_of(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread().build();
                    let (_, mut text) = schemas.run(&runtime.unwrap(), &ask);
                    text.truncate(120);
                    send.send(text).unwrap();
                });
                (used, answer.recv().unwrap())
            }};
        }
        let ((ours, our_text), (theirs, their_text)) = (stack!(fork), stack!(upstream));
        let failed = |text: &[u8]| text.windows(8).any(|part| part == b"\"errors\"");
        let note = [("turbo", our_text), ("upstream", their_text)]
            .into_iter()
            .filter(|(_, text)| failed(text))
            .map(|(library, text)| format!("{library}: {} ", String::from_utf8_lossy(&text)))
            .collect::<String>();
        println!(
            "| {name} | {} | {} | {:.2}x | {note} |",
            ours >> 10,
            theirs >> 10,
            theirs as f64 / ours.max(1) as f64
        );
    }
}
