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

/// How the pages of a language write a number.
#[derive(Debug)]
pub(crate) struct Language {
    folder: &'static str,
    none: &'static str,
    /// Between two in one cell of a table.
    and: &'static str,
    each: &'static str,
    seconds: &'static str,
}

pub(crate) const LANGUAGES: [Language; 2] = [
    Language {
        folder: "",
        none: "none",
        and: ", ",
        each: " each",
        seconds: "seconds",
    },
    Language {
        folder: "zh-cn/",
        none: "无",
        and: "、",
        each: "各 ",
        seconds: "秒",
    },
];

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

impl Language {
    pub(crate) fn page(&self, name: &str) -> String {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("docs/src/content/docs")
            .join(self.folder)
            .join(name);
        fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
    }

    pub(crate) fn write(&self, value: Stated) -> String {
        match value {
            Stated::Count(usize::MAX) | Stated::None => self.none.to_owned(),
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
            Stated::Time(time) => format!("{} {}", time.as_secs(), self.seconds),
        }
    }

    /// The table of a page that has a row for this method, by the methods.
    fn table(&self, page: &str, method: &str) -> BTreeMap<String, Stands> {
        let mut tables = vec![BTreeMap::new()];
        for line in self.page(page).lines() {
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
            let alike = cells[1].replace(self.each, "");
            let values: Vec<&str> = if alike == cells[1] {
                cells[1].split(self.and).collect()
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
                assert!(other.is_none(), "{self:?} {name} has two rows");
            }
        }
        tables
            .into_iter()
            .find(|table| table.contains_key(method))
            .unwrap_or_else(|| panic!("{self:?} {page} has no row for {method}"))
    }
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
pub(crate) fn assert_table(page: &str, methods: &[(&str, Stated)]) {
    for language in &LANGUAGES {
        let table = language.table(page, methods[0].0);
        let stated: BTreeMap<&str, &str> = table
            .iter()
            .map(|(name, row)| (name.as_str(), row.value.as_str()))
            .collect();
        let written = methods
            .iter()
            .map(|(name, value)| (*name, language.write(*value)));
        let written: BTreeMap<&str, String> = written.collect();
        let code = written.iter().map(|(name, value)| (*name, value.as_str()));
        assert_eq!(stated, code.collect(), "{language:?} {page}");
    }
}

/// The page says this in both languages, with the value in the place of `{}`.
pub(crate) fn assert_says(page: &str, value: Stated, texts: [&str; 2]) {
    for (language, text) in LANGUAGES.iter().zip(texts) {
        let text = text.replace("{}", &language.write(value));
        assert!(
            language.page(page).contains(&text),
            "{language:?} {page} does not say: {text}"
        );
    }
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
            ]
        }
    };
}

limit_table!(rows);

#[test]
fn the_table_of_limits_is_that_of_the_code() {
    for language in &LANGUAGES {
        let mut table = language.table("limits.md", "limit_depth");
        for row in rows() {
            let name = row.setter;
            let cells = table
                .remove(name)
                .unwrap_or_else(|| panic!("{language:?} has no row for {name}"))
                .cells;
            assert_eq!(cells[1], language.write(row.default), "{language:?} {name}");
            assert_eq!(cells[2], language.write(row.safe), "{language:?} {name}");
            let codes: Vec<String> = row
                .codes
                .iter()
                .map(|code| format!("`{}`", code.as_str()))
                .collect();
            let first = codes.first().map_or(language.none, String::as_str);
            assert_eq!(cells[3], first, "{language:?} {name}");
            for code in codes.iter().skip(1) {
                assert!(cells[4].contains(code), "{language:?} {name}: {code}");
            }
        }
        if cfg!(not(feature = "big-numbers")) {
            table.remove("limit_big_number_digits");
        }
        if cfg!(not(feature = "incremental-delivery")) {
            table.remove("limit_label_bytes");
        }
        assert!(table.is_empty(), "{language:?}: no limit is {table:?}");
    }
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
    let texts = if crate::parser::STACK_GROWS {
        [
            "at most, or {} [with `grow-stack`]",
            "(#更深的请求) 时为 {}。",
        ]
    } else {
        ["It can be {} at most, or", "最大为 {}，[启用"]
    };
    let waiting = Stated::Count(limits.waiting);
    let decoded = Stated::Bytes(limits.input.bytes as usize);
    for (page, value, texts) in [
        (
            "limits.md",
            most(recursive, LimitKind::RecursiveDepth),
            texts,
        ),
        (
            "limits.md",
            most(nested, LimitKind::NestedSelections),
            texts,
        ),
        (
            "limits.md",
            Stated::Bytes(limits.held),
            [
                "the objects among them take {}.",
                "其中的对象共占用 {} 内存",
            ],
        ),
        (
            "limits.md",
            Stated::Count(limits.looked_at as usize),
            ["after the first {} of a request", "一个请求的前 {} 个不计"],
        ),
        (
            "websockets.md",
            waiting,
            [
                "{} by default, is for the fields",
                "默认 {}，限制所有操作中",
            ],
        ),
        (
            "websockets.md",
            Stated::Bytes(limits.held),
            ["The {} that waiting objects", "可占用的 {} 内存"],
        ),
        (
            "websockets.md",
            Stated::Bytes(limits.response_bytes),
            [
                "{} by default, is for their responses",
                "默认 {}，限制所有未完成响应",
            ],
        ),
        (
            "dataloader.md",
            waiting,
            [
                "while {} fields and items wait",
                "有 {} 个字段和列表项在等待",
            ],
        ),
        (
            "custom_scalars.md",
            decoded,
            ["It may stand for {},", "解码后最多 {}，"],
        ),
        (
            "scalars.md",
            decoded,
            ["stands for at most {}:", "解码后最多 {}："],
        ),
    ] {
        assert_says(page, value, texts);
    }
}
