//! Watches parent directories so atomic replacement does not detach a store's
//! watch. Events are coalesced; consumers always reread the complete documents.
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use tokio::io::unix::AsyncFd;

struct WatchEntry {
    names: BTreeSet<Vec<u8>>,
    rebuild_names: BTreeSet<Vec<u8>>,
}

pub struct Watcher {
    fd: AsyncFd<OwnedFd>,
    watches: BTreeMap<i32, WatchEntry>,
}

impl Watcher {
    pub fn new(paths: &[PathBuf]) -> io::Result<Self> {
        // SAFETY: inotify_init1 returns a fresh descriptor which we own exactly once.
        let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: raw was successfully allocated above and has no other owner.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        let mut by_dir: BTreeMap<PathBuf, WatchEntry> = BTreeMap::new();
        for path in paths {
            let parent = path
                .parent()
                .ok_or_else(|| io::Error::other("Missing store parent"))?;
            std::fs::create_dir_all(parent)?;
            let name = path
                .file_name()
                .ok_or_else(|| io::Error::other("Missing store filename"))?;
            let resolved_parent = std::fs::canonicalize(parent)?;
            let entry = by_dir.entry(resolved_parent).or_insert_with(|| WatchEntry {
                names: BTreeSet::new(),
                rebuild_names: BTreeSet::new(),
            });
            entry.names.insert(name.as_bytes().to_vec());

            // If the configured parent directory is a symlink (e.g. dotfiles
            // manager), also watch its containing directory so atomic symlink
            // retargeting rebuilds watches on the new destination.
            if std::fs::symlink_metadata(parent).is_ok_and(|m| m.file_type().is_symlink()) {
                if let (Some(grandparent), Some(link_name)) = (parent.parent(), parent.file_name())
                {
                    if let Ok(resolved_grandparent) = std::fs::canonicalize(grandparent) {
                        let link_entry =
                            by_dir
                                .entry(resolved_grandparent)
                                .or_insert_with(|| WatchEntry {
                                    names: BTreeSet::new(),
                                    rebuild_names: BTreeSet::new(),
                                });
                        link_entry
                            .rebuild_names
                            .insert(link_name.as_bytes().to_vec());
                    }
                }
            }
        }
        let mut watches = BTreeMap::new();
        for (dir, entry) in by_dir {
            let path = CString::new(dir.as_os_str().as_bytes())?;
            // SAFETY: path is NUL-terminated and fd stays owned for the watch lifetime.
            let wd = unsafe {
                libc::inotify_add_watch(
                    fd.as_raw_fd(),
                    path.as_ptr(),
                    libc::IN_CLOSE_WRITE
                        | libc::IN_MOVED_TO
                        | libc::IN_MOVED_FROM
                        | libc::IN_DELETE
                        | libc::IN_CREATE
                        | libc::IN_DELETE_SELF
                        | libc::IN_MOVE_SELF,
                )
            };
            if wd < 0 {
                return Err(io::Error::last_os_error());
            }
            watches
                .entry(wd)
                .and_modify(|existing: &mut WatchEntry| {
                    existing.names.extend(entry.names.iter().cloned());
                    existing
                        .rebuild_names
                        .extend(entry.rebuild_names.iter().cloned());
                })
                .or_insert(entry);
        }
        Ok(Self {
            fd: AsyncFd::new(fd)?,
            watches,
        })
    }

    pub async fn changed(&self) -> io::Result<()> {
        let mut buffer = [0u8; 16384];
        loop {
            let mut ready = self.fd.readable().await?;
            let count = match ready.try_io(|fd| {
                loop {
                    // SAFETY: buffer points to a writable allocation of the supplied length.
                    let count = unsafe {
                        libc::read(
                            fd.get_ref().as_raw_fd(),
                            buffer.as_mut_ptr().cast(),
                            buffer.len(),
                        )
                    };
                    if count < 0 {
                        let error = io::Error::last_os_error();
                        if error.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        return Err(error);
                    }
                    return Ok(count as usize);
                }
            }) {
                Ok(result) => result?,
                Err(_) => continue,
            };
            let mut offset = 0;
            let mut changed = false;
            while offset + 16 <= count {
                let wd = i32::from_ne_bytes(buffer[offset..offset + 4].try_into().unwrap());
                let mask = u32::from_ne_bytes(buffer[offset + 4..offset + 8].try_into().unwrap());
                let length =
                    u32::from_ne_bytes(buffer[offset + 12..offset + 16].try_into().unwrap())
                        as usize;
                if offset + 16 + length > count {
                    return Err(io::Error::other("Truncated inotify event"));
                }
                if mask & (libc::IN_IGNORED | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF) != 0 {
                    return Err(io::Error::other(
                        "Store directory changed; watches must be rebuilt",
                    ));
                }
                let name = &buffer[offset + 16..offset + 16 + length];
                let name = &name[..name.iter().position(|c| *c == 0).unwrap_or(name.len())];
                if mask & libc::IN_Q_OVERFLOW != 0 {
                    changed = true;
                } else if let Some(entry) = self.watches.get(&wd) {
                    if entry.rebuild_names.contains(name) {
                        return Err(io::Error::other(
                            "Store symlink retargeted; watches must be rebuilt",
                        ));
                    }
                    if entry.names.contains(name) {
                        changed = true;
                    }
                }
                offset += 16 + length;
            }
            if changed {
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[tokio::test]
    async fn follows_atomic_replacements() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let watcher = Watcher::new(std::slice::from_ref(&path)).unwrap();
        for contents in ["one", "two"] {
            let temp = dir.path().join("temporary");
            std::fs::write(&temp, contents).unwrap();
            std::fs::rename(&temp, &path).unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(1), watcher.changed())
                .await
                .unwrap()
                .unwrap();
        }
    }

    #[tokio::test]
    async fn detects_retargeted_symlink_parent() {
        let dir = tempfile::tempdir().unwrap();
        let target_a = dir.path().join("a");
        let target_b = dir.path().join("b");
        std::fs::create_dir(&target_a).unwrap();
        std::fs::create_dir(&target_b).unwrap();
        let link = dir.path().join("omarchy");
        symlink(&target_a, &link).unwrap();
        let path = link.join("settings.json");
        let watcher = Watcher::new(std::slice::from_ref(&path)).unwrap();
        let replacement = dir.path().join("omarchy.next");
        symlink(&target_b, &replacement).unwrap();
        std::fs::rename(&replacement, &link).unwrap();
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), watcher.changed())
            .await
            .unwrap();
        assert!(result.is_err());
    }
}
