//! Raw external-agent context stores: location and read primitives.
//!
//! A4AA owns only the physical surface — where the agent keeps conversation
//! artifacts, what container kind that location is, deterministic file
//! enumeration, and line/text decoding. Canonical conversation semantics,
//! search, export and edit operators belong to consumers above this base.

use crate::discovery::{expand_template, HostRoots};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// A declared location in an agent's history surface.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryRoot {
    /// Host-rooted path template, typically `{home}`-relative.
    pub path: &'static str,
    /// Stable kind label the descriptor reports
    /// (`"claude-project-transcripts"`, `"codex-session-store"`, …).
    pub kind: &'static str,
    pub store: StoreKind,
}

/// How a history root is physically stored.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StoreKind {
    JsonlFile,
    JsonlDir,
    /// Either one database file or a directory containing database files
    /// (`.db`, `.sqlite`, `.sqlite3`) recursively.
    SqliteDb,
    MarkdownFile,
    Directory,
    Other,
}

/// The raw context surface published by one agent adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ContextSurface {
    pub roots: &'static [HistoryRoot],
}

impl ContextSurface {
    /// Resolve every declared root against one user home without requiring
    /// the path to exist. Standard platform roots (`{xdg_config}`,
    /// `{xdg_data}`, `{appdata}`, …) derive from that home.
    pub fn locate(&self, home: &Path) -> Vec<LocatedHistoryRoot> {
        locate_roots(self.roots, home)
    }

    /// Resolve every declared root against caller-supplied host roots.
    /// Roots whose leading token has no value are omitted rather than
    /// guessed.
    pub fn locate_with_roots(&self, roots: &HostRoots) -> Vec<LocatedHistoryRoot> {
        locate_roots_with_roots(self.roots, roots)
    }

    /// Enumerate files under every declared root. Directory-shaped SQLite
    /// stores contribute database files recursively. Missing stores
    /// enumerate as empty; unreadable stores keep their error next to their
    /// root.
    pub fn enumerate(
        &self,
        home: &Path,
    ) -> Vec<(
        LocatedHistoryRoot,
        Result<Vec<RawContextFile>, ContextReadError>,
    )> {
        enumerate_located(self.locate(home))
    }

    /// Enumerate through caller-supplied host roots.
    pub fn enumerate_with_roots(
        &self,
        roots: &HostRoots,
    ) -> Vec<(
        LocatedHistoryRoot,
        Result<Vec<RawContextFile>, ContextReadError>,
    )> {
        enumerate_located(self.locate_with_roots(roots))
    }

    /// Locate one root by its stable kind label.
    pub fn locate_kind(&self, home: &Path, kind: &str) -> Option<LocatedHistoryRoot> {
        self.locate(home)
            .into_iter()
            .find(|located| located.root.kind == kind)
    }
}

/// A root after host-token expansion.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LocatedHistoryRoot {
    pub root: HistoryRoot,
    pub path: PathBuf,
    pub exists: bool,
}

/// One concrete file inside a raw context store.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RawContextFile {
    pub root: &'static str,
    pub store: StoreKind,
    pub path: PathBuf,
}

impl RawContextFile {
    /// Decode this file through its declared store kind.
    pub fn read(&self) -> Result<RawContextRead, ContextReadError> {
        read_raw_file(self)
    }
}

/// One non-empty JSONL record and its 1-based line number.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JsonlRecord {
    pub line: usize,
    pub value: Value,
}

/// The result of decoding a raw file through its declared store kind.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RawContextRead {
    JsonLines(Vec<JsonlRecord>),
    Text(String),
    /// Bytes or a database container. A4AA exposes the concrete file path;
    /// consumers that understand the container perform structured reads.
    Opaque,
}

/// Read failure categories. Paths remain available as structured fields
/// for a local caller, but display text deliberately does not echo user
/// paths into logs or wire errors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ContextReadError {
    Io { path: PathBuf, kind: ErrorKind },
    InvalidJsonLine { path: PathBuf, line: usize },
    InvalidUtf8 { path: PathBuf },
    UnexpectedStoreShape { path: PathBuf, store: StoreKind },
}

impl std::fmt::Display for ContextReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Io { .. } => "agent_context_read_failed",
            Self::InvalidJsonLine { .. } => "agent_context_jsonl_invalid",
            Self::InvalidUtf8 { .. } => "agent_context_utf8_invalid",
            Self::UnexpectedStoreShape { .. } => "agent_context_store_shape_unexpected",
        })
    }
}

impl std::error::Error for ContextReadError {}

/// Expand a card-declared path template against the standard host roots
/// derived from one home. Templates without a leading root token remain
/// unchanged; this function never discovers a home by itself.
pub fn expand_location(template: &str, home: &Path) -> PathBuf {
    expand_template(template, &HostRoots::from_home(home))
        .unwrap_or_else(|| PathBuf::from(template))
}

/// Expand a template against explicit host roots. `None` means the leading
/// root token has no caller-supplied value; callers must not guess it.
pub fn expand_location_with_roots(template: &str, roots: &HostRoots) -> Option<PathBuf> {
    expand_template(template, roots)
}

/// Resolve declared roots against one user home.
pub fn locate_roots(roots: &[HistoryRoot], home: &Path) -> Vec<LocatedHistoryRoot> {
    locate_roots_with_roots(roots, &HostRoots::from_home(home))
}

/// Resolve declared roots against caller-supplied host roots, omitting
/// locations whose root token is unavailable.
pub fn locate_roots_with_roots(
    roots: &[HistoryRoot],
    host_roots: &HostRoots,
) -> Vec<LocatedHistoryRoot> {
    roots
        .iter()
        .copied()
        .filter_map(|root| {
            let path = expand_location_with_roots(root.path, host_roots)?;
            let exists = path.exists();
            Some(LocatedHistoryRoot { root, path, exists })
        })
        .collect()
}

fn enumerate_located(
    located_roots: Vec<LocatedHistoryRoot>,
) -> Vec<(
    LocatedHistoryRoot,
    Result<Vec<RawContextFile>, ContextReadError>,
)> {
    located_roots
        .into_iter()
        .map(|located| {
            let files = enumerate_located_root(&located);
            (located, files)
        })
        .collect()
}

/// Enumerate regular files under one located root. Missing roots are empty;
/// symlinked entries are not followed, so recursive enumeration cannot
/// cycle through a linked directory.
pub fn enumerate_located_root(
    located: &LocatedHistoryRoot,
) -> Result<Vec<RawContextFile>, ContextReadError> {
    if !located.exists {
        return Ok(Vec::new());
    }
    let root = located.root;
    let base = located.path.clone();
    let mut files = Vec::new();
    let file_root = matches!(root.store, StoreKind::JsonlFile | StoreKind::MarkdownFile);
    if file_root {
        if base.is_file() {
            files.push(RawContextFile {
                root: root.kind,
                store: root.store,
                path: base,
            });
            return Ok(files);
        }
        return Err(ContextReadError::UnexpectedStoreShape {
            path: base,
            store: root.store,
        });
    }
    if root.store == StoreKind::SqliteDb && base.is_file() {
        files.push(RawContextFile {
            root: root.kind,
            store: root.store,
            path: base,
        });
        return Ok(files);
    }
    if !base.is_dir() {
        return Err(ContextReadError::UnexpectedStoreShape {
            path: base,
            store: root.store,
        });
    }
    let mut stack = vec![base];
    while let Some(directory) = stack.pop() {
        let entries = fs::read_dir(&directory).map_err(|error| ContextReadError::Io {
            path: directory.clone(),
            kind: error.kind(),
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| ContextReadError::Io {
                path: directory.clone(),
                kind: error.kind(),
            })?;
            let file_type = entry.file_type().map_err(|error| ContextReadError::Io {
                path: entry.path(),
                kind: error.kind(),
            })?;
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_dir() {
                stack.push(path);
            } else if file_type.is_file() && included_in_store(&path, root.store) {
                files.push(RawContextFile {
                    root: root.kind,
                    store: root.store,
                    path,
                });
            }
        }
    }
    files.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(files)
}

/// Enumerate one unlocated root after expanding it against `home`.
pub fn enumerate_root(
    root: HistoryRoot,
    home: &Path,
) -> Result<Vec<RawContextFile>, ContextReadError> {
    let path = expand_location(root.path, home);
    enumerate_located_root(&LocatedHistoryRoot {
        root,
        exists: path.exists(),
        path,
    })
}

fn included_in_store(path: &Path, store: StoreKind) -> bool {
    match store {
        StoreKind::JsonlDir => path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension == "jsonl" || extension == "ndjson"),
        StoreKind::SqliteDb => path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| matches!(extension, "db" | "sqlite" | "sqlite3")),
        StoreKind::Directory | StoreKind::Other => true,
        StoreKind::JsonlFile | StoreKind::MarkdownFile => false,
    }
}

/// Decode one file according to its declared store kind. SQLite databases
/// and loose directories intentionally remain opaque at this layer.
pub fn read_raw_file(file: &RawContextFile) -> Result<RawContextRead, ContextReadError> {
    match file.store {
        StoreKind::JsonlFile | StoreKind::JsonlDir => {
            read_jsonl_file(&file.path).map(RawContextRead::JsonLines)
        }
        StoreKind::MarkdownFile => read_text_file(&file.path).map(RawContextRead::Text),
        StoreKind::SqliteDb | StoreKind::Directory | StoreKind::Other => Ok(RawContextRead::Opaque),
    }
}

/// Read non-empty JSONL records with their original 1-based line numbers.
pub fn read_jsonl_file(path: &Path) -> Result<Vec<JsonlRecord>, ContextReadError> {
    let text = read_text_file(path)?;
    let mut records = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let value = serde_json::from_str(line).map_err(|_| ContextReadError::InvalidJsonLine {
            path: path.to_path_buf(),
            line: index + 1,
        })?;
        records.push(JsonlRecord {
            line: index + 1,
            value,
        });
    }
    Ok(records)
}

/// Read one UTF-8 text artifact.
pub fn read_text_file(path: &Path) -> Result<String, ContextReadError> {
    let bytes = fs::read(path).map_err(|error| ContextReadError::Io {
        path: path.to_path_buf(),
        kind: error.kind(),
    })?;
    String::from_utf8(bytes).map_err(|_| ContextReadError::InvalidUtf8 {
        path: path.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonl_reads_preserve_line_numbers() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("session.jsonl");
        std::fs::write(&path, "{\"type\":\"user\"}\n\n{\"type\":\"assistant\"}\n").unwrap();
        let records = read_jsonl_file(&path).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].line, 1);
        assert_eq!(records[1].line, 3);
    }

    #[test]
    fn sqlite_roots_accept_a_database_file_or_enumerate_database_files_below_a_directory() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("store");
        std::fs::create_dir_all(root.join("nested")).unwrap();
        std::fs::write(root.join("sessions.db"), b"db").unwrap();
        std::fs::write(root.join("nested/detail.sqlite3"), b"db").unwrap();
        std::fs::write(root.join("ignored.json"), b"{}").unwrap();
        let surface = ContextSurface {
            roots: &[HistoryRoot {
                path: "{home}/store",
                kind: "sqlite-fixture",
                store: StoreKind::SqliteDb,
            }],
        };
        let files = surface.enumerate(directory.path())[0]
            .1
            .as_ref()
            .unwrap()
            .clone();
        assert_eq!(files.len(), 2);
        assert!(files.iter().any(|file| file.path.ends_with("sessions.db")));
        assert!(files
            .iter()
            .any(|file| file.path.ends_with("detail.sqlite3")));
        assert!(files
            .iter()
            .all(|file| file.read().unwrap() == RawContextRead::Opaque));

        let file_root = directory.path().join("single.db");
        std::fs::write(&file_root, b"db").unwrap();
        let files = enumerate_root(
            HistoryRoot {
                path: "{home}/single.db",
                kind: "sqlite-file-fixture",
                store: StoreKind::SqliteDb,
            },
            directory.path(),
        )
        .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, file_root);
    }

    #[test]
    fn file_roots_report_a_directory_shape_instead_of_reading_as_empty() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("history.jsonl");
        std::fs::create_dir(&root).unwrap();
        let error = enumerate_root(
            HistoryRoot {
                path: "{home}/history.jsonl",
                kind: "jsonl-file-fixture",
                store: StoreKind::JsonlFile,
            },
            directory.path(),
        )
        .unwrap_err();
        assert!(matches!(
            error,
            ContextReadError::UnexpectedStoreShape {
                store: StoreKind::JsonlFile,
                ..
            }
        ));
    }

    #[test]
    fn directory_enumeration_is_deterministic_and_kind_scoped() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("transcripts");
        std::fs::create_dir_all(root.join("nested")).unwrap();
        std::fs::write(root.join("b.jsonl"), "{}\n").unwrap();
        std::fs::write(root.join("nested/a.ndjson"), "{}\n").unwrap();
        std::fs::write(root.join("ignored.txt"), "text").unwrap();
        let surface = ContextSurface {
            roots: &[HistoryRoot {
                path: "{home}/transcripts",
                kind: "fixture",
                store: StoreKind::JsonlDir,
            }],
        };
        let files = surface.enumerate(directory.path())[0]
            .1
            .as_ref()
            .unwrap()
            .clone();
        assert_eq!(files.len(), 2);
        assert!(files[0].path.ends_with("b.jsonl"));
        assert!(files[1].path.ends_with("a.ndjson"));
    }
}
