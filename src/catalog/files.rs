//! Read-only access to bounded catalog documents below a caller-selected
//! directory. Each descent admits a single name and refuses symlinks.

use super::Value;
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read},
    path::{Component, Path},
};

const FILE_BYTES: usize = 2 * 1024 * 1024;
const TREE_BYTES: usize = 16 * 1024 * 1024;
const TREE_ENTRIES: usize = 2048;
const TREE_DEPTH: usize = 8;

/// A directory pinned for the duration of the read. Unix opens children
/// relative to its descriptor; Windows holds non-delete-sharing handles
/// on the path and refuses junctions and other reparse points.
pub struct CatalogDirectory(platform::Directory);

fn single_name(name: &OsStr) -> bool {
    matches!(Path::new(name).components().next(), Some(Component::Normal(n)) if n == name)
}

impl CatalogDirectory {
    /// Pin the given home. Its ancestors are supplied by the caller; the
    /// root itself and every entry below it must not be symbolic links.
    pub fn open(home: &Path) -> Option<Self> {
        platform::Directory::open(home).ok().map(Self)
    }

    pub fn child(&self, name: impl AsRef<OsStr>) -> Option<Self> {
        let name = name.as_ref();
        if !single_name(name) {
            return None;
        }
        self.0.child(name).ok().map(Self)
    }

    /// Read one ordinary JSON file. Missing, oversized or malformed
    /// documents produce no evidence.
    pub fn read_json(&self, name: impl AsRef<OsStr>) -> Option<Value> {
        let mut remaining = FILE_BYTES;
        self.document(name.as_ref(), &mut remaining)
    }

    fn document(&self, name: &OsStr, remaining: &mut usize) -> Option<Value> {
        if !single_name(name) {
            return None;
        }
        let file = self.0.file(name).ok()?;
        let meta = file.metadata().ok()?;
        let limit = FILE_BYTES.min(*remaining);
        if !meta.is_file() || meta.len() > limit as u64 {
            return None;
        }
        let mut bytes = Vec::new();
        let read = file.take(limit as u64 + 1).read_to_end(&mut bytes);
        *remaining = remaining.saturating_sub(bytes.len());
        read.ok()?;
        if bytes.len() > limit {
            return None;
        }
        serde_json::from_slice(&bytes).ok()
    }

    /// Visit cache documents in a bounded tree (8 directory levels below
    /// this root, 2048 entries, 2 MiB per file and 16 MiB total reads).
    pub fn visit_json(&self, mut visit: impl FnMut(Value)) {
        let (mut entries, mut bytes) = (TREE_ENTRIES, TREE_BYTES);
        self.walk(TREE_DEPTH, &mut entries, &mut bytes, &mut visit);
    }

    fn walk(
        &self,
        depth: usize,
        entries: &mut usize,
        bytes: &mut usize,
        visit: &mut impl FnMut(Value),
    ) {
        let Ok(names) = self.0.names(*entries) else {
            return;
        };
        *entries -= names.len();
        for name in names {
            if *bytes == 0 {
                break;
            }
            if Path::new(&name).extension() == Some(OsStr::new("json")) {
                if let Some(doc) = self.document(&name, bytes) {
                    visit(doc);
                    continue;
                }
            }
            if depth > 0 && *entries > 0 {
                if let Some(dir) = self.child(&name) {
                    dir.walk(depth - 1, entries, bytes, visit);
                }
            }
        }
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use rustix::fs::{open, openat, statat, AtFlags, Dir, FileType, Mode, OFlags};
    use std::os::unix::ffi::OsStrExt;

    pub(super) struct Directory(File);
    const FLAGS: OFlags = OFlags::RDONLY
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC)
        .union(OFlags::NONBLOCK);

    impl Directory {
        pub fn open(home: &Path) -> io::Result<Self> {
            Ok(Self(
                open(home, FLAGS | OFlags::DIRECTORY, Mode::empty())?.into(),
            ))
        }
        pub fn child(&self, name: &OsStr) -> io::Result<Self> {
            Ok(Self(
                openat(&self.0, name, FLAGS | OFlags::DIRECTORY, Mode::empty())?.into(),
            ))
        }
        pub fn file(&self, name: &OsStr) -> io::Result<File> {
            if FileType::from_raw_mode(statat(&self.0, name, AtFlags::SYMLINK_NOFOLLOW)?.st_mode)
                != FileType::RegularFile
            {
                return Err(io::Error::other("not a catalog document"));
            }
            Ok(openat(&self.0, name, FLAGS, Mode::empty())?.into())
        }
        pub fn names(&self, max: usize) -> io::Result<Vec<OsString>> {
            let mut names = Vec::new();
            for entry in Dir::read_from(&self.0)? {
                let entry = entry?;
                let name = OsStr::from_bytes(entry.file_name().to_bytes());
                if !single_name(name) {
                    continue;
                }
                names.push(name.to_owned());
                if names.len() == max {
                    break;
                }
            }
            names.sort_unstable();
            Ok(names)
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        fs::OpenOptions,
        os::windows::fs::{MetadataExt, OpenOptionsExt},
        path::PathBuf,
        sync::Arc,
    };

    pub(super) struct Directory {
        path: PathBuf,
        // All ancestor handles stay pinned even when the caller drops a parent.
        _guard: Arc<Guard>,
    }
    struct Guard {
        _handle: File,
        _parent: Option<Arc<Guard>>,
    }

    fn open(path: &Path, directory: bool) -> io::Result<File> {
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const REPARSE_POINT: u32 = 0x400;
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(OPEN_REPARSE_POINT | if directory { BACKUP_SEMANTICS } else { 0 })
            .share_mode(1) // FILE_SHARE_READ, no replacement while in use
            .open(path)?;
        let m = file.metadata()?;
        if m.file_attributes() & REPARSE_POINT != 0
            || !(if directory { m.is_dir() } else { m.is_file() })
        {
            return Err(io::Error::other("not a catalog entry"));
        }
        Ok(file)
    }
    impl Directory {
        pub fn open(path: &Path) -> io::Result<Self> {
            let path = std::path::absolute(path)?;
            Ok(Self {
                _guard: Arc::new(Guard {
                    _handle: open(&path, true)?,
                    _parent: None,
                }),
                path,
            })
        }
        pub fn child(&self, name: &OsStr) -> io::Result<Self> {
            let path = self.path.join(name);
            Ok(Self {
                _guard: Arc::new(Guard {
                    _handle: open(&path, true)?,
                    _parent: Some(self._guard.clone()),
                }),
                path,
            })
        }
        pub fn file(&self, name: &OsStr) -> io::Result<File> {
            open(&self.path.join(name), false)
        }
        pub fn names(&self, max: usize) -> io::Result<Vec<OsString>> {
            let mut names = std::fs::read_dir(&self.path)?
                .take(max)
                .map(|e| e.map(|e| e.file_name()))
                .collect::<io::Result<Vec<_>>>()?;
            names.sort_unstable();
            Ok(names)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_children_require_a_single_normal_component() {
        let home = tempfile::tempdir().unwrap();
        let dir = CatalogDirectory::open(home.path()).unwrap();
        for name in ["", ".", "..", "a/b", "../outside"] {
            assert!(!single_name(name.as_ref()));
            assert!(dir.child(name).is_none());
            assert!(dir.read_json(name).is_none());
        }
    }

    #[cfg(unix)]
    #[test]
    fn replacing_a_directory_with_a_link_does_not_redirect_a_pinned_reader() {
        let home = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("models.json"), "false").unwrap();
        let child = home.path().join("cache");
        std::fs::create_dir(&child).unwrap();
        std::fs::write(child.join("models.json"), "true").unwrap();
        let dir = CatalogDirectory::open(home.path())
            .unwrap()
            .child("cache")
            .unwrap();
        std::fs::rename(&child, home.path().join("old-cache")).unwrap();
        std::os::unix::fs::symlink(outside.path(), &child).unwrap();
        assert_eq!(dir.read_json("models.json"), Some(Value::Bool(true)));
    }
}
