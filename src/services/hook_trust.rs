//! Carry of the hook state that the user gave to Codex.
//!
//! What this is: a copy of the decisions in `[hooks.state]` between the
//! `config.toml` of each session folder and one store of the user. A
//! decision is a trust or a disable of one hook.
//! What this is not: a source of trust. This module computes no hash and
//! approves nothing. Codex compares each carried hash with the hook that it
//! finds, so a changed hook asks again.
//!
//! See `docs/hook-trust.md` for the behavior, and F19 of
//! `docs/upstream-codex.md` for the format of Codex.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::time::{Duration, Instant};

use camino::{Utf8Path, Utf8PathBuf};
use serde::{Deserialize, Serialize};

use crate::services::auth::{AuthError, ensure_owned_dir_0700, secure_file_read};

/// The store, relative to the state folder.
const STORE_FILE: &str = "hook-state.toml";
/// The lock over the store and every baseline, relative to the state folder.
const LOCK_FILE: &str = ".hook-state.lock";
/// The state of each file at the last sync, relative to the session folder.
const BASELINE_FILE: &str = ".codex-session-hook-state.toml";
/// The changes that no sync moved into the store yet, relative to the session
/// folder.
const PENDING_FILE: &str = ".codex-session-hook-pending.toml";
/// The limit of the wait for the lock. A start goes on without it.
const LOCK_WAIT: Duration = Duration::from_secs(2);
/// Stands for the session folder in a stored key. An absolute path never
/// starts with it.
const HOME_PREFIX: &str = "$CODEX_HOME/";

#[derive(Debug, thiserror::Error)]
enum HookTrustError {
    #[error(transparent)]
    File(#[from] AuthError),
    #[error("hook-trust: failed to acquire lock at {path}")]
    Lock {
        path: Utf8PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("hook-trust: malformed toml at {path}")]
    Parse { path: Utf8PathBuf },
    #[error("hook-trust: failed to serialize {path}")]
    Serialize {
        path: Utf8PathBuf,
        #[source]
        source: toml::ser::Error,
    },
}

impl HookTrustError {
    const fn kind(&self) -> &'static str {
        match self {
            Self::File(err) => err.kind(),
            Self::Lock { .. } => "hook-trust-lock-failed",
            Self::Parse { .. } => "hook-trust-toml-parse",
            Self::Serialize { .. } => "hook-trust-toml-serialize",
        }
    }

    fn path(&self) -> &Utf8Path {
        match self {
            Self::File(err) => err.path(),
            Self::Lock { path, .. } | Self::Parse { path } | Self::Serialize { path, .. } => path,
        }
    }
}

/// The state of one hook. It has two units that change apart: `enabled`, and
/// the approval, which is `trusted_hash` with `trusted_content_hash`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trusted_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trusted_content_hash: Option<String>,
}

impl Entry {
    /// `None` for an entry with a wrong type. Codex ignores such an entry, so no
    /// part of it is a decision.
    fn from_toml(value: &toml::Value) -> Option<Self> {
        value.clone().try_into().ok()
    }

    /// Drop an approval that is not safe to carry. For a plugin with no
    /// `trusted_content_hash`, Codex takes the current contents of the plugin
    /// as the approved ones, which the user possibly never saw.
    fn without_unsafe_approval(mut self, stored_key: &str) -> Self {
        let is_plugin = !stored_key.starts_with('/') && !stored_key.starts_with(HOME_PREFIX);
        if self.trusted_hash.is_none() || (is_plugin && self.trusted_content_hash.is_none()) {
            self.trusted_hash = None;
            self.trusted_content_hash = None;
        }
        self
    }

    const fn is_empty(&self) -> bool {
        self.enabled.is_none() && self.trusted_hash.is_none()
    }

    fn same_approval(&self, other: &Self) -> bool {
        self.trusted_hash == other.trusted_hash
            && self.trusted_content_hash == other.trusted_content_hash
    }

    fn set_approval(&mut self, from: &Self) {
        self.trusted_hash.clone_from(&from.trusted_hash);
        self.trusted_content_hash
            .clone_from(&from.trusted_content_hash);
    }
}

/// Hook states by stored key.
type States = BTreeMap<String, Entry>;

/// The store has the table of Codex, `[hooks.state."<key>"]`, so that a user
/// who edits it finds the known form.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    hooks: StoreHooks,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct StoreHooks {
    #[serde(default)]
    state: States,
}

/// Hook states by file name, for one session folder.
type Files = BTreeMap<String, States>;

/// The hook states of a session folder at the last sync.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Baseline {
    /// The store at that time.
    #[serde(default)]
    stamp: Option<Stamp>,
    #[serde(default)]
    files: Files,
}

/// The identity of one version of the store. A write of this module and an
/// edit by hand both change it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    inode: i64,
    size: i64,
    changed_s: i64,
    changed_ns: i64,
}

impl Stamp {
    fn of(path: &Utf8Path) -> Option<Self> {
        let metadata = std::fs::symlink_metadata(path.as_std_path()).ok()?;
        Some(Self {
            inode: metadata.ino().cast_signed(),
            size: metadata.size().cast_signed(),
            changed_s: metadata.ctime(),
            changed_ns: metadata.ctime_nsec(),
        })
    }
}

/// What a session changed in its folder.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Change {
    before: Baseline,
    #[serde(default)]
    now: Files,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Pending {
    #[serde(default)]
    changes: Vec<Change>,
}

/// A session folder, with the mapping between its keys and the stored keys.
struct Home<'a> {
    path: &'a Utf8Path,
    /// Codex resolves `CODEX_HOME` before it builds a key.
    canonical: Utf8PathBuf,
}

impl<'a> Home<'a> {
    fn new(path: &'a Utf8Path) -> Self {
        let canonical = path
            .canonicalize_utf8()
            .unwrap_or_else(|_| path.to_path_buf());
        Self { path, canonical }
    }

    fn stored_key(&self, key: &str) -> String {
        [self.canonical.as_path(), self.path]
            .into_iter()
            .find_map(|home| key.strip_prefix(home.as_str())?.strip_prefix('/'))
            .map_or_else(|| key.to_owned(), |rest| format!("{HOME_PREFIX}{rest}"))
    }

    fn local_key(&self, stored_key: &str) -> String {
        stored_key.strip_prefix(HOME_PREFIX).map_or_else(
            || stored_key.to_owned(),
            |rest| format!("{}/{rest}", self.canonical),
        )
    }

    fn config_path(&self) -> Utf8PathBuf {
        self.path.join("config.toml")
    }

    fn baseline_path(&self) -> Utf8PathBuf {
        self.path.join(BASELINE_FILE)
    }

    fn pending_path(&self) -> Utf8PathBuf {
        self.path.join(PENDING_FILE)
    }

    /// Read the hook states of `config.toml` and of each profile file. A file
    /// that does not parse says nothing, so it keeps its state of `before`.
    fn read_files(&self, before: Option<&Baseline>) -> Result<Files, HookTrustError> {
        let mut files = Files::new();
        let entries = std::fs::read_dir(self.path.as_std_path())
            .map_err(|source| io_error(self.path, source))?;
        for entry in entries {
            let entry = entry.map_err(|source| io_error(self.path, source))?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name != "config.toml" && !name.ends_with(".config.toml") {
                continue;
            }
            let states = match read_config(&self.path.join(&name)) {
                Ok(table) => table.map(|table| self.states_of(&table)),
                Err(err) => {
                    log_error("hook-trust.read", Err(err));
                    before.and_then(|before| before.files.get(&name).cloned())
                }
            };
            if let Some(states) = states {
                files.insert(name, states);
            }
        }
        Ok(files)
    }

    fn states_of(&self, config: &toml::Table) -> States {
        let Some(state) = config
            .get("hooks")
            .and_then(|hooks| hooks.get("state"))
            .and_then(toml::Value::as_table)
        else {
            return States::new();
        };
        state
            .iter()
            // Codex gives this literal text no meaning, so it is no state of a
            // hook, and it must not pass for a stored key.
            .filter(|(key, _)| !key.starts_with(HOME_PREFIX))
            .filter_map(|(key, value)| {
                let key = self.stored_key(key);
                let entry = Entry::from_toml(value)?.without_unsafe_approval(&key);
                Some((key, entry))
            })
            .filter(|(_, entry)| !entry.is_empty())
            .collect()
    }

    fn write_baseline(&self, stamp: Option<Stamp>, files: Files) -> Result<(), HookTrustError> {
        write_toml(&self.baseline_path(), &Baseline { stamp, files })
    }

    /// Read what the session folder changed and no sync moved into the store.
    fn changes(&self) -> Result<Changes, HookTrustError> {
        let path = self.pending_path();
        let pending = read_folder_toml::<Pending>(&path).unwrap_or_else(|err| {
            // Move the file out of the way, or it hides each later change.
            log_error("hook-trust.pending", Err(err));
            let aside = format!("{path}.broken");
            log_error(
                "hook-trust.pending",
                std::fs::rename(path.as_std_path(), aside).map_err(|err| io_error(&path, err)),
            );
            None
        });
        let pending = pending.unwrap_or_default();
        let had_pending = !pending.changes.is_empty();
        let mut list = pending.changes;
        let before = read_folder_toml::<Baseline>(&self.baseline_path()).unwrap_or_else(|err| {
            // An empty baseline with no stamp is the safe side: each disable in
            // the files counts, and no approval does.
            log_error("hook-trust.baseline", Err(err));
            Some(Baseline::default())
        });
        let now = self.read_files(before.as_ref())?;
        // With no baseline, nothing tells a decision from an old copy of one,
        // so nothing counts as a change.
        if let Some(before) = before
            && before.files != now
        {
            list.push(Change {
                before,
                now: now.clone(),
            });
        }
        Ok(Changes {
            list,
            had_pending,
            now,
        })
    }

    /// Move the changes into the store, under the lock. Return the store.
    fn sync(&self, state_dir: &Utf8Path, changes: &Changes) -> Result<States, HookTrustError> {
        let path = state_dir.join(STORE_FILE);
        let stamp = Stamp::of(&path);
        let before = read_store(state_dir)?;
        let mut store = before.clone();
        apply_changes(&mut store, stamp.as_ref(), &changes.list);
        // An empty store is written too. So a store that is absent is one that
        // the user deleted, and no baseline has a stamp that matches it. Equal
        // content is not written, because each write makes the older baselines
        // stale.
        if store != before || stamp.is_none() {
            let file = Store {
                hooks: StoreHooks {
                    state: store.clone(),
                },
            };
            write_toml(&path, &file)?;
        }
        if changes.had_pending {
            remove_file(&self.pending_path())?;
        }
        Ok(store)
    }

    /// Fill each unit that `config.toml` does not set from the store.
    fn fill_config(&self, store: &States) -> Result<(), HookTrustError> {
        if store.is_empty() {
            return Ok(());
        }
        let path = self.config_path();
        let mut config = read_config(&path)?.unwrap_or_default();
        let before = config.clone();
        if let Some(state) =
            child_table(&mut config, "hooks").and_then(|hooks| child_table(hooks, "state"))
        {
            for (key, entry) in store {
                if let Some(target) = child_table(state, &self.local_key(key)) {
                    fill_entry(target, entry);
                }
            }
        }
        if config == before {
            return Ok(());
        }
        write_toml(&path, &config)
    }
}

/// The changes of one session folder, oldest first.
#[derive(Debug, Default)]
struct Changes {
    list: Vec<Change>,
    had_pending: bool,
    /// The state of the files now.
    now: Files,
}

/// Move the hook decisions of a session that ended into the store. After an
/// error, the baseline stays as it is, so the next sync finds the same changes.
pub(crate) fn collect(home: &Utf8Path, state_dir: &Utf8Path) {
    let home = Home::new(home);
    let result = lock(state_dir).and_then(|_lock| {
        let changes = home.changes()?;
        home.sync(state_dir, &changes)?;
        home.write_baseline(Stamp::of(&state_dir.join(STORE_FILE)), changes.now)
    });
    log_error("hook-trust.collect", result);
}

/// Collect the decisions of a session folder before its files are composed
/// anew. The caller composes the files, then calls [`Composing::restore`].
///
/// The value holds the lock, and the folder has no baseline as long as it
/// lives. A session that is open in the same folder, or a start that dies
/// here, then never takes the composed file, which lacks the carried state,
/// for a file from which the user removed that state.
pub(crate) fn collect_before_compose<'a>(
    home: &'a Utf8Path,
    state_dir: &'a Utf8Path,
) -> Composing<'a> {
    let home = Home::new(home);
    let lock = lock(state_dir)
        .map_err(|err| log_error("hook-trust.collect", Err(err)))
        .ok();
    let changes = home.changes().unwrap_or_else(|err| {
        log_error("hook-trust.collect", Err(err));
        Changes::default()
    });
    // Without the lock, the store is only read. Each write replaces the file as
    // a whole, so the read finds one complete version.
    let stamp = Stamp::of(&state_dir.join(STORE_FILE));
    let synced = lock
        .as_ref()
        .map(|_| home.sync(state_dir, &changes))
        .and_then(|result| {
            result
                .map_err(|err| log_error("hook-trust.collect", Err(err)))
                .ok()
        });
    let (stamp, store) = if let Some(store) = synced {
        (Stamp::of(&state_dir.join(STORE_FILE)), store)
    } else {
        // The composition replaces the files that hold the changes, so keep
        // the changes for the next sync, and let them count for this start.
        if !changes.list.is_empty() {
            let pending = Pending {
                changes: changes.list.clone(),
            };
            log_error(
                "hook-trust.pending",
                write_toml(&home.pending_path(), &pending),
            );
        }
        let (current, mut store) = read_store(state_dir).map_or_else(
            |err| {
                log_error("hook-trust.collect", Err(err));
                (None, States::new())
            },
            |store| (stamp.clone(), store),
        );
        apply_changes(&mut store, current.as_ref(), &changes.list);
        (stamp, store)
    };
    log_error("hook-trust.collect", remove_file(&home.baseline_path()));
    Composing {
        home,
        store,
        stamp,
        armed: true,
        _lock: lock,
    }
}

/// A session folder between the collect and the end of its composition.
#[must_use = "the composed config.toml holds no carried state before `restore`"]
pub(crate) struct Composing<'a> {
    home: Home<'a>,
    store: States,
    /// The version of `store`.
    stamp: Option<Stamp>,
    /// Always true, except in a test that plays the death of the process.
    armed: bool,
    /// `None` if the lock was not free in time.
    _lock: Option<File>,
}

impl Composing<'_> {
    /// Fill the composed `config.toml` with the decisions of the store. A
    /// value that a configuration file of the user sets stays.
    pub(crate) fn restore(self) {
        log_error("hook-trust.restore", self.home.fill_config(&self.store));
    }
}

impl Drop for Composing<'_> {
    /// Write the baseline of the files as they are now. This also runs when
    /// the composition failed, so that a session that is open in the folder
    /// keeps a baseline.
    fn drop(&mut self) {
        if self.armed {
            let result = self
                .home
                .read_files(None)
                .and_then(|files| self.home.write_baseline(self.stamp.take(), files));
            log_error("hook-trust.baseline", result);
        }
    }
}

/// Apply the changes of one session folder to the store, unit by unit. A unit
/// that did not change says nothing about the store.
///
/// `stamp` is the version of the store. A session has no record of when the
/// user decided. So a change that lets a hook run counts only if the store is
/// still the one that the session started from. A change that stops a hook
/// always counts.
fn apply_changes(store: &mut States, stamp: Option<&Stamp>, changes: &[Change]) {
    for change in changes {
        let is_current = stamp.is_some() && change.before.stamp.as_ref() == stamp;
        apply_change(store, is_current, change);
    }
    store.retain(|_, entry| !entry.is_empty());
}

fn apply_change(store: &mut States, is_current: bool, change: &Change) {
    let none = Entry::default();
    let old_files = &change.before.files;
    // Removals go first, so that a decision that moved to another file stays.
    for (file, old_states) in old_files {
        let Some(new_states) = change.now.get(file) else {
            // A file that is gone is no decision about its hooks.
            continue;
        };
        for (key, old) in old_states {
            let new = new_states.get(key).unwrap_or(&none);
            let Some(stored) = store.get_mut(key) else {
                continue;
            };
            if old.enabled.is_some() && new.enabled.is_none() {
                // Without `enabled = false`, the hook is enabled.
                if is_current || stored.enabled != Some(false) {
                    stored.enabled = None;
                } else {
                    log_refused(key, "enabled");
                }
            }
            if old.trusted_hash.is_some() && new.trusted_hash.is_none() {
                stored.set_approval(&none);
            }
        }
    }
    for (file, new_states) in &change.now {
        let old_states = old_files.get(file);
        for (key, new) in new_states {
            let old = old_states
                .and_then(|states| states.get(key))
                .unwrap_or(&none);
            let stored = store.entry(key.clone()).or_default();
            if new.enabled.is_some() && new.enabled != old.enabled && new.enabled != stored.enabled
            {
                if is_current || new.enabled == Some(false) {
                    stored.enabled = new.enabled;
                } else {
                    log_refused(key, "enabled");
                }
            }
            if new.trusted_hash.is_some() && !new.same_approval(old) && !new.same_approval(stored) {
                if is_current {
                    stored.set_approval(new);
                } else {
                    log_refused(key, "trusted_hash");
                }
            }
        }
    }
}

fn log_refused(key: &str, unit: &'static str) {
    tracing::warn!(
        op = "hook-trust.collect",
        outcome = "refused",
        key,
        unit,
        "the store changed after the session started; Codex asks again"
    );
}

fn fill_entry(target: &mut toml::Table, entry: &Entry) {
    if let Some(enabled) = entry.enabled
        && !target.contains_key("enabled")
    {
        target.insert("enabled".to_owned(), toml::Value::Boolean(enabled));
    }
    // The two hashes are one unit. A hash of the store never completes a hash
    // of a configuration file.
    if target.contains_key("trusted_hash") || target.contains_key("trusted_content_hash") {
        return;
    }
    for (name, hash) in [
        ("trusted_hash", &entry.trusted_hash),
        ("trusted_content_hash", &entry.trusted_content_hash),
    ] {
        if let Some(hash) = hash {
            target.insert(name.to_owned(), toml::Value::String(hash.clone()));
        }
    }
}

/// The table `name` of `parent`, new if it is absent. `None` if the user gave
/// the name another type, which Codex then reports.
fn child_table<'t>(parent: &'t mut toml::Table, name: &str) -> Option<&'t mut toml::Table> {
    parent
        .entry(name.to_owned())
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
}

fn read_store(state_dir: &Utf8Path) -> Result<States, HookTrustError> {
    let path = state_dir.join(STORE_FILE);
    let store: Store = match secure_file_read(&path) {
        Ok(bytes) => parse(&path, &bytes)?,
        Err(AuthError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
            Store::default()
        }
        Err(err) => return Err(err.into()),
    };
    // A user can edit the store by hand, so it gets the same filter.
    Ok(store
        .hooks
        .state
        .into_iter()
        .map(|(key, entry)| {
            let entry = entry.without_unsafe_approval(&key);
            (key, entry)
        })
        .filter(|(_, entry)| !entry.is_empty())
        .collect())
}

/// Read a file of this module in a session folder. A copy or a restore can
/// change its mode, which is harmless, because only the user can enter the
/// folder.
fn read_folder_toml<T: serde::de::DeserializeOwned>(
    path: &Utf8Path,
) -> Result<Option<T>, HookTrustError> {
    crate::adapters::fs::secure_read(path)
        .map_err(AuthError::from)?
        .map(|bytes| parse(path, &bytes))
        .transpose()
}

/// Read a configuration file of Codex.
fn read_config(path: &Utf8Path) -> Result<Option<toml::Table>, HookTrustError> {
    match std::fs::read(path.as_std_path()) {
        Ok(bytes) => parse(path, &bytes).map(Some),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(io_error(path, source)),
    }
}

/// The error names only the path, because the message of the parser quotes
/// the file, which can hold a secret.
fn parse<T: serde::de::DeserializeOwned>(
    path: &Utf8Path,
    bytes: &[u8],
) -> Result<T, HookTrustError> {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| toml::from_str(text).ok())
        .ok_or_else(|| HookTrustError::Parse {
            path: path.to_path_buf(),
        })
}

fn write_toml<T: Serialize>(path: &Utf8Path, value: &T) -> Result<(), HookTrustError> {
    let text = toml::to_string_pretty(value).map_err(|source| HookTrustError::Serialize {
        path: path.to_path_buf(),
        source,
    })?;
    crate::adapters::fs::atomic_write(path, text.as_bytes()).map_err(AuthError::from)?;
    Ok(())
}

fn remove_file(path: &Utf8Path) -> Result<(), HookTrustError> {
    match std::fs::remove_file(path.as_std_path()) {
        Err(source) if source.kind() != std::io::ErrorKind::NotFound => Err(io_error(path, source)),
        _ => Ok(()),
    }
}

/// Take the lock, or fail after `LOCK_WAIT`. It ends when the file is dropped.
fn lock(state_dir: &Utf8Path) -> Result<File, HookTrustError> {
    ensure_owned_dir_0700(state_dir)?;
    let path = state_dir.join(LOCK_FILE);
    let failed = |source| HookTrustError::Lock {
        path: path.clone(),
        source,
    };
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(path.as_std_path())
        .map_err(failed)?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(file),
            Err(errno)
                if (errno == rustix::io::Errno::WOULDBLOCK || errno == rustix::io::Errno::INTR)
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(errno) => return Err(failed(errno.into())),
        }
    }
}

fn io_error(path: &Utf8Path, source: std::io::Error) -> HookTrustError {
    HookTrustError::File(AuthError::Io {
        path: path.to_path_buf(),
        source,
    })
}

fn log_error(op: &'static str, result: Result<(), HookTrustError>) {
    if let Err(err) = result {
        tracing::warn!(
            op,
            status = "error",
            err.kind = err.kind(),
            err = %err,
            path = %err.path(),
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const STORED: &str = "$CODEX_HOME/config.toml:stop:0:0";

    fn trusted(home: &Utf8Path, hash: &str) -> String {
        format!("[hooks.state.\"{home}/config.toml:stop:0:0\"]\ntrusted_hash = \"{hash}\"\n")
    }

    fn folders(td: &tempfile::TempDir) -> (Utf8PathBuf, Utf8PathBuf) {
        let base = Utf8PathBuf::from_path_buf(td.path().canonicalize().unwrap()).unwrap();
        let (home, state_dir) = (base.join("home"), base.join("state"));
        std::fs::create_dir(&home).unwrap();
        (home, state_dir)
    }

    fn start(home: &Utf8Path, state_dir: &Utf8Path) {
        let composing = collect_before_compose(home, state_dir);
        std::fs::write(home.join("config.toml"), "").unwrap();
        composing.restore();
    }

    #[test]
    fn start_that_dies_in_the_composition_removes_nothing() {
        let td = tempfile::tempdir().unwrap();
        let (home, state_dir) = folders(&td);
        start(&home, &state_dir);
        std::fs::write(home.join("config.toml"), trusted(&home, "h1")).unwrap();
        collect(&home, &state_dir);

        let mut composing = collect_before_compose(&home, &state_dir);
        std::fs::write(home.join("config.toml"), "").unwrap();
        // The kernel drops the lock of a process that died, and the drop does
        // not run.
        composing.armed = false;
        drop(composing);

        collect(&home, &state_dir);
        let store = read_store(&state_dir).unwrap();
        assert_eq!(store[STORED].trusted_hash.as_deref(), Some("h1"));
    }

    #[test]
    fn home_behind_a_symlink_maps_both_forms_and_restores_the_canonical_one() {
        let td = tempfile::tempdir().unwrap();
        let (real, _) = folders(&td);
        let link = real.with_file_name("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let home = Home::new(&link);
        for form in [&real, &link] {
            assert_eq!(
                home.stored_key(&format!("{form}/config.toml:stop:0:0")),
                STORED
            );
        }
        assert_eq!(
            home.local_key(STORED),
            format!("{real}/config.toml:stop:0:0")
        );
        let sibling = format!("{real}-other/config.toml:stop:0:0");
        assert_eq!(home.stored_key(&sibling), sibling);
    }
}
