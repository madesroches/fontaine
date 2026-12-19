//! The pre-session file index behind `@` completion.

use std::path::PathBuf;

use ignore::WalkBuilder;

/// Paths the pre-session file index holds before it records that it was cut short.
pub const FILE_INDEX_CAP: usize = 50_000;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileIndex {
    pub paths: Vec<String>,
    /// The directories met before the walk stopped, without a trailing separator. Kept apart
    /// from `paths` so the ledger's file index and its cap count files only.
    pub dirs: Vec<String>,
    pub truncated: bool,
}

impl FileIndex {
    /// The files under `roots` that git would not ignore, up to `cap` of them, and the
    /// directories met before the walk stops.
    pub fn build(roots: &[PathBuf], cap: usize) -> FileIndex {
        let mut index = FileIndex::default();
        for root in roots {
            let walk = WalkBuilder::new(root)
                .hidden(false)
                .git_global(false)
                .require_git(false)
                .filter_entry(|entry| entry.file_name() != ".git")
                .build();
            for entry in walk.flatten() {
                let kind = entry.file_type();
                if kind.is_some_and(|kind| kind.is_dir()) {
                    if entry.depth() > 0 {
                        index.dirs.push(entry.path().to_string_lossy().into_owned());
                    }
                    continue;
                }
                if !kind.is_some_and(|kind| kind.is_file()) {
                    continue;
                }
                if index.paths.len() == cap {
                    index.truncated = true;
                    return index;
                }
                index
                    .paths
                    .push(entry.path().to_string_lossy().into_owned());
            }
        }
        index
    }

    /// What `@` completion offers: the files, then the directories marked with a trailing `/`
    /// on every platform (the string is only matched and inserted, never opened).
    pub fn completion_paths(&self) -> Vec<String> {
        self.paths
            .iter()
            .cloned()
            .chain(self.dirs.iter().map(|dir| format!("{dir}/")))
            .collect()
    }
}
