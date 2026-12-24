use std::collections::BTreeSet;

use async_graphql_pregenerated_core::{MacroStyle, VERSION, fingerprint, parse_file};
use proc_macro2::TokenStream;

use crate::{
    Error, Options, Report, cfg,
    output::{output_path, read, unused_files},
    scan::{MacroUse, SourceFile, scan},
};

/// The forms of an item that need output of their own.
pub(crate) fn forms(file: &SourceFile, item: &MacroUse) -> Result<Vec<TokenStream>, Error> {
    if item.kind.style() != MacroStyle::Derive {
        return Ok(vec![item.item.clone()]);
    }
    cfg::variants(&item.item).map_err(|message| Error::Source {
        path: file.path.clone(),
        line: item.line,
        message: format!("`{}` {message}", item.name),
    })
}

/// Finds out whether the generated files are for the current source, without
/// generating anything.
///
/// It compares fingerprints and the version, so it does not see a generated
/// file that was edited by hand.
pub fn check(options: &Options) -> Result<Report, Error> {
    let (files, warnings) = scan(&options.crate_dir, &options.roots)?;
    let mut report = Report {
        warnings,
        ..Report::default()
    };
    let mut used = BTreeSet::new();
    for file in &files {
        report.items += file.uses.len();
        let mut wanted = BTreeSet::new();
        for item in &file.uses {
            for form in forms(file, item)? {
                wanted.insert(fingerprint(item.kind, item.args.clone(), form));
            }
        }
        let path = output_path(&file.path);
        let found = match read(options, &path)? {
            Some(text) => match parse_file(&text) {
                Some(parsed) => Some(parsed),
                None => return Err(Error::NotGenerated(path)),
            },
            None => None,
        };
        let is_current = found.is_some_and(|found| {
            let sections: BTreeSet<_> = found
                .sections
                .into_iter()
                .map(|(header, _)| header.fingerprint)
                .collect();
            found.version == VERSION && sections == wanted
        });
        if !is_current {
            report.changed.push(path.clone());
        }
        used.insert(path);
    }
    report.removed = unused_files(options, &used)?;
    Ok(report)
}
