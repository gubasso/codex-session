//! Best-effort session directory cleanup.
//!
//! What this is: pruning of group folders that no session uses and that had
//! no activity for a while, plus the one-time prune of the legacy layout.
//! What this is not: durable retention policy.
//!
//! A group folder holds the conversations of the user. Each doubt, such as a
//! failed read or a failed lock, keeps the folder.

use std::time::{Duration, SystemTime};

use camino::{Utf8Path, Utf8PathBuf};
use rustix::io::Errno;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketType};

/// How long a group folder stays after its last activity.
pub(crate) const MAX_IDLE: Duration = Duration::from_secs(7 * 24 * 3600);

/// The folders of `CODEX_HOME` that hold rollouts. Codex writes to a rollout
/// without a change to the time of any folder above it.
const ROLLOUT_DIRS: [&str; 2] = ["sessions", "archived_sessions"];

/// Control socket of a background server of Codex, below `CODEX_HOME`.
const CONTROL_SOCKET: &str = "app-server-control/app-server-control.sock";

/// Why the clean-up kept or removed an entry of `groups/`.
#[derive(Debug, Clone, Copy)]
enum Verdict {
    NotAFolder,
    AlreadyGone,
    SessionRuns,
    RecentActivity,
    ServerListens,
    Removed,
}

/// Prune the group folders of one account.
fn prune_stale_sessions(account_dir: &Utf8Path, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(account_dir.join("groups").as_std_path()) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        match prune_group(account_dir, &path, max_age) {
            Ok(Verdict::Removed) => tracing::warn!(
                op = "session.prune",
                outcome = "removed",
                path = %path.display()
            ),
            Ok(verdict) => tracing::debug!(
                op = "session.prune",
                outcome = "kept",
                reason = ?verdict,
                path = %path.display()
            ),
            Err(err) => tracing::warn!(
                op = "session.prune",
                outcome = "error",
                path = %path.display(),
                err = %err
            ),
        }
    }
}

/// Remove one group folder, unless a session uses it or it had activity
/// within `max_age`.
fn prune_group(
    account_dir: &Utf8Path,
    path: &std::path::Path,
    max_age: Duration,
) -> anyhow::Result<Verdict> {
    let Some(metadata) = metadata_if_present(path)? else {
        return Ok(Verdict::AlreadyGone);
    };
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Ok(Verdict::NotAFolder);
    }
    // The own time of the folder comes first, because it needs no lock.
    if is_recent(&metadata, max_age)? {
        return Ok(Verdict::RecentActivity);
    }

    let group_dir = Utf8Path::from_path(path)
        .ok_or_else(|| anyhow::anyhow!("the name of the folder is not UTF-8"))?;
    let group = group_dir
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("the folder has no name"))?;

    // Held until the delete ended, so that no session starts in between.
    let Some(_lease) = super::lease::try_acquire_exclusive(account_dir, group)? else {
        return Ok(Verdict::SessionRuns);
    };
    // Again, because before the lock a session can have come and gone, or
    // another clean-up can have removed the folder.
    let Some(metadata) = metadata_if_present(path)? else {
        return Ok(Verdict::AlreadyGone);
    };
    if is_recent(&metadata, max_age)? || has_recent_activity(group_dir, max_age)? {
        return Ok(Verdict::RecentActivity);
    }
    if control_socket_listens(group_dir)? {
        return Ok(Verdict::ServerListens);
    }
    std::fs::remove_dir_all(path)?;
    Ok(Verdict::Removed)
}

fn metadata_if_present(path: &std::path::Path) -> std::io::Result<Option<std::fs::Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// True when a direct entry of the group folder or anything below its
/// rollout folders changed within `max_age`. Follows no symbolic link.
fn has_recent_activity(group_dir: &Utf8Path, max_age: Duration) -> std::io::Result<bool> {
    let mut pending = Vec::new();
    for entry in std::fs::read_dir(group_dir)? {
        let entry = entry?;
        // `DirEntry::metadata` does not follow a symbolic link.
        let metadata = entry.metadata()?;
        if is_recent(&metadata, max_age)? {
            return Ok(true);
        }
        if metadata.is_dir() && ROLLOUT_DIRS.iter().any(|name| entry.file_name() == *name) {
            pending.push(entry.path());
        }
    }
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let metadata = entry.metadata()?;
            if is_recent(&metadata, max_age)? {
                return Ok(true);
            }
            if metadata.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    Ok(false)
}

/// A time in the future counts as recent.
fn is_recent(metadata: &std::fs::Metadata, max_age: Duration) -> std::io::Result<bool> {
    let modified = metadata.modified()?;
    Ok(SystemTime::now()
        .duration_since(modified)
        .map_or(true, |age| age <= max_age))
}

/// True when a background server of Codex holds the control socket of this
/// group. Never waits, because a server that hangs would block each start.
fn control_socket_listens(group_dir: &Utf8Path) -> std::io::Result<bool> {
    // Codex makes the control path a symbolic link to the real socket. The
    // link is resolved first, because the control path itself is often longer
    // than a socket address can be.
    let socket_path = match group_dir.join(CONTROL_SOCKET).as_std_path().canonicalize() {
        Ok(path) => path,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    let address = SocketAddrUnix::new(&socket_path)?;
    let socket = rustix::net::socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
    rustix::fs::fcntl_setfl(&socket, rustix::fs::OFlags::NONBLOCK)?;
    match rustix::net::connect(&socket, &address) {
        // The queue of a server that hangs is full, and the server lives.
        Ok(()) | Err(Errno::WOULDBLOCK) => Ok(true),
        Err(Errno::CONNREFUSED | Errno::NOENT) => Ok(false),
        Err(errno) => Err(errno.into()),
    }
}

pub(crate) fn prune_stale_sessions_all_accounts(accounts_root: &Utf8Path, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(accounts_root.as_std_path()) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(ToOwned::to_owned) else {
            continue;
        };
        if name == ".trash" {
            continue;
        }
        // Refuse to descend through a symlinked account directory: that would
        // let a hostile or careless setup redirect `prune_stale_sessions`
        // (which recursively removes age-eligible children) into arbitrary
        // paths outside the wrapper's session tree.
        let account_path = entry.path();
        let Ok(account_meta) = std::fs::symlink_metadata(&account_path) else {
            continue;
        };
        if account_meta.file_type().is_symlink() || !account_meta.is_dir() {
            continue;
        }
        let Some(account_path) = Utf8Path::from_path(&account_path) else {
            continue;
        };
        let groups = account_path.join("groups");
        // Same no-follow check on the `groups/` subdirectory itself before
        // pruning beneath it.
        let Ok(groups_meta) = std::fs::symlink_metadata(groups.as_std_path()) else {
            continue;
        };
        if groups_meta.file_type().is_symlink() || !groups_meta.is_dir() {
            continue;
        }
        prune_stale_sessions(account_path, max_age);
    }
}

pub(crate) fn prune_legacy_pid_dirs(state_root: &Utf8Path, runtime_root: Option<&Utf8Path>) {
    let marker = legacy_prune_marker(state_root);
    if !should_run_legacy_prune(&marker) {
        return;
    }

    let max_age = Duration::from_secs(24 * 3600);
    for legacy in [
        runtime_root.map(|root| root.join("sessions")),
        Some(state_root.join("sessions")),
    ]
    .into_iter()
    .flatten()
    {
        prune_legacy_pid_dirs_in(&legacy, max_age);
    }

    if let Err(err) = mark_legacy_pruned(&marker) {
        tracing::warn!(
            op = "session.legacy_prune.marker",
            outcome = "error",
            path = %marker,
            err = %err
        );
    }
}

fn prune_legacy_pid_dirs_in(dir: &Utf8Path, max_age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir.as_std_path()) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|segment| segment.to_str()) else {
            continue;
        };
        if !name.starts_with("pid-") {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        let Ok(age) = now.duration_since(mtime) else {
            continue;
        };
        if age > max_age {
            match std::fs::remove_dir_all(&path) {
                Ok(()) => tracing::warn!(
                    op = "session.legacy_prune",
                    outcome = "removed",
                    path = %path.display()
                ),
                Err(err) => tracing::warn!(
                    op = "session.legacy_prune",
                    outcome = "error",
                    path = %path.display(),
                    err = %err
                ),
            }
        }
    }
}

fn legacy_prune_marker(state_root: &Utf8Path) -> Utf8PathBuf {
    state_root.join("state").join(".legacy-pruned")
}

fn should_run_legacy_prune(marker: &Utf8Path) -> bool {
    !marker.as_std_path().exists()
}

#[allow(clippy::result_large_err)]
fn mark_legacy_pruned(marker: &Utf8Path) -> Result<(), crate::config::ConfigError> {
    if let Some(parent) = marker.parent() {
        std::fs::create_dir_all(parent.as_std_path())?;
    }
    crate::services::config_recipe::composition::write_atomic(marker, "v1\n")
}
