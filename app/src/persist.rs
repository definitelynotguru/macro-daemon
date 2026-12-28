use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use macro_daemon::config::ProfileFile;

const LOCK_STALE_AFTER: Duration = Duration::from_secs(10);
const LOCK_WAIT_LIMIT: Duration = Duration::from_secs(12);
static LOCK_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskState {
    Current,
    Changed,
    Removed,
}

pub fn resolve_write_path(path: &Path) -> Result<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..8 {
        match std::fs::canonicalize(&current) {
            Ok(resolved) => return Ok(resolved),
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                return Err(err).with_context(|| format!("resolving {}", current.display()));
            }
            Err(_) => {}
        }
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let target = std::fs::read_link(&current)
                    .with_context(|| format!("reading link {}", current.display()))?;
                current = if target.is_absolute() {
                    target
                } else {
                    current.parent().unwrap_or(Path::new(".")).join(target)
                };
            }
            _ => break,
        }
    }
    let name = current
        .file_name()
        .ok_or_else(|| anyhow!("profile path has no file name: {}", current.display()))?;
    let parent = current
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    Ok(parent.join(name))
}

pub fn disk_state(path: &Path, file_name: &str, baseline: &ProfileFile) -> Result<DiskState> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(DiskState::Removed),
        Err(err) => return Err(err).with_context(|| format!("reading {}", path.display())),
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return Ok(DiskState::Changed);
    };
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|stem| stem.to_str());
    match macro_daemon::preflight::parse_profile_named(text, stem) {
        Ok(disk) if &disk == baseline => Ok(DiskState::Current),
        _ => Ok(DiskState::Changed),
    }
}

pub struct ProfileLock {
    path: PathBuf,
    token: String,
}

#[derive(PartialEq, Eq)]
struct LockIdentity {
    token: String,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl ProfileLock {
    pub fn acquire(profile_path: &Path) -> Result<Self> {
        Self::acquire_with(profile_path, LOCK_STALE_AFTER, LOCK_WAIT_LIMIT)
    }

    fn acquire_with(
        profile_path: &Path,
        stale_after: Duration,
        wait_limit: Duration,
    ) -> Result<Self> {
        let path = profile_lock_path(profile_path);
        let token = lock_token();
        let started = Instant::now();
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    if let Err(err) = file.write_all(token.as_bytes()) {
                        let _ = std::fs::remove_file(&path);
                        return Err(err).with_context(|| format!("writing {}", path.display()));
                    }
                    return Ok(Self { path, token });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    if let Some(stale) = stale_lock_identity(&path, stale_after) {
                        let tomb = path.with_file_name(format!(
                            ".{}.stale.{}",
                            path.file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("profile.json.lock"),
                            lock_token()
                        ));
                        match std::fs::rename(&path, &tomb) {
                            Ok(()) => {
                                let moved = lock_identity(&tomb);
                                if moved.as_ref() == Some(&stale) {
                                    let _ = std::fs::remove_file(&tomb);
                                    continue;
                                }
                                match std::fs::hard_link(&tomb, &path) {
                                    Ok(()) => {
                                        let _ = std::fs::remove_file(&tomb);
                                    }
                                    Err(err) => {
                                        return Err(err).with_context(|| {
                                            format!(
                                                "lock {} changed while breaking a stale lock; the replaced lock is kept at {}",
                                                path.display(),
                                                tomb.display()
                                            )
                                        });
                                    }
                                }
                            }
                            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                            Err(_) => {}
                        }
                    }
                    if started.elapsed() > wait_limit {
                        bail!("timed out waiting for {}", path.display());
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(err) => return Err(err).with_context(|| format!("locking {}", path.display())),
            }
        }
    }
}

impl Drop for ProfileLock {
    fn drop(&mut self) {
        if std::fs::read_to_string(&self.path).ok().as_deref() == Some(self.token.as_str()) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn profile_lock_path(profile_path: &Path) -> PathBuf {
    let name = profile_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("profile.json");
    profile_path.with_file_name(format!(".{name}.lock"))
}

fn lock_token() -> String {
    let sequence = LOCK_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}-{sequence}", std::process::id())
}

fn stale_lock_identity(path: &Path, stale_after: Duration) -> Option<LockIdentity> {
    let meta = std::fs::metadata(path).ok()?;
    let age = meta.modified().ok()?.elapsed().ok()?;
    if age <= stale_after {
        return None;
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Some(LockIdentity {
        token: std::fs::read_to_string(path).unwrap_or_default(),
        #[cfg(unix)]
        dev: meta.dev(),
        #[cfg(unix)]
        ino: meta.ino(),
    })
}

fn lock_identity(path: &Path) -> Option<LockIdentity> {
    let meta = std::fs::metadata(path).ok()?;
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Some(LockIdentity {
        token: std::fs::read_to_string(path).unwrap_or_default(),
        #[cfg(unix)]
        dev: meta.dev(),
        #[cfg(unix)]
        ino: meta.ino(),
    })
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let label = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("profile.json");
    let existing_permissions = std::fs::metadata(path).ok().map(|meta| meta.permissions());
    for attempt in 1..=8 {
        let tmp = path.with_file_name(format!(".{label}.{}.{attempt}.part", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if existing_permissions.is_some() {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&tmp) {
            Ok(mut out) => {
                let written = (|| -> Result<()> {
                    out.write_all(bytes)
                        .with_context(|| format!("writing {}", tmp.display()))?;
                    out.sync_all()
                        .with_context(|| format!("syncing {}", tmp.display()))?;
                    Ok(())
                })();
                drop(out);
                if let Err(err) = written {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(err);
                }
                if let Some(permissions) = existing_permissions {
                    if let Err(err) = std::fs::set_permissions(&tmp, permissions) {
                        let _ = std::fs::remove_file(&tmp);
                        return Err(err)
                            .with_context(|| format!("setting permissions on {}", tmp.display()));
                    }
                }
                if let Err(err) = std::fs::rename(&tmp, path) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(err).with_context(|| {
                        format!("renaming {} to {}", tmp.display(), path.display())
                    });
                }
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err).with_context(|| format!("creating {}", tmp.display())),
        }
    }
    bail!("could not create a temporary file for {}", path.display());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn temp_profile() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let profile = tmp.path().join("sample.json");
        std::fs::write(&profile, "{}").unwrap();
        let lock = profile_lock_path(&profile);
        (tmp, profile, lock)
    }

    #[test]
    fn lock_times_out_on_a_fresh_lock_without_removing_it() {
        let (_tmp, profile, lock) = temp_profile();
        std::fs::write(&lock, "other-owner").unwrap();
        let err = match ProfileLock::acquire_with(
            &profile,
            Duration::from_secs(10),
            Duration::from_millis(80),
        ) {
            Ok(_) => panic!("a fresh lock must not be broken"),
            Err(err) => err,
        };
        assert!(err.to_string().contains("timed out waiting for"), "{err:#}");
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), "other-owner");
    }

    #[test]
    fn stale_lock_is_broken_and_drop_keeps_a_new_owners_lock() {
        let (_tmp, profile, lock) = temp_profile();
        std::fs::write(&lock, "stale-owner").unwrap();
        let old = SystemTime::now() - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&lock)
            .unwrap()
            .set_modified(old)
            .unwrap();

        let guard = match ProfileLock::acquire_with(
            &profile,
            Duration::from_secs(10),
            Duration::from_millis(200),
        ) {
            Ok(guard) => guard,
            Err(err) => panic!("stale lock should be broken: {err:#}"),
        };
        let current = std::fs::read_to_string(&lock).unwrap();
        assert_ne!(current, "stale-owner");

        std::fs::remove_file(&lock).unwrap();
        std::fs::write(&lock, "new-owner").unwrap();
        drop(guard);
        assert_eq!(
            std::fs::read_to_string(&lock).unwrap(),
            "new-owner",
            "dropping an old guard must not remove another owner's lock"
        );
        let _ = std::fs::remove_file(&lock);
    }
}
