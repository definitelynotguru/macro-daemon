use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use macro_daemon::config::ProfileFile;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskState {
    Current,
    Changed,
    Removed,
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
}

impl ProfileLock {
    pub fn acquire(profile_path: &Path) -> Result<Self> {
        let name = profile_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("profile.json");
        let path = profile_path.with_file_name(format!(".{name}.lock"));
        let started = Instant::now();
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => return Ok(Self { path }),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    if lock_is_stale(&path) {
                        let _ = std::fs::remove_file(&path);
                        continue;
                    }
                    if started.elapsed() > Duration::from_secs(5) {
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
        let _ = std::fs::remove_file(&self.path);
    }
}

fn lock_is_stale(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.modified()
        .ok()
        .and_then(|modified| modified.elapsed().ok())
        .is_some_and(|age| age > Duration::from_secs(10))
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let label = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("profile.json");
    for attempt in 1..=8 {
        let tmp = path.with_file_name(format!(".{label}.{}.{attempt}.part", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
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
