//! Lock that marks a group folder as in use.
//!
//! What this is: a `flock` on `<account>/locks/<group>.lock`. A session holds
//! it shared, and the clean-up takes it exclusive before it deletes.
//! What this is not: a lock on the contents of the group folder.
//!
//! The file stands outside the group folder, so that a delete of the folder
//! never removes a lock that another process waits for. Nothing deletes the
//! lock file of a single group, for the same reason.

#![allow(clippy::result_large_err)]

use std::fs::{File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt as _;

use camino::Utf8Path;
use rustix::fs::FlockOperation;

use crate::config::ConfigError;

/// A held lock. The kernel releases it when the value drops or the process
/// dies. The file closes on exec, so the child does not inherit the lock.
#[derive(Debug)]
pub(crate) struct Lease {
    _file: File,
}

/// Take the shared lock of a session. Waits while a clean-up deletes the
/// folder.
pub(super) fn acquire_shared(account_dir: &Utf8Path, group: &str) -> Result<Lease, ConfigError> {
    let file = open_lock_file(account_dir, group)?;
    rustix::io::retry_on_intr(|| rustix::fs::flock(&file, FlockOperation::LockShared))
        .map_err(std::io::Error::from)?;
    Ok(Lease { _file: file })
}

/// Take the exclusive lock of the clean-up without waiting. Returns `None`
/// when another process holds the lock.
pub(super) fn try_acquire_exclusive(
    account_dir: &Utf8Path,
    group: &str,
) -> Result<Option<Lease>, ConfigError> {
    let file = open_lock_file(account_dir, group)?;
    match rustix::io::retry_on_intr(|| {
        rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive)
    }) {
        Ok(()) => Ok(Some(Lease { _file: file })),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
        Err(errno) => Err(std::io::Error::from(errno).into()),
    }
}

fn open_lock_file(account_dir: &Utf8Path, group: &str) -> Result<File, ConfigError> {
    let locks = account_dir.join("locks");
    super::dir::secure_dir(&locks)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(locks.join(format!("{group}.lock")).as_std_path())?;
    Ok(file)
}
