use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use graphql_turbo_generator::{Expansion, expand};
use graphql_turbo_pregenerated_core::{
    Section, SectionHeader, fingerprint, parse_file, render_file, rewrite_item, tokens::flatten,
};
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use quote::{ToTokens, quote};

use crate::{
    Error, Options, Report,
    check::forms,
    output::{output_path, read, unused_files},
    scan::{MacroUse, SourceFile, scan},
};

/// Generates the files, writes the ones that changed and removes the ones that
/// are not needed any more.
///
/// Nothing is written if there is an error in any of them, and a file that the
/// tool did not write is never touched.
pub fn generate(options: &Options) -> Result<Report, Error> {
    let (report, files) = plan(options)?;
    for path in &report.changed {
        let Some(text) = files.get(path) else {
            continue;
        };
        write(&options.crate_dir.join(path), text)?;
    }
    for path in &report.removed {
        fs::remove_file(options.crate_dir.join(path)).map_err(|source| Error::Io {
            path: path.clone(),
            source,
        })?;
    }
    Ok(report)
}

/// Generates the files and compares them with the ones that are there.
pub fn verify(options: &Options) -> Result<Report, Error> {
    Ok(plan(options)?.0)
}

fn plan(options: &Options) -> Result<(Report, BTreeMap<PathBuf, String>), Error> {
    let crate_path = syn::parse_str::<syn::Path>(&options.crate_path)
        .map_err(|_| Error::CratePath(options.crate_path.clone()))?;
    let (sources, warnings) = scan(&options.crate_dir, &options.roots)?;
    let mut report = Report {
        warnings,
        ..Report::default()
    };
    let mut files = BTreeMap::new();
    for source in &sources {
        report.items += source.uses.len();
        let mut sections = Vec::new();
        let mut seen = BTreeSet::new();
        for item in &source.uses {
            let forms = forms(source, item)?;
            let is_only_form = forms.len() == 1;
            for form in forms {
                let fingerprint = fingerprint(item.kind, item.args.clone(), form.clone());
                if seen.insert(fingerprint.clone()) {
                    sections.push(section(
                        source,
                        item,
                        form,
                        fingerprint,
                        &crate_path,
                        is_only_form,
                    )?);
                }
            }
        }
        files.insert(output_path(&source.path), render_file(&sections));
    }

    for (path, text) in &files {
        match read(options, path)? {
            Some(current) if parse_file(&current).is_none() => {
                return Err(Error::NotGenerated(path.clone()));
            }
            Some(current) if current == *text => {}
            _ => report.changed.push(path.clone()),
        }
    }
    report.removed = unused_files(options, &files.keys().cloned().collect())?;
    Ok((report, files))
}

fn section(
    source: &SourceFile,
    item: &MacroUse,
    form: TokenStream,
    fingerprint: String,
    default_path: &syn::Path,
    is_only_form: bool,
) -> Result<Section, Error> {
    let error = |message: String| Error::Source {
        path: source.path.clone(),
        line: item.line,
        message: format!("`{}`: {message}", item.name),
    };
    let crate_path = crate_path(item, &form, default_path);

    let code = match expand(item.kind, item.args.clone(), form.clone(), || {
        default_path.clone()
    }) {
        Ok(expansion) => {
            let rewritten = rewrite_item(item.kind, &crate_path, form);
            let expected = expansion.item.to_token_stream();
            if !same_tokens(&rewritten, &expected) {
                return Err(error(
                    "the `impl` block is written in a way that is not supported ahead of time"
                        .to_owned(),
                ));
            }
            added_code(expansion)
        }
        // An item may be wrong only when some of its fields are configured
        // out. The macro reports it in that configuration alone.
        Err(errors) if !is_only_form => errors,
        Err(errors) => return Err(error(messages(errors))),
    };
    let file = syn::parse2::<syn::File>(code).map_err(|err| error(err.to_string()))?;

    Ok(Section {
        header: SectionHeader {
            kind: item.kind,
            item: item.name.clone(),
            fingerprint,
            crate_path: crate_path
                .to_string()
                .split_whitespace()
                .collect::<String>(),
        },
        code: prettyplease::unparse(&file),
    })
}

/// The macro's output without the user's own item. The methods it added go
/// into an `impl` block of their own.
fn added_code(expansion: Expansion) -> TokenStream {
    let Expansion {
        item,
        added_items,
        generated,
    } = expansion;
    let methods = item.filter(|_| !added_items.is_empty()).map(|item| {
        let (generics, _, where_clause) = item.generics.split_for_impl();
        let self_ty = &item.self_ty;
        quote!(impl #generics #self_ty #where_clause { #(#added_items)* })
    });
    quote!(#methods #generated)
}

/// The path the generated code uses, which an item can set.
fn crate_path(item: &MacroUse, form: &TokenStream, default_path: &syn::Path) -> TokenStream {
    // The generator is the one that knows how to read the options. It asks for
    // the path only if they have none.
    let mut options = flatten(item.args.clone());
    let form = flatten(form.clone());
    let attributes = graphql_turbo_pregenerated_core::tokens::attributes_len(&form);
    for at in (0..attributes).step_by(2) {
        if let Some(content) = graphql_turbo_pregenerated_core::tokens::attribute_at(&form, at)
            && graphql_turbo_pregenerated_core::tokens::attribute_is(content, "graphql")
            && let Some(TokenTree::Group(group)) = flatten(content.stream()).get(1)
            && group.delimiter() == Delimiter::Parenthesis
        {
            options.extend(flatten(group.stream()));
            options.push(TokenTree::Punct(proc_macro2::Punct::new(
                ',',
                proc_macro2::Spacing::Alone,
            )));
        }
    }
    for option in graphql_turbo_pregenerated_core::tokens::split_commas(&options) {
        match option {
            [TokenTree::Ident(name)] if name == "internal" => return quote!(crate),
            [TokenTree::Ident(name), _, value @ ..] if name == "crate_path" => {
                let value: TokenStream = value.iter().cloned().collect();
                return match syn::parse2::<syn::LitStr>(value.clone()) {
                    Ok(text) => text
                        .parse::<syn::Path>()
                        .map(|path| path.to_token_stream())
                        .unwrap_or_default(),
                    Err(_) => value,
                };
            }
            _ => {}
        }
    }
    default_path.to_token_stream()
}

fn messages(errors: TokenStream) -> String {
    let mut messages = Vec::new();
    fn collect(tokens: TokenStream, messages: &mut Vec<String>) {
        for token in tokens {
            match token {
                TokenTree::Group(group) => collect(group.stream(), messages),
                TokenTree::Literal(literal) => {
                    if let Ok(text) = syn::parse_str::<syn::LitStr>(&literal.to_string()) {
                        messages.push(text.value());
                    }
                }
                TokenTree::Ident(_) | TokenTree::Punct(_) => {}
            }
        }
    }
    collect(errors, &mut messages);
    messages.join("; ")
}

/// Whether two streams are the same but for spacing.
fn same_tokens(a: &TokenStream, b: &TokenStream) -> bool {
    let (a, b) = (flatten(a.clone()), flatten(b.clone()));
    a.len() == b.len()
        && a.iter().zip(&b).all(|pair| match pair {
            (TokenTree::Group(a), TokenTree::Group(b)) => {
                a.delimiter() == b.delimiter() && same_tokens(&a.stream(), &b.stream())
            }
            (TokenTree::Punct(a), TokenTree::Punct(b)) => a.as_char() == b.as_char(),
            (a, b) => a.to_string() == b.to_string(),
        })
}

/// Writes the file in one step, so that an interrupted run leaves the old one.
fn write(path: &Path, text: &str) -> Result<(), Error> {
    let error = |source| Error::Io {
        path: path.to_owned(),
        source,
    };
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(error)?;
    }
    let partial = path.with_extension("rs.partial");
    fs::write(&partial, text).map_err(error)?;
    fs::rename(&partial, path).map_err(error)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn formatted(tokens: TokenStream) -> syn::File {
        syn::parse2(tokens).unwrap()
    }

    /// The item as the light macro leaves it, followed by the generated code,
    /// is what the compiling macro expands to.
    #[test]
    fn the_output_is_what_the_macro_expands_to() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let default_path: syn::Path = syn::parse_quote!(::graphql_turbo);
        let mut with_added_items = 0;
        let mut items = 0;
        for dir in [".", "extras", "tests/pregenerated"] {
            let (sources, _) = scan(&root.join(dir), &["src".into()]).unwrap();
            for source in &sources {
                for item in &source.uses {
                    for form in forms(source, item).unwrap() {
                        let from_macro = expand(item.kind, item.args.clone(), form.clone(), || {
                            default_path.clone()
                        })
                        .map_or_else(|errors| errors, Expansion::into_tokens);
                        let section = section(
                            source,
                            item,
                            form.clone(),
                            String::new(),
                            &default_path,
                            false,
                        )
                        .unwrap();
                        let crate_path = section.header.crate_path.parse().unwrap();
                        let mut from_tool = rewrite_item(item.kind, &crate_path, form);
                        from_tool.extend(section.code.parse::<TokenStream>().unwrap());

                        let from_macro = formatted(from_macro);
                        let mut from_tool = formatted(from_tool);
                        // Methods the macro adds are in a second `impl` block.
                        if let [syn::Item::Impl(first), syn::Item::Impl(second), ..] =
                            from_tool.items.as_mut_slice()
                            && first.trait_.is_none()
                            && second.trait_.is_none()
                        {
                            first.items.append(&mut second.items);
                            from_tool.items.remove(1);
                            with_added_items += 1;
                        }
                        assert_eq!(
                            prettyplease::unparse(&from_tool),
                            prettyplease::unparse(&from_macro),
                            "{}:{}",
                            source.path.display(),
                            item.line
                        );
                        items += 1;
                    }
                }
            }
        }
        assert!(items > 100);
        assert!(with_added_items > 0);
    }
}
