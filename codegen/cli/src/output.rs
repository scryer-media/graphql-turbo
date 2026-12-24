use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

use async_graphql_pregenerated_core::{OUTPUT_DIR, parse_file};

use crate::{Error, Options, scan::rust_files};

/// Where the output for a source file goes, relative to the crate.
pub fn output_path(source: &Path) -> PathBuf {
    Path::new(OUTPUT_DIR).join(source)
}

/// The text of a generated file, or `None` if there is no file.
pub fn read(options: &Options, path: &Path) -> Result<Option<String>, Error> {
    match fs::read_to_string(options.crate_dir.join(path)) {
        Ok(text) => Ok(Some(text.replace("\r\n", "\n"))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(Error::Io {
            path: path.to_owned(),
            source,
        }),
    }
}

/// The files the tool wrote for sources in these roots that are not in `used`.
pub fn unused_files(options: &Options, used: &BTreeSet<PathBuf>) -> Result<Vec<PathBuf>, Error> {
    let mut files = Vec::new();
    for root in &options.roots {
        let dir = output_path(root);
        if options.crate_dir.join(&dir).exists() {
            rust_files(&options.crate_dir, &dir, &mut files)?;
        }
    }
    files.sort();
    files.dedup();
    let mut unused = Vec::new();
    for path in files {
        if !used.contains(&path)
            && read(options, &path)?.is_some_and(|text| parse_file(&text).is_some())
        {
            unused.push(path);
        }
    }
    Ok(unused)
}
