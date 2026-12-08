//! Shared locking and atomic JSON storage. Lock names remain compatible with
//! the Bluetooth companion and the legacy helpers during migration.
use crate::protocol::{Failure, Result};
use serde_json::Value;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct FileLock {
    _file: File,
}

/// Hold both migration-era names until the Bluetooth companion and older
/// audio releases no longer use the UID-suffixed mutation lock.
pub struct MutationLocks {
    _legacy: FileLock,
    _current: FileLock,
}
impl FileLock {
    pub async fn mutation() -> Result<MutationLocks> {
        // Always acquire in this order. The companion takes the legacy lock
        // first and then the current lock during the paired release.
        let legacy = Self::runtime(format!("omarchy-audio-mutation-{}.lock", unsafe {
            libc::geteuid()
        }))
        .await?;
        let current = Self::runtime("omarchy-audio-mutation.lock".to_owned()).await?;
        Ok(MutationLocks {
            _legacy: legacy,
            _current: current,
        })
    }
    pub async fn settings() -> Result<Self> {
        Self::runtime("omarchy-audio-settings.lock".to_owned()).await
    }
    async fn runtime(name: String) -> Result<Self> {
        let path = runtime_directory()?.join(name);
        tokio::task::spawn_blocking(move || Self::acquire(&path))
            .await
            .map_err(|_| Failure::new("internal_error", "Could not acquire audio lock"))?
    }
    pub fn acquire(path: &Path) -> Result<Self> {
        let path = resolve_parent(path)?;
        let parent = path
            .parent()
            .ok_or_else(|| Failure::new("unsafe_path", "Lock needs a parent directory"))?;
        // SAFETY: geteuid has no memory/ownership preconditions.
        let uid = unsafe { libc::geteuid() };
        let directory = fs::symlink_metadata(parent)?;
        let writable_by_others = directory.mode() & 0o022 != 0;
        let root_sticky = directory.uid() == 0 && directory.mode() & 0o1000 != 0;
        if !directory.is_dir() || (writable_by_others && !root_sticky) {
            return Err(Failure::new(
                "unsafe_path",
                "Lock directory is writable by other users",
            ));
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(&path)?;
            let metadata = file.metadata()?;
            let linked = fs::symlink_metadata(&path)?;
            if !metadata.is_file()
                || metadata.uid() != uid
                || metadata.nlink() != 1
                || linked.file_type().is_symlink()
                || linked.ino() != metadata.ino()
                || linked.dev() != metadata.dev()
            {
                return Err(Failure::new(
                    "unsafe_path",
                    "Lock is not a private regular file",
                ));
            }
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
            loop {
                // SAFETY: file owns this valid descriptor throughout the call.
                if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                    break;
                }
                let error = std::io::Error::last_os_error();
                if error.kind() != std::io::ErrorKind::WouldBlock {
                    return Err(error.into());
                }
                if Instant::now() >= deadline {
                    return Err(Failure::new("busy", "Audio configuration is busy"));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            // Re-verify after acquiring flock so we never hold a lock on an
            // unlinked inode while another writer locks a newly created path.
            let post_meta = file.metadata()?;
            let post_linked = fs::symlink_metadata(&path).ok();
            if post_linked.is_some_and(|l| {
                !l.file_type().is_symlink()
                    && l.ino() == post_meta.ino()
                    && l.dev() == post_meta.dev()
            }) && post_meta.nlink() == 1
            {
                return Ok(Self { _file: file });
            }
            if Instant::now() >= deadline {
                return Err(Failure::new("busy", "Audio configuration is busy"));
            }
        }
    }
}

pub fn runtime_directory() -> Result<PathBuf> {
    let runtime = std::env::var_os("AUDIO_CONTROL_PRIVATE_RUNTIME_DIR")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty()))
        .map(PathBuf::from)
        .ok_or_else(|| Failure::new("unsafe_path", "Private audio runtime is unavailable"))?;
    let metadata = fs::symlink_metadata(&runtime)?;
    // SAFETY: geteuid has no preconditions.
    if !runtime.is_absolute()
        || !metadata.is_dir()
        || metadata.mode() & 0o022 != 0
        || metadata.uid() != unsafe { libc::geteuid() }
    {
        return Err(Failure::new("unsafe_path", "Audio runtime is not private"));
    }
    Ok(runtime)
}

// Dotfiles managers commonly symlink the configuration directory. Resolve that
// directory once while leaving the leaf untouched for O_NOFOLLOW checks.
pub fn resolve_parent(path: &Path) -> Result<PathBuf> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| Failure::new("unsafe_path", "Path needs a parent directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| Failure::new("unsafe_path", "Path needs a file name"))?;
    Ok(fs::canonicalize(parent)?.join(name))
}

pub enum JsonFile {
    Missing,
    Empty,
    Value(Value),
}

pub fn read_json_file(path: &Path, limit: usize) -> Result<JsonFile> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(JsonFile::Missing),
        Err(error) => return Err(error.into()),
    };
    let metadata = file.metadata()?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    if !metadata.is_file() || metadata.uid() != uid {
        return Err(Failure::new(
            "invalid_store",
            "Audio configuration is not a private regular file",
        ));
    }
    if metadata.len() > limit as u64 {
        return Err(Failure::new(
            "invalid_store",
            "Audio configuration is too large",
        ));
    }
    let mut bytes = Vec::new();
    file.take((limit + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(Failure::new(
            "invalid_store",
            "Audio configuration is too large",
        ));
    }
    if bytes.is_empty() {
        return Ok(JsonFile::Empty);
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| {
        Failure::new(
            "invalid_store",
            "Audio configuration contains invalid JSON; refusing to overwrite it",
        )
    })?;
    if !value.is_object() {
        return Err(Failure::new(
            "invalid_store",
            "Audio configuration must be an object",
        ));
    }
    if value.get("version").is_some_and(|v| v != 1) {
        return Err(Failure::new(
            "unsupported_schema",
            "Audio configuration uses an unsupported version; refusing to overwrite it",
        ));
    }
    Ok(JsonFile::Value(value))
}

pub fn read_json(path: &Path, limit: usize) -> Result<Option<Value>> {
    match read_json_file(path, limit)? {
        JsonFile::Missing | JsonFile::Empty => Ok(None),
        JsonFile::Value(value) => Ok(Some(value)),
    }
}

pub fn write_json(path: &Path, value: &Value, limit: usize) -> Result<()> {
    let mut data = serde_json::to_vec(value)
        .map_err(|_| Failure::new("invalid_store", "Could not encode audio configuration"))?;
    data.push(b'\n');
    if data.len() > limit {
        return Err(Failure::new(
            "invalid_store",
            "Audio configuration is too large",
        ));
    }
    let parent = path
        .parent()
        .ok_or_else(|| Failure::new("unsafe_path", "Configuration needs a parent directory"))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o600))?;
    temporary.write_all(&data)?;
    temporary.as_file().sync_all()?;
    // Check again after writing the temporary file, while the shared lock is held.
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err(Failure::new(
                "unsafe_path",
                "Configuration path was replaced",
            ));
        }
    }
    temporary
        .persist(path)
        .map_err(|error| Failure::from(error.error))?;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| {
            Failure::unknown(
                "Configuration was saved but directory durability could not be confirmed",
            )
        })?;
    Ok(())
}

pub fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn linked_directories_do_not_allow_unsafe_lock_files() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("real");
        fs::create_dir(&target).unwrap();
        let link = directory.path().join("linked");
        symlink(&target, &link).unwrap();
        let lock = link.join("lock");
        let other = target.join("other");
        symlink(&other, &lock).unwrap();
        assert!(FileLock::acquire(&lock).is_err());
        assert!(!other.exists());
        fs::remove_file(&lock).unwrap();
        fs::write(&other, b"untouched").unwrap();
        fs::hard_link(&other, &lock).unwrap();
        assert!(FileLock::acquire(&lock).is_err());
        assert_eq!(fs::read(&other).unwrap(), b"untouched");
        fs::remove_file(&lock).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&lock)
                .status()
                .unwrap()
                .success()
        );
        assert!(FileLock::acquire(&lock).is_err());
    }
}
