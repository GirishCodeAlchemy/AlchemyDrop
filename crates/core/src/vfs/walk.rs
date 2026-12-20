//! Deterministic, shareable-only depth-first walker used by ZIP planning and
//! the manifest.
//!
//! Every directory is read lazily (one directory's entries in memory at a
//! time per stack level), filtered with [`is_shareable`](super::is_shareable)
//! and sorted by name (bytewise), so the output order is stable and symlinks,
//! hidden and special files can never appear.

use super::{id_of, is_shareable, names, resolve, EntryKind, Target, VfsError};
use crate::{
    platform::{self, FileId},
    share::Share,
};
use std::{
    fs::Metadata,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// One entry produced by [`Walker`].
#[derive(Debug, Clone)]
pub struct WalkItem {
    /// Virtual path (`Photos/2024/a.jpg`).
    pub vpath: String,
    /// File or directory.
    pub kind: EntryKind,
    /// Size in bytes (0 for directories).
    pub size: u64,
    /// Modification time.
    pub modified: SystemTime,
    /// Modification time in nanoseconds since the epoch.
    pub mtime_ns: u128,
    /// Identity on its device.
    pub id: FileId,
}

struct Node {
    /// Sort key: the vpath component (alias for top-level items).
    name: String,
    path: PathBuf,
    item: WalkItem,
}

/// Pre-order, name-sorted walk below a resolved virtual path.
///
/// The starting node itself is yielded first; directories are yielded before
/// their children.
pub struct Walker {
    stack: Vec<std::vec::IntoIter<Node>>,
    /// Directories or entries that could not be read and were skipped.
    pub skipped: u32,
}

/// Identity for a walk item. Directories do not need one, and on Windows
/// looking one up costs an open, so only files get it there; `None` means the
/// entry vanished or cannot be queried and is skipped.
fn walk_id(path: &Path, meta: &Metadata) -> Option<FileId> {
    if cfg!(windows) && meta.is_dir() {
        return Some(FileId::default());
    }
    platform::path_id(path, meta).ok()
}

fn item_for(vpath: String, path: &Path, meta: &Metadata) -> Option<WalkItem> {
    let kind = if meta.is_dir() {
        EntryKind::Dir
    } else {
        EntryKind::File
    };
    let modified = meta.modified().unwrap_or(UNIX_EPOCH);
    Some(WalkItem {
        vpath,
        kind,
        size: if kind == EntryKind::File {
            meta.len()
        } else {
            0
        },
        modified,
        mtime_ns: modified
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
        id: walk_id(path, meta)?,
    })
}

impl Walker {
    /// Starts a walk at `vpath` (`""` walks every top-level item of the share).
    ///
    /// # Errors
    /// [`VfsError::NotFound`] if `vpath` does not resolve to a shareable entry.
    pub fn new(share: &Share, vpath: &str) -> Result<Self, VfsError> {
        let mut skipped = 0;
        let first: Vec<Node> = match resolve(share, vpath)? {
            Target::Root => {
                let mut v = Vec::with_capacity(share.roots.len());
                for root in &share.roots {
                    let node = std::fs::symlink_metadata(&root.canonical)
                        .ok()
                        .filter(|meta| id_of(&root.canonical, meta).is_ok_and(|id| id == root.id))
                        .and_then(|meta| {
                            Some(Node {
                                name: root.alias.clone(),
                                path: root.canonical.clone(),
                                item: item_for(root.alias.clone(), &root.canonical, &meta)?,
                            })
                        });
                    match node {
                        Some(node) => v.push(node),
                        None => skipped += 1,
                    }
                }
                v.sort_by(|a, b| a.name.cmp(&b.name));
                v
            }
            Target::Node(r) => vec![Node {
                name: r.vpath.rsplit('/').next().unwrap_or_default().to_string(),
                path: r.path.clone(),
                item: WalkItem {
                    id: r.id,
                    ..item_for(r.vpath.clone(), &r.path, &r.meta).ok_or(VfsError::NotFound)?
                },
            }],
        };
        Ok(Self {
            stack: vec![first.into_iter()],
            skipped,
        })
    }

    fn children(&mut self, dir: &Node) -> Vec<Node> {
        let mut out = Vec::new();
        let Ok(read) = std::fs::read_dir(&dir.path) else {
            self.skipped += 1;
            return out;
        };
        for entry in read {
            let Ok(entry) = entry else {
                self.skipped += 1;
                continue;
            };
            let file_name = entry.file_name();
            // `DirEntry::metadata` does not follow symlinks.
            let Ok(meta) = entry.metadata() else {
                self.skipped += 1;
                continue;
            };
            let path = entry.path();
            if !is_shareable(&path, &meta, &file_name) {
                continue;
            }
            // Non-UTF-8 names are walked too: the vpath carries the escaped form.
            let name = names::encode(&file_name);
            let Some(item) = item_for(format!("{}/{name}", dir.item.vpath), &path, &meta) else {
                self.skipped += 1;
                continue;
            };
            out.push(Node { name, path, item });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

impl Iterator for Walker {
    type Item = WalkItem;

    fn next(&mut self) -> Option<WalkItem> {
        loop {
            let frame = self.stack.last_mut()?;
            let Some(node) = frame.next() else {
                self.stack.pop();
                continue;
            };
            if node.item.kind == EntryKind::Dir {
                let kids = self.children(&node);
                self.stack.push(kids.into_iter());
            }
            return Some(node.item);
        }
    }
}
