// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Says what rustc does with its time: from its own profile of a build, from
//! `-Ztime-passes` and from `-Zmacro-stats`.

use std::collections::HashMap;

use super::json;

/// What rustc works on. The order is the one of a build and of the tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Stage {
    Expansion,
    Resolution,
    Lowering,
    TypeCheck,
    Traits,
    BorrowCheck,
    MirBuild,
    MirPasses,
    Collection,
    CodegenIr,
    Llvm,
    Metadata,
    Other,
}

/// The time of an activity without that of the activities inside it.
#[derive(Debug, Clone, PartialEq)]
pub struct Activity {
    pub name: String,
    pub stage: Stage,
    pub seconds: f64,
    pub count: u64,
}

/// What the uses of one macro expand to.
#[derive(Debug, Clone, PartialEq)]
pub struct Macro {
    pub name: String,
    pub uses: f64,
    pub lines: f64,
    pub bytes: f64,
}

/// One line of `-Ztime-passes`. A pass includes those that run inside it.
#[derive(Debug, Clone, PartialEq)]
pub struct Pass {
    pub name: String,
    pub seconds: f64,
}

fn stage(name: &str) -> Stage {
    match name {
        "parse_crate" | "macro_expand_crate" => return Stage::Expansion,
        "resolve_bound_vars" => return Stage::TypeCheck,
        "resolve_instance_raw" | "vtable_entries" | "trait_impls_of" => return Stage::Traits,
        "specialization_graph_of" | "dropck_outlives" => return Stage::Traits,
        "implied_outlives_bounds" | "evaluate_obligation" => return Stage::Traits,
        "codegen_select_candidate" | "needs_drop_raw" => return Stage::Traits,
        "is_copy_raw" | "is_sized_raw" | "is_freeze_raw" | "is_unpin_raw" => return Stage::Traits,
        "adt_sizedness_constraint" => return Stage::Traits,
        "typing_env_normalized_for_post_analysis" => return Stage::Traits,
        "typeck_root" | "type_check_crate" | "check_well_formed" => return Stage::TypeCheck,
        "check_type_wf" | "check_coroutine_obligations" => return Stage::TypeCheck,
        "compare_impl_item" | "type_of" | "fn_sig" | "coherent_trait" => return Stage::TypeCheck,
        "coroutine_hidden_types" | "opaque_types_defined_by" => return Stage::TypeCheck,
        "collect_return_position_impl_trait_in_trait_tys" => return Stage::TypeCheck,
        "method_autoderef_steps" | "coherence_checking" => return Stage::TypeCheck,
        "explicit_item_bounds" | "explicit_predicates_of" => return Stage::TypeCheck,
        "mir_borrowck" | "MIR_borrow_checking" => return Stage::BorrowCheck,
        "mir_built" | "thir_body" | "check_match" | "region_scope_tree" => return Stage::MirBuild,
        "check_unsafety" | "check_liveness" | "mir_const_qualif" => return Stage::MirBuild,
        "optimized_mir" | "has_ffi_unwind_calls" | "cross_crate_inlinable" => {
            return Stage::MirPasses;
        }
        "items_of_instance" | "check_mono_item" | "symbol_name" => return Stage::Collection,
        "assert_symbols_are_distinct" => return Stage::Collection,
        "partition_and_assert_distinct_symbols" => return Stage::Collection,
        "codegen_module" | "codegen_crate" | "layout_of" => return Stage::CodegenIr,
        "codegen_to_LLVM_IR" | "codegen_fn_attrs" => return Stage::CodegenIr,
        _ => {}
    }
    for (prefix, stage) in [
        ("expand_", Stage::Expansion),
        ("resolve_", Stage::Resolution),
        ("late_resolve_", Stage::Resolution),
        ("finalize_", Stage::Resolution),
        ("compute_effective_visibilities", Stage::Resolution),
        ("hir_", Stage::Lowering),
        ("type_op_", Stage::Traits),
        ("normalize_", Stage::Traits),
        ("try_normalize_", Stage::Traits),
        ("mir_", Stage::MirPasses),
        ("eval_", Stage::MirPasses),
        ("monomorphization_", Stage::Collection),
        ("cgu_", Stage::Collection),
        ("collect_and_partition_", Stage::Collection),
        ("fn_abi_", Stage::CodegenIr),
        ("LLVM_", Stage::Llvm),
        ("metadata_", Stage::Metadata),
        ("generate_crate_metadata", Stage::Metadata),
        ("link", Stage::Metadata),
    ] {
        if name.starts_with(prefix) {
            return stage;
        }
    }
    Stage::Other
}

/// What `-Zself-profile` wrote, the longest activity first, or `None` if it is
/// not in the form this task knows.
///
/// The file is made of pages of three streams: the events, the text of the
/// names, and where in that text a name starts that was given a number.
pub fn activities(file: &[u8]) -> Option<Vec<Activity>> {
    const VERSION: u32 = 9;
    let (magic, mut rest) = file.split_at_checked(4)?;
    if magic != b"MMPD" || take_u32(&mut rest)? != VERSION {
        return None;
    }
    let mut streams = [const { Vec::new() }; 3];
    while !rest.is_empty() {
        let (tag, after) = rest.split_first()?;
        rest = after;
        let length = take_u32(&mut rest)?;
        let (page, after) = rest.split_at_checked(length as usize)?;
        rest = after;
        streams.get_mut(usize::from(*tag))?.extend_from_slice(page);
    }
    let [events, text, index] = streams;
    // Each stream starts with a magic number and the version too.
    let (events, index) = (events.get(8..)?, index.get(8..)?);
    if events.len() % 32 != 0 || index.len() % 16 != 0 {
        return None;
    }
    let mut names = Names {
        text: &text,
        index: index
            .chunks_exact(16)
            .map(|entry| Some((read_u64(entry, 0)?, read_u64(entry, 8)?)))
            .collect::<Option<_>>()?,
        known: HashMap::new(),
    };

    // The events of a thread are in the order of their ends, so the ones inside
    // an event are the last ones before it that started after it did.
    let mut open: HashMap<u32, Vec<(u64, u64)>> = HashMap::new();
    let mut sums: HashMap<u64, (u64, u64)> = HashMap::new();
    for event in events.chunks_exact(32) {
        let upper = u64::from(read_u32(event, 28)?);
        let start = u64::from(read_u32(event, 20)?) | (upper >> 16) << 32;
        let end = u64::from(read_u32(event, 24)?) | (upper & 0xffff) << 32;
        // The two last values say that the event is a number or has no length.
        if end >= 0xffff_ffff_fffe {
            continue;
        }
        let inside = open.entry(read_u32(event, 16)?).or_default();
        let mut own = end.checked_sub(start)?;
        while let Some((from, to)) = inside.pop_if(|(from, _)| *from >= start) {
            own = own.saturating_sub(to - from);
        }
        inside.push((start, end));
        let sum = sums.entry(read_u64(event, 8)?).or_default();
        sum.0 += own;
        sum.1 += 1;
    }

    let mut activities: HashMap<String, Activity> = HashMap::new();
    for (id, (nanoseconds, count)) in sums {
        let name = names.get(id)?;
        // The time in which the threads of LLVM work, which have events of
        // their own.
        if name == "LLVM_passes" {
            continue;
        }
        let activity = activities.entry(name).or_insert_with_key(|name| Activity {
            name: name.clone(),
            stage: stage(name),
            seconds: 0.0,
            count: 0,
        });
        activity.seconds += nanoseconds as f64 / 1e9;
        activity.count += count;
    }
    let mut activities: Vec<_> = activities.into_values().collect();
    activities.sort_by(|a, b| {
        let order = b.seconds.total_cmp(&a.seconds);
        order.then_with(|| a.name.cmp(&b.name))
    });
    Some(activities)
}

struct Names<'a> {
    text: &'a [u8],
    index: HashMap<u64, u64>,
    known: HashMap<u64, String>,
}

impl Names<'_> {
    /// The name with this number, without the arguments that may follow it.
    fn get(&mut self, id: u64) -> Option<String> {
        let start = self.start(id)?;
        if let Some(name) = self.known.get(&start) {
            return Some(name.clone());
        }
        let mut name = Vec::new();
        self.read(start, 0, &mut name)?;
        let end = name.iter().position(|byte| *byte == 0x1e);
        name.truncate(end.unwrap_or(name.len()));
        let name = String::from_utf8(name).ok()?;
        self.known.insert(start, name.clone());
        Some(name)
    }

    /// A number is in the index, or it is the place in the text.
    fn start(&self, id: u64) -> Option<u64> {
        const FIRST_PLACE: u64 = 100_000_003;
        match self.index.get(&id) {
            Some(place) => Some(*place),
            None => id.checked_sub(FIRST_PLACE),
        }
    }

    fn read(&self, start: u64, depth: u32, out: &mut Vec<u8>) -> Option<()> {
        const END: u8 = 0xff;
        const REFERENCE: u8 = 0xfe;
        if depth > 16 {
            return None;
        }
        let mut place = usize::try_from(start).ok()?;
        loop {
            match *self.text.get(place)? {
                END => return Some(()),
                REFERENCE => {
                    let id = read_u64(self.text, place + 1)?;
                    self.read(self.start(id)?, depth + 1, out)?;
                    place += 9;
                }
                byte => {
                    out.push(byte);
                    place += 1;
                }
            }
        }
    }
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(at..)?.first_chunk()?;
    Some(u32::from_le_bytes(*bytes))
}

fn read_u64(bytes: &[u8], at: usize) -> Option<u64> {
    let bytes = bytes.get(at..)?.first_chunk()?;
    Some(u64::from_le_bytes(*bytes))
}

fn take_u32(rest: &mut &[u8]) -> Option<u32> {
    let value = read_u32(rest, 0)?;
    *rest = &rest[4..];
    Some(value)
}

/// The passes in what rustc printed, in the order in which they ended.
pub fn passes(output: &str) -> Vec<Pass> {
    let line = |line: &str| {
        let pass = json::parse(line.strip_prefix("time: ")?)?;
        Some(Pass {
            name: pass.get("pass")?.string()?.to_owned(),
            seconds: pass.get("time")?.number()?,
        })
    };
    output.lines().filter_map(line).collect()
}

/// The table of `-Zmacro-stats`, the macro with the most output first.
pub fn macros(output: &str) -> Vec<Macro> {
    let mut macros = Vec::new();
    // A long name has a line to itself.
    let mut alone = "";
    for line in output.lines() {
        let Some(line) = line.strip_prefix("macro-stats ") else {
            continue;
        };
        let mut rest = line.trim();
        let mut numbers = [0.0; 5];
        let mut found = 0;
        while found < numbers.len() {
            let (before, word) = rest.rsplit_once(' ').unwrap_or(("", rest));
            let Ok(number) = word.replace('_', "").parse() else {
                break;
            };
            numbers[found] = number;
            found += 1;
            rest = before.trim_end();
        }
        if found < numbers.len() {
            alone = line.trim();
            continue;
        }
        let [_, bytes, _, lines, uses] = numbers;
        macros.push(Macro {
            name: if rest.is_empty() { alone } else { rest }.to_owned(),
            uses,
            lines,
            bytes,
        });
    }
    macros
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macros_are_read() {
        let output = "\
time: {\"pass\":\"expand_crate\",\"time\":1.5,\"rss_start\":1}
macro-stats ====================
macro-stats MACRO EXPANSION STATS: compile_schema
macro-stats Macro Name   Uses   Lines  Avg Lines  Bytes  Avg Bytes
macro-stats --------------------
macro-stats #[Object]      42  22_119      526.6  1_519_021  36_167.2
macro-stats ::a::very::long::name!
macro-stats                 3      24        8.0        594      198.0
macro-stats ====================
time: {\"pass\":\"total\",\"time\":3,\"rss_start\":1}
   Compiling compile-schema v0.0.0
";
        let expected = |name: &str, uses, lines, bytes| Macro {
            name: name.to_owned(),
            uses,
            lines,
            bytes,
        };
        assert_eq!(
            macros(output),
            [
                expected("#[Object]", 42.0, 22_119.0, 1_519_021.0),
                expected("::a::very::long::name!", 3.0, 24.0, 594.0),
            ]
        );
        let passes = passes(output);
        assert_eq!(passes.len(), 2);
        assert_eq!((&*passes[1].name, passes[1].seconds), ("total", 3.0));
    }

    fn page(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut page = vec![tag];
        page.extend((content.len() as u32).to_le_bytes());
        page.extend(content);
        page
    }

    fn event(id: u64, thread: u32, start: u64, end: u64) -> Vec<u8> {
        let mut event = [0_u64.to_le_bytes(), id.to_le_bytes()].concat();
        let upper = ((start >> 32) << 16 | end >> 32) as u32;
        for part in [thread, start as u32, end as u32, upper] {
            event.extend(part.to_le_bytes());
        }
        event
    }

    #[test]
    fn a_profile_is_read() {
        const SECOND: u64 = 1_000_000_000;
        let place = |at: usize| 100_000_003 + at as u64;
        let mut text = b"MMSD\x09\0\0\0".to_vec();
        let borrowck = text.len();
        text.extend(b"mir_borrowck\xff");
        let select = text.len();
        text.extend(b"codegen_select_candidate\x1eargument\xff");
        // The name of another place.
        let reference = text.len();
        text.push(0xfe);
        text.extend(place(borrowck).to_le_bytes());
        text.push(0xff);

        let mut index = b"MMSI\x09\0\0\0".to_vec();
        index.extend(7_u64.to_le_bytes());
        index.extend((reference as u64).to_le_bytes());

        let events = [
            event(place(select), 1, 5 * SECOND, 6 * SECOND),
            event(place(select), 2, 5 * SECOND, 7 * SECOND),
            event(place(select), 1, 7 * SECOND, 8 * SECOND),
            event(7, 1, 4 * SECOND, 9 * SECOND),
            event(place(borrowck), 1, 9 * SECOND, 10 * SECOND),
            event(place(select), 1, 0, 0xffff_ffff_ffff),
        ]
        .concat();
        let (first, second) = events.split_at(40);

        let mut file = b"MMPD\x09\0\0\0".to_vec();
        file.extend(page(0, &[b"MMES\x09\0\0\0", first].concat()));
        file.extend(page(1, &text));
        file.extend(page(2, &index));
        file.extend(page(0, second));

        let expected = |name: &str, stage, seconds, count| Activity {
            name: name.to_owned(),
            stage,
            seconds,
            count,
        };
        assert_eq!(
            activities(&file).unwrap(),
            [
                expected("codegen_select_candidate", Stage::Traits, 4.0, 3),
                expected("mir_borrowck", Stage::BorrowCheck, 4.0, 2),
            ]
        );
        assert_eq!(activities(&file[..file.len() - 1]), None);
        file[4] = 8;
        assert_eq!(activities(&file), None);
    }
}
