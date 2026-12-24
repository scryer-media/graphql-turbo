//! Finds the items that use a macro of graphql-turbo in source files.

use std::{
    fs,
    path::{Path, PathBuf},
};

use graphql_turbo_pregenerated_core::{
    MacroKind, MacroStyle,
    tokens::{
        attribute_at, attributes_len, flatten, group_of, is_ident, is_punct, item_len, split_commas,
    },
};
use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};

use crate::Error;

/// A source file with at least one item that uses a macro.
#[derive(Debug)]
pub struct SourceFile {
    /// Relative to the folder of `Cargo.toml`.
    pub path: PathBuf,
    pub uses: Vec<MacroUse>,
}

/// One item with one macro.
#[derive(Debug, Clone)]
pub struct MacroUse {
    pub kind: MacroKind,
    /// The name of the type or function.
    pub name: String,
    pub line: usize,
    /// What is in the parentheses of an attribute macro.
    pub args: TokenStream,
    pub item: TokenStream,
}

/// Something the tool found but cannot generate code for.
#[derive(Debug, PartialEq, Eq)]
pub struct Warning {
    pub path: PathBuf,
    pub line: usize,
    pub message: String,
}

/// Reads the `.rs` files in `roots`, which are relative to `crate_dir`, in a
/// stable order.
pub fn scan(crate_dir: &Path, roots: &[PathBuf]) -> Result<(Vec<SourceFile>, Vec<Warning>), Error> {
    let mut paths = Vec::new();
    for root in roots {
        rust_files(crate_dir, root, &mut paths)?;
    }
    paths.sort();
    paths.dedup();

    let mut files = Vec::new();
    let mut warnings = Vec::new();
    for path in paths {
        let full = crate_dir.join(&path);
        let text = fs::read_to_string(&full).map_err(|source| Error::Io { path: full, source })?;
        // Most files have nothing for us; do not tokenize them.
        if !MacroKind::ALL.iter().any(|kind| text.contains(kind.name())) {
            continue;
        }
        let tokens: TokenStream =
            text.parse()
                .map_err(|err: proc_macro2::LexError| Error::Source {
                    path: path.clone(),
                    line: err.span().start().line,
                    message: err.to_string(),
                })?;
        let mut scanner = Scanner {
            path: &path,
            uses: Vec::new(),
            warnings: &mut warnings,
            in_macro_rules: false,
        };
        scanner.tokens(&flatten(tokens));
        let uses = scanner.uses;
        if !uses.is_empty() {
            files.push(SourceFile { path, uses });
        }
    }
    Ok((files, warnings))
}

/// Collects the `.rs` files under `path`, relative to `base`.
pub fn rust_files(base: &Path, path: &Path, out: &mut Vec<PathBuf>) -> Result<(), Error> {
    let full = base.join(path);
    let error = |source| Error::Io {
        path: full.clone(),
        source,
    };
    if full.is_file() {
        out.push(path.to_owned());
        return Ok(());
    }
    for entry in fs::read_dir(&full).map_err(error)? {
        let entry = entry.map_err(error)?;
        let path = path.join(entry.file_name());
        if entry.file_type().map_err(error)?.is_dir() {
            rust_files(base, &path, out)?;
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

struct Scanner<'a> {
    path: &'a Path,
    uses: Vec<MacroUse>,
    warnings: &'a mut Vec<Warning>,
    in_macro_rules: bool,
}

impl Scanner<'_> {
    fn tokens(&mut self, tokens: &[TokenTree]) {
        let mut at = 0;
        while let Some(token) = tokens.get(at) {
            let rest = tokens.get(at..).unwrap_or_default();
            let attributes = attributes_len(rest);
            if attributes > 0 {
                let len = attributes + item_len(rest.get(attributes..).unwrap_or_default());
                self.item(rest.get(..len).unwrap_or(rest), attributes);
                // Items can be nested in the bodies of functions.
                at += attributes;
                continue;
            }
            if is_ident(Some(token), "macro_rules") && is_punct(tokens.get(at + 1), '!') {
                if let Some(TokenTree::Group(rules)) = tokens.get(at + 3) {
                    let outer = std::mem::replace(&mut self.in_macro_rules, true);
                    self.tokens(&flatten(rules.stream()));
                    self.in_macro_rules = outer;
                }
                at += 4;
                continue;
            }
            if let TokenTree::Group(group) = token {
                self.tokens(&flatten(group.stream()));
            }
            at += 1;
        }
    }

    fn item(&mut self, item: &[TokenTree], attributes: usize) {
        for at in (0..attributes).step_by(2) {
            let Some(content) = attribute_at(item, at) else {
                continue;
            };
            let line = item.get(at).map_or(0, |token| token.span().start().line);
            for (kind, args) in macros_in(content) {
                if self.in_macro_rules {
                    self.warn(
                        line,
                        format!(
                            "`{}` in a `macro_rules!` macro cannot be generated ahead of time",
                            kind.name()
                        ),
                    );
                    continue;
                }
                let item: TokenStream = if kind.style() == MacroStyle::Derive {
                    item.iter().cloned().collect()
                } else {
                    // An attribute macro is not given its own attribute.
                    let mut item = item.to_vec();
                    item.drain(at..at + 2);
                    item.into_iter().collect()
                };
                let name = item_name(&item);
                self.uses.push(MacroUse {
                    kind,
                    name,
                    line,
                    args,
                    item,
                });
            }
            if conditional_macro(content) {
                self.warn(
                    line,
                    "a macro in `cfg_attr` cannot be generated ahead of time".to_owned(),
                );
            }
        }
    }

    fn warn(&mut self, line: usize, message: String) {
        self.warnings.push(Warning {
            path: self.path.to_owned(),
            line,
            message,
        });
    }
}

/// The last name of a path, if the tokens are nothing but a path.
fn path_name(tokens: &[TokenTree]) -> Option<String> {
    let is_path = tokens
        .iter()
        .all(|token| matches!(token, TokenTree::Ident(_)) || is_punct(Some(token), ':'));
    match tokens.last() {
        Some(TokenTree::Ident(name)) if is_path => Some(name.to_string()),
        _ => None,
    }
}

/// The macros of graphql-turbo an attribute applies, with their arguments.
fn macros_in(content: &Group) -> Vec<(MacroKind, TokenStream)> {
    let tokens = flatten(content.stream());
    if is_ident(tokens.first(), "derive") {
        let derives = group_of(tokens.get(1), Delimiter::Parenthesis)
            .map(|derives| flatten(derives.stream()))
            .unwrap_or_default();
        return split_commas(&derives)
            .into_iter()
            .filter_map(path_name)
            .filter_map(|name| MacroKind::from_name(&name))
            .filter(|kind| kind.style() == MacroStyle::Derive)
            .map(|kind| (kind, TokenStream::new()))
            .collect();
    }
    let (path, args) = match tokens.split_last() {
        Some((TokenTree::Group(args), path)) => (path, args.stream()),
        _ => (tokens.as_slice(), TokenStream::new()),
    };
    path_name(path)
        .and_then(|name| MacroKind::from_name(&name))
        .filter(|kind| kind.style() != MacroStyle::Derive)
        .map(|kind| (kind, args))
        .into_iter()
        .collect()
}

/// Whether it is a `cfg_attr` that applies a macro of graphql-turbo.
fn conditional_macro(content: &Group) -> bool {
    let tokens = flatten(content.stream());
    let Some(options) = group_of(tokens.get(1), Delimiter::Parenthesis) else {
        return false;
    };
    if !is_ident(tokens.first(), "cfg_attr") {
        return false;
    }
    let options = flatten(options.stream());
    split_commas(&options).into_iter().skip(1).any(|attribute| {
        let content = Group::new(Delimiter::Bracket, attribute.iter().cloned().collect());
        !macros_in(&content).is_empty()
    })
}

fn item_name(item: &TokenStream) -> String {
    let tokens = flatten(item.clone());
    let tokens = tokens.get(attributes_len(&tokens)..).unwrap_or_default();
    for (at, token) in tokens.iter().enumerate() {
        if ["struct", "enum", "union", "fn"]
            .iter()
            .any(|keyword| is_ident(Some(token), keyword))
        {
            return tokens
                .get(at + 1)
                .map(ToString::to_string)
                .unwrap_or_default();
        }
        if is_ident(Some(token), "impl") {
            return self_type_name(tokens.get(at + 1..).unwrap_or_default());
        }
    }
    "_".to_owned()
}

/// The type an `impl` block is for, without spaces.
fn self_type_name(tokens: &[TokenTree]) -> String {
    let mut angle = graphql_turbo_pregenerated_core::tokens::AngleDepth::default();
    let mut name = String::new();
    let generics = is_punct(tokens.first(), '<');
    let mut in_generics = generics;
    for token in tokens {
        let depth = angle.next(token);
        if in_generics {
            in_generics = depth > 0;
            continue;
        }
        if depth == 0 {
            if is_ident(Some(token), "for") {
                name.clear();
                continue;
            }
            if is_ident(Some(token), "where") || group_of(Some(token), Delimiter::Brace).is_some() {
                break;
            }
        }
        name.extend(token.to_string().split_whitespace());
    }
    if name.is_empty() {
        "_".to_owned()
    } else {
        name
    }
}
