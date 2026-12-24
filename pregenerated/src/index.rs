use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::SystemTime,
};

use graphql_turbo_pregenerated_core::{OUTPUT_DIR, SectionHeader, VERSION, parse_file};

/// The generated files of one crate.
pub struct Index {
    files: Vec<File>,
    sections: HashMap<String, (usize, SectionHeader, std::ops::Range<usize>)>,
    /// Written by another version of the tool.
    outdated: Option<(PathBuf, String)>,
    stamp: Stamp,
}

struct File {
    path: PathBuf,
    text: String,
}

/// Changes when the generated files do.
type Stamp = Vec<(PathBuf, u64, Option<SystemTime>)>;

/// The generated output for one use of a macro.
pub struct Found {
    pub code: String,
    pub crate_path: String,
    /// The file it comes from, if the compiler has not been told of it yet.
    pub track: Option<PathBuf>,
}

pub enum Lookup {
    Found(Found),
    Missing,
    /// Missing, and this file is from this other version.
    Outdated(PathBuf, String),
}

#[derive(Default)]
struct State {
    /// One compiler process compiles one crate, but an editor's macro server
    /// serves all of them.
    crates: HashMap<PathBuf, Arc<Index>>,
    tracked: HashSet<PathBuf>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Finds the output with this fingerprint among the generated files of the
/// crate in `manifest_dir`.
pub fn lookup(manifest_dir: &Path, fingerprint: &str) -> io::Result<Lookup> {
    let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let state = state.get_or_insert_default();
    let dir = manifest_dir.join(OUTPUT_DIR);

    let index = match state.crates.get(manifest_dir) {
        Some(index) if index.sections.contains_key(fingerprint) || index.stamp == stamp(&dir)? => {
            Arc::clone(index)
        }
        _ => {
            let index = Arc::new(Index::load(&dir)?);
            state
                .crates
                .insert(manifest_dir.to_owned(), Arc::clone(&index));
            index
        }
    };

    let Some((file, header, range)) = index.sections.get(fingerprint) else {
        return Ok(match &index.outdated {
            Some((path, version)) => Lookup::Outdated(path.clone(), version.clone()),
            None => Lookup::Missing,
        });
    };
    let Some(file) = index.files.get(*file) else {
        return Ok(Lookup::Missing);
    };
    Ok(Lookup::Found(Found {
        code: file.text.get(range.clone()).unwrap_or_default().to_owned(),
        crate_path: header.crate_path.clone(),
        track: state
            .tracked
            .insert(file.path.clone())
            .then(|| file.path.clone()),
    }))
}

impl Index {
    fn load(dir: &Path) -> io::Result<Self> {
        let stamp = stamp(dir)?;
        let mut index = Index {
            files: Vec::new(),
            sections: HashMap::new(),
            outdated: None,
            stamp,
        };
        for (path, ..) in &index.stamp {
            let text = fs::read_to_string(path)?;
            let Some(parsed) = parse_file(&text) else {
                continue;
            };
            if parsed.version != VERSION {
                index.outdated = Some((path.clone(), parsed.version));
                continue;
            }
            for (header, range) in parsed.sections {
                index.sections.insert(
                    header.fingerprint.clone(),
                    (index.files.len(), header, range),
                );
            }
            index.files.push(File {
                path: path.clone(),
                text,
            });
        }
        Ok(index)
    }
}

fn stamp(dir: &Path) -> io::Result<Stamp> {
    let mut stamp = Vec::new();
    let mut dirs = vec![dir.to_owned()];
    while let Some(dir) = dirs.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let metadata = entry.metadata()?;
                stamp.push((path, metadata.len(), metadata.modified().ok()));
            }
        }
    }
    stamp.sort();
    Ok(stamp)
}
