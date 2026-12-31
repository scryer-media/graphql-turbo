// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Holds the numbers that the pages of the book state to those of the code. The tests of
//! the options over HTTP are next to these options.

use std::{collections::BTreeMap, fs, path::Path, time::Duration};

use crate::{
    ErrorCode, LimitKind,
    limit_table::{limit_shape, limit_table},
    registry::SchemaError,
    validation::Limits,
};

/// How a table says that there is no value.
const NONE: &str = "none";

#[derive(Clone, Copy, Debug)]
pub(crate) enum Stated {
    Count(usize),
    Bytes(usize),
    Time(Duration),
    None,
}

/// A row of a table in a page, for one of the methods that its first cell names.
#[derive(Debug)]
struct Stands {
    /// What the second cell says of this method.
    value: String,
    cells: Vec<String>,
}

pub(crate) fn page(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs/src/content/docs")
        .join(name);
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

pub(crate) fn write(value: Stated) -> String {
    match value {
        Stated::Count(usize::MAX) | Stated::None => NONE.to_owned(),
        Stated::Count(number) => with_commas(number),
        Stated::Bytes(bytes) => {
            // The most that 32 bits can say is one less than 4 GiB.
            let bytes = bytes as u64 + u64::from(bytes == u32::MAX as usize);
            let units = [(30, "GiB"), (20, "MiB"), (10, "KiB")];
            let (bits, unit) = units
                .into_iter()
                .find(|(bits, _)| bytes % (1 << bits) == 0)
                .expect("a size in whole KiB");
            format!("{} {unit}", bytes >> bits)
        }
        Stated::Time(time) => format!("{} seconds", time.as_secs()),
    }
}

/// The table of a page that has a row for this method, by the methods.
fn table(of: &str, method: &str) -> BTreeMap<String, Stands> {
    let mut tables = vec![BTreeMap::new()];
    for line in page(of).lines() {
        if !line.starts_with('|') {
            tables.push(BTreeMap::new());
            continue;
        }
        let cells: Vec<String> = line
            .trim_matches('|')
            .split(" | ")
            .map(|cell| cell.trim().to_owned())
            .collect();
        let names: Vec<&str> = cells[0].split('`').skip(1).step_by(2).collect();
        let alike = cells[1].replace(" each", "");
        let values: Vec<&str> = if alike == cells[1] {
            cells[1].split(", ").collect()
        } else {
            vec![&alike; names.len()]
        };
        if names.is_empty() {
            continue;
        }
        let table = tables.last_mut().expect("there is one");
        for (at, name) in names.into_iter().enumerate() {
            let row = Stands {
                value: values.get(at).copied().unwrap_or_default().to_owned(),
                cells: cells.clone(),
            };
            let other = table.insert(name.to_owned(), row);
            assert!(other.is_none(), "{of}: {name} has two rows");
        }
    }
    tables
        .into_iter()
        .find(|table| table.contains_key(method))
        .unwrap_or_else(|| panic!("{of} has no row for {method}"))
}

fn with_commas(number: usize) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// The table that has the first of these methods has all of them, with these defaults, and
/// no others.
pub(crate) fn assert_table(of: &str, methods: &[(&str, Stated)]) {
    let table = table(of, methods[0].0);
    let stated: BTreeMap<&str, &str> = table
        .iter()
        .map(|(name, row)| (name.as_str(), row.value.as_str()))
        .collect();
    let written = methods.iter().map(|(name, value)| (*name, write(*value)));
    let written: BTreeMap<&str, String> = written.collect();
    let code = written.iter().map(|(name, value)| (*name, value.as_str()));
    assert_eq!(stated, code.collect(), "{of}");
}

/// The page says this, with the value in the place of `{}`.
pub(crate) fn assert_says(of: &str, value: Stated, text: &str) {
    let text = text.replace("{}", &write(value));
    assert!(page(of).contains(&text), "{of} does not say: {text}");
}

/// A row of `limit_table`.
struct Row {
    setter: &'static str,
    default: Stated,
    safe: Stated,
    codes: Vec<ErrorCode>,
}

fn row(setter: &'static str, [default, safe]: [Option<usize>; 2], codes: Vec<ErrorCode>) -> Row {
    let stated = |value| match value {
        None => Stated::None,
        Some(value) if setter.ends_with("_bytes") => Stated::Bytes(value),
        Some(value) => Stated::Count(value),
    };
    Row {
        setter,
        default: stated(default),
        safe: stated(safe),
        codes,
    }
}

macro_rules! rows {
    (
        refused $({
            $(#[$kind_doc:meta])*
            $kind:ident = $wire:literal => $($code:ident),+;
            $shape:ident $field:ident = $default:expr, safe $safe:expr
                $(, most $most:path)? $(, cut $cut:path)?;
            $(#[$doc:meta])*
            fn $setter:ident($arg:ident);
        })*
        of_a_value $({
            [$(#[$cfg:meta])*]
            $(#[$value_doc:meta])*
            $value:ident = $value_default:expr, safe $value_safe:expr;
            $(#[$value_setter_doc:meta])*
            fn $value_setter:ident($value_arg:ident);
        })*
        setting $({
            $(#[$own_doc:meta])*
            $own:ident: $own_type:ty = $own_default:expr;
            $(#[$own_setter_doc:meta])*
            fn $own_setter:ident($own_arg:ident);
        })*
        of_a_directive $({
            [$(#[$part_cfg:meta])*]
            $(#[$part_doc:meta])*
            $part:ident = $part_default:expr, safe $part_safe:expr;
            $(#[$part_setter_doc:meta])*
            fn $part_setter:ident($part_arg:ident);
        })*
        unreported $({
            $(#[$total_doc:meta])*
            $total:ident = $total_default:expr, safe $total_safe:expr => $total_code:ident;
            $(#[$total_setter_doc:meta])*
            fn $total_setter:ident($total_arg:ident);
        })*
        fixed $($fixed:tt)*
    ) => {
        fn rows() -> Vec<Row> {
            let both = [Limits::DEFAULT, Limits::SAFE_MAX];
            vec![
                $(row(
                    stringify!($setter),
                    both.map(|of| limit_shape!(get $shape of.$field)),
                    vec![$(ErrorCode::$code),+],
                ),)*
                $(
                    $(#[$cfg])*
                    row(
                        stringify!($value_setter),
                        both.map(|of| Some(of.input.$value as usize)),
                        vec![ErrorCode::BadUserInput],
                    ),
                )*
                $(row(
                    stringify!($own_setter),
                    both.map(|of| Some(of.$own)),
                    vec![],
                ),)*
                $(
                    $(#[$part_cfg])*
                    row(
                        stringify!($part_setter),
                        both.map(|of| Some(of.$part).filter(|most| *most != usize::MAX)),
                        vec![ErrorCode::BadUserInput],
                    ),
                )*
                $(row(
                    stringify!($total_setter),
                    both.map(|of| Some(of.$total)),
                    vec![ErrorCode::$total_code],
                ),)*
            ]
        }
    };
}

limit_table!(rows);

#[test]
fn the_table_of_limits_is_that_of_the_code() {
    let mut table = table("limits.md", "limit_depth");
    for row in rows() {
        let name = row.setter;
        let cells = table
            .remove(name)
            .unwrap_or_else(|| panic!("limits.md has no row for {name}"))
            .cells;
        assert_eq!(cells[1], write(row.default), "{name}");
        assert_eq!(cells[2], write(row.safe), "{name}");
        let codes: Vec<String> = row
            .codes
            .iter()
            .map(|code| format!("`{}`", code.as_str()))
            .collect();
        let first = codes.first().map_or(NONE, String::as_str);
        assert_eq!(cells[3], first, "{name}");
        for code in codes.iter().skip(1) {
            assert!(cells[4].contains(code), "{name}: {code}");
        }
    }
    if cfg!(not(feature = "big-numbers")) {
        table.remove("limit_big_number_digits");
    }
    if cfg!(not(feature = "incremental-delivery")) {
        table.remove("limit_label_bytes");
    }
    assert!(table.is_empty(), "no limit is {table:?}");
}

/// The most that a schema can say for a limit is in the error for one that says more.
fn most(limits: Limits, of: LimitKind) -> Stated {
    match limits.check_nesting() {
        Err(SchemaError::LimitTooLarge { limit, most, .. }) if limit == of => Stated::Count(most),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_text_about_limits_has_the_numbers_of_the_code() {
    let limits = Limits::DEFAULT;
    let recursive = Limits {
        recursive_depth: usize::MAX,
        ..limits
    };
    let nested = Limits {
        nested_selections: usize::MAX,
        ..limits
    };
    let text = if crate::parser::STACK_GROWS {
        "at most, or {} [with `grow-stack`]"
    } else {
        "It can be {} at most, or"
    };
    let waiting = Stated::Count(limits.waiting);
    let decoded = Stated::Bytes(limits.input.bytes as usize);
    for (page, value, text) in [
        (
            "limits.md",
            most(recursive, LimitKind::RecursiveDepth),
            text,
        ),
        ("limits.md", most(nested, LimitKind::NestedSelections), text),
        (
            "limits.md",
            Stated::Bytes(limits.held),
            "the objects among them take {}.",
        ),
        (
            "limits.md",
            Stated::Count(limits.looked_at as usize),
            "after the first {} of a request",
        ),
        ("websockets.md", waiting, "{} by default, is for the fields"),
        (
            "websockets.md",
            Stated::Bytes(limits.held),
            "The {} that waiting objects",
        ),
        (
            "websockets.md",
            Stated::Bytes(limits.response_bytes),
            "{} by default, is for their responses",
        ),
        ("dataloader.md", waiting, "while {} fields and items wait"),
        ("custom_scalars.md", decoded, "It may stand for {},"),
        ("scalars.md", decoded, "stands for at most {}:"),
    ] {
        assert_says(page, value, text);
    }
}
