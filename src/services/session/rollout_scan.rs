//! Search in the conversations of the registered accounts.
//!
//! What this is: a scan of the group folders for the rollout of an id and for
//! the current names of conversations.
//! What this is not: the thread index of the wrapper, see `thread_index`.

use camino::{Utf8Path, Utf8PathBuf};

use crate::services::account::AccountId;

pub(crate) struct RolloutOwner {
    pub(crate) account: AccountId,
    pub(crate) group_id: String,
    pub(crate) session_dir: Utf8PathBuf,
    pub(crate) rollout_path: Utf8PathBuf,
    /// The rollout stands in `archived_sessions/`.
    pub(crate) archived: bool,
}

/// The first path that a scan could not read. A conversation that the scan does
/// not find then possibly still exists there.
#[derive(Debug, Default)]
pub(crate) struct Unreadable(pub(crate) Option<(Utf8PathBuf, std::io::Error)>);

impl Unreadable {
    /// A missing path holds no conversation, and neither does a file in the
    /// place of a folder.
    fn note(&mut self, path: &Utf8Path, err: std::io::Error) {
        use std::io::ErrorKind::{NotADirectory, NotFound};
        if matches!(err.kind(), NotFound | NotADirectory) {
            return;
        }
        tracing::warn!(op = "rollout_scan.read", path = %path, err = %err);
        self.0.get_or_insert_with(|| (path.to_owned(), err));
    }

    fn read_dir(&mut self, dir: &Utf8Path) -> Vec<std::fs::DirEntry> {
        let mut found = Vec::new();
        match std::fs::read_dir(dir.as_std_path()) {
            Ok(entries) => {
                for entry in entries {
                    match entry {
                        Ok(entry) => found.push(entry),
                        Err(err) => self.note(dir, err),
                    }
                }
            }
            Err(err) => self.note(dir, err),
        }
        found
    }
}

const MAX_FALLBACK_FILES: usize = 64;
const MAX_FALLBACK_BYTES: usize = 16 * 1024;

pub(crate) fn find_owner(
    root: &Utf8Path,
    account_ids: &[AccountId],
    thread_id: &str,
    unreadable: &mut Unreadable,
) -> Option<RolloutOwner> {
    // The content-fallback budget is shared across the whole walk so a large
    // multi-account/multi-group tree cannot multiply the scan cost.
    let mut fallback_budget = MAX_FALLBACK_FILES;
    for account in account_ids {
        for group_id in group_ids(root, account, unreadable) {
            if let Some(owner) = scan_group(
                root,
                account,
                &group_id,
                thread_id,
                &mut fallback_budget,
                unreadable,
            ) {
                return Some(owner);
            }
        }
    }
    None
}

fn group_ids(root: &Utf8Path, account: &AccountId, unreadable: &mut Unreadable) -> Vec<String> {
    let groups_dir = root.join("accounts").join(account.as_str()).join("groups");
    unreadable
        .read_dir(&groups_dir)
        .into_iter()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
}

/// Find the rollout of a conversation in one group of one account.
pub(crate) fn find_in_group(
    root: &Utf8Path,
    account: &AccountId,
    group_id: &str,
    thread_id: &str,
    unreadable: &mut Unreadable,
) -> Option<RolloutOwner> {
    let mut fallback_budget = MAX_FALLBACK_FILES;
    scan_group(
        root,
        account,
        group_id,
        thread_id,
        &mut fallback_budget,
        unreadable,
    )
}

fn scan_group(
    root: &Utf8Path,
    account: &AccountId,
    group_id: &str,
    thread_id: &str,
    fallback_budget: &mut usize,
    unreadable: &mut Unreadable,
) -> Option<RolloutOwner> {
    let session_dir = group_dir(root, account, group_id);
    // Active rollouts stand in date folders, archived ones directly in theirs.
    for (folder, depth, archived) in [("sessions", 3, false), ("archived_sessions", 0, true)] {
        let found = walk(&session_dir.join(folder), depth, unreadable, &mut |path| {
            is_rollout_of(path, thread_id, fallback_budget)
        });
        if let Some(rollout_path) = found {
            return Some(RolloutOwner {
                account: account.clone(),
                group_id: group_id.to_owned(),
                session_dir,
                rollout_path,
                archived,
            });
        }
    }
    None
}

fn group_dir(root: &Utf8Path, account: &AccountId, group_id: &str) -> Utf8PathBuf {
    root.join("accounts")
        .join(account.as_str())
        .join("groups")
        .join(group_id)
}

/// Return the first file that matches, `depth` folders below `dir`.
fn walk(
    dir: &Utf8Path,
    depth: usize,
    unreadable: &mut Unreadable,
    matches: &mut impl FnMut(&Utf8Path) -> bool,
) -> Option<Utf8PathBuf> {
    for entry in unreadable.read_dir(dir) {
        let Ok(path) = Utf8PathBuf::try_from(entry.path()) else {
            continue;
        };
        if depth > 0 {
            if let Some(found) = walk(&path, depth - 1, unreadable, matches) {
                return Some(found);
            }
        } else if matches(&path) {
            return Some(path);
        }
    }
    None
}

fn is_rollout_of(path: &Utf8Path, thread_id: &str, fallback_budget: &mut usize) -> bool {
    let Some((name, compressed)) = path.file_name().and_then(rollout_name) else {
        return false;
    };
    // Codex ends the name with the id. The contents of such a file can hold the
    // id of another conversation, so only the name counts.
    if let Some(own_id) = trailing_uuid(name) {
        return own_id == thread_id;
    }
    // Exact trailing segment, so a truncated or mistyped id cannot match.
    if name
        .strip_suffix(thread_id)
        .is_some_and(|prefix| prefix.ends_with('-'))
    {
        return true;
    }
    if compressed || *fallback_budget == 0 {
        return false;
    }
    *fallback_budget -= 1;
    file_contains_thread_id(path, thread_id)
}

/// The name of a rollout without its extension, and whether codex compressed it.
fn rollout_name(file_name: &str) -> Option<(&str, bool)> {
    if !file_name.starts_with("rollout-") {
        return None;
    }
    if let Some(name) = file_name.strip_suffix(".jsonl.zst") {
        return Some((name, true));
    }
    file_name
        .strip_suffix(".jsonl")
        .or_else(|| file_name.strip_suffix(".JSONL"))
        .map(|name| (name, false))
}

fn trailing_uuid(name: &str) -> Option<&str> {
    let id = name.get(name.len().checked_sub(UUID_LEN)?..)?;
    is_uuid(id).then_some(id)
}

const UUID_LEN: usize = 36;

/// Codex reads a text of this form as an id and any other text as a name.
pub(crate) fn is_uuid(text: &str) -> bool {
    text.len() == UUID_LEN
        && text.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// A conversation that has the wanted name.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NamedThread {
    pub(crate) thread_id: String,
    pub(crate) account: AccountId,
    pub(crate) group_id: String,
}

/// Find every conversation whose current name is `name`, one entry per id.
///
/// Codex appends a line to `session_index.jsonl` at each rename, so the last
/// line of an id holds its current name.
pub(crate) fn find_by_name(
    root: &Utf8Path,
    account_ids: &[AccountId],
    name: &str,
    unreadable: &mut Unreadable,
) -> Vec<NamedThread> {
    let mut found: Vec<NamedThread> = Vec::new();
    for account in account_ids {
        for group_id in group_ids(root, account, unreadable) {
            let index = group_dir(root, account, &group_id).join("session_index.jsonl");
            for thread_id in ids_with_name(&index, name, unreadable) {
                let thread = NamedThread {
                    thread_id,
                    account: account.clone(),
                    group_id: group_id.clone(),
                };
                match found
                    .iter_mut()
                    .find(|known| known.thread_id == thread.thread_id)
                {
                    None => found.push(thread),
                    // Two indexes hold the id. The rollout shows the owner.
                    Some(known) if !has_rollout(root, known) && has_rollout(root, &thread) => {
                        *known = thread;
                    }
                    Some(_) => {}
                }
            }
        }
    }
    found
}

fn has_rollout(root: &Utf8Path, thread: &NamedThread) -> bool {
    find_in_group(
        root,
        &thread.account,
        &thread.group_id,
        &thread.thread_id,
        &mut Unreadable::default(),
    )
    .is_some()
}

fn ids_with_name(index: &Utf8Path, name: &str, unreadable: &mut Unreadable) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Line {
        id: String,
        thread_name: String,
    }

    let bytes = match std::fs::read(index.as_std_path()) {
        Ok(bytes) => bytes,
        Err(err) => {
            unreadable.note(index, err);
            return Vec::new();
        }
    };
    let mut names = std::collections::BTreeMap::new();
    for line in bytes.split(|byte| *byte == b'\n') {
        if let Ok(line) = serde_json::from_slice::<Line>(line) {
            names.insert(line.id, line.thread_name);
        }
    }
    names
        .into_iter()
        .filter_map(|(id, current)| (current == name).then_some(id))
        .collect()
}

fn file_contains_thread_id(path: &Utf8Path, thread_id: &str) -> bool {
    let Ok(metadata) = std::fs::metadata(path.as_std_path()) else {
        tracing::debug!(op = "rollout_scan.metadata", path = %path, "metadata failed");
        return false;
    };
    let max = u64::try_from(MAX_FALLBACK_BYTES).unwrap_or(u64::MAX);
    if metadata.len() > max {
        return false;
    }
    match std::fs::read_to_string(path.as_std_path()) {
        // Match the id only as a complete JSON string value (`"<id>"`), not as a
        // raw substring, so a partial id cannot match inside a longer field.
        Ok(text) => text.contains(&format!("\"{thread_id}\"")),
        Err(err) => {
            tracing::warn!(op = "rollout_scan.read_file", path = %path, err = %err);
            false
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn find_owner(root: &Utf8Path, accounts: &[AccountId], id: &str) -> Option<RolloutOwner> {
        super::find_owner(root, accounts, id, &mut Unreadable::default())
    }

    fn find_by_name(root: &Utf8Path, accounts: &[AccountId], name: &str) -> Vec<NamedThread> {
        super::find_by_name(root, accounts, name, &mut Unreadable::default())
    }

    fn utf8(path: std::path::PathBuf) -> Utf8PathBuf {
        Utf8PathBuf::try_from(path).unwrap()
    }

    fn plant_rollout(
        root: &Utf8Path,
        account: &str,
        group: &str,
        file: &str,
        body: &str,
    ) -> Utf8PathBuf {
        let path = root
            .join("accounts")
            .join(account)
            .join("groups")
            .join(group)
            .join("sessions/2026/06/03")
            .join(file);
        std::fs::create_dir_all(path.parent().unwrap().as_std_path()).unwrap();
        std::fs::write(path.as_std_path(), body).unwrap();
        path
    }

    #[test]
    fn finds_owner_by_filename_match() {
        let tmp = tempfile::tempdir().unwrap();
        let root = utf8(tmp.path().to_path_buf());
        let thread_id = "thread-hit";
        let path = plant_rollout(
            &root,
            "work",
            "stable",
            &format!("rollout-2026-06-03-{thread_id}.jsonl"),
            "{}\n",
        );
        plant_rollout(&root, "personal", "stable", "rollout-else.jsonl", "{}\n");

        let owner = find_owner(
            &root,
            &["personal".parse().unwrap(), "work".parse().unwrap()],
            thread_id,
        )
        .unwrap();
        assert_eq!(owner.account.as_str(), "work");
        assert_eq!(owner.group_id, "stable");
        assert_eq!(owner.rollout_path, path);
    }

    #[test]
    fn returns_none_on_miss() {
        let tmp = tempfile::tempdir().unwrap();
        let root = utf8(tmp.path().to_path_buf());
        plant_rollout(&root, "work", "stable", "rollout-other.jsonl", "{}\n");
        assert!(find_owner(&root, &["work".parse().unwrap()], "missing").is_none());
    }

    #[test]
    fn content_fallback_finds_thread() {
        let tmp = tempfile::tempdir().unwrap();
        let root = utf8(tmp.path().to_path_buf());
        plant_rollout(
            &root,
            "work",
            "stable",
            "rollout-other.jsonl",
            "{\"thread_id\":\"content-thread\"}\n",
        );
        let owner = find_owner(&root, &["work".parse().unwrap()], "content-thread").unwrap();
        assert_eq!(owner.account.as_str(), "work");
    }

    #[test]
    fn malformed_dirs_are_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let root = utf8(tmp.path().to_path_buf());
        let bad = root.join("accounts/work/groups/stable/sessions/2026/06");
        std::fs::create_dir_all(bad.as_std_path()).unwrap();
        std::fs::write(bad.join("03").as_std_path(), "not a dir").unwrap();
        let mut unreadable = Unreadable::default();
        let accounts = ["work".parse().unwrap()];
        assert!(super::find_owner(&root, &accounts, "missing", &mut unreadable).is_none());
        assert!(unreadable.0.is_none(), "a stray file hides no conversation");
    }

    #[test]
    fn truncated_id_does_not_substring_match_filename() {
        // A mistyped/truncated id that is a substring of a real UUID must NOT
        // recover the unrelated owner.
        let tmp = tempfile::tempdir().unwrap();
        let root = utf8(tmp.path().to_path_buf());
        let full = "019e8e4f-8428-70d3-8f18-d263b73f739d";
        plant_rollout(
            &root,
            "work",
            "stable",
            &format!("rollout-2026-06-03-{full}.jsonl"),
            "{}\n",
        );
        let accounts = ["work".parse().unwrap()];
        // Truncated prefix of the real UUID: rejected.
        assert!(find_owner(&root, &accounts, "019e8e4f-8428").is_none());
        // A bare interior fragment: rejected.
        assert!(find_owner(&root, &accounts, "70d3").is_none());
        // The exact id: still recovered.
        assert!(find_owner(&root, &accounts, full).is_some());
    }

    #[test]
    fn content_fallback_rejects_partial_id() {
        // The fallback must match a complete quoted JSON value, not a substring.
        let tmp = tempfile::tempdir().unwrap();
        let root = utf8(tmp.path().to_path_buf());
        plant_rollout(
            &root,
            "work",
            "stable",
            "rollout-other.jsonl",
            "{\"thread_id\":\"019e8e4f-full-uuid-value\"}\n",
        );
        let accounts = ["work".parse().unwrap()];
        assert!(find_owner(&root, &accounts, "019e8e4f").is_none());
        assert!(find_owner(&root, &accounts, "019e8e4f-full-uuid-value").is_some());
    }

    #[test]
    fn find_in_group_checks_single_group() {
        let tmp = tempfile::tempdir().unwrap();
        let root = utf8(tmp.path().to_path_buf());
        plant_rollout(
            &root,
            "work",
            "stable",
            "rollout-2026-06-03-owned.jsonl",
            "{}\n",
        );
        let account: AccountId = "work".parse().unwrap();
        assert!(
            find_in_group(
                &root,
                &account,
                "stable",
                "owned",
                &mut Unreadable::default()
            )
            .is_some()
        );
        assert!(
            find_in_group(
                &root,
                &account,
                "other",
                "owned",
                &mut Unreadable::default()
            )
            .is_none()
        );
    }

    const ID: &str = "019e8e4f-8428-70d3-8f18-d263b73f739d";
    const OTHER_ID: &str = "019e8e50-8428-70d3-8f18-d263b73f7300";

    #[test]
    fn finds_compressed_rollout() {
        let tmp = tempfile::tempdir().unwrap();
        let root = utf8(tmp.path().to_path_buf());
        plant_rollout(
            &root,
            "work",
            "stable",
            &format!("rollout-2026-06-03T10-00-00-{ID}.jsonl.zst"),
            "",
        );
        let owner = find_owner(&root, &["work".parse().unwrap()], ID).unwrap();
        assert_eq!(owner.group_id, "stable");
        assert!(!owner.archived);
    }

    #[test]
    fn finds_archived_rollout() {
        let tmp = tempfile::tempdir().unwrap();
        let root = utf8(tmp.path().to_path_buf());
        let dir = root.join("accounts/work/groups/stable/archived_sessions");
        std::fs::create_dir_all(dir.as_std_path()).unwrap();
        let file = dir.join(format!("rollout-2026-06-03T10-00-00-{ID}.jsonl"));
        std::fs::write(file.as_std_path(), "{}\n").unwrap();
        let owner = find_owner(&root, &["work".parse().unwrap()], ID).unwrap();
        assert_eq!(owner.rollout_path, file);
        assert!(owner.archived);
    }

    #[test]
    fn contents_of_another_conversation_do_not_match() {
        // A fork records the id of its parent, and the role of a message is a
        // quoted text like a name.
        let tmp = tempfile::tempdir().unwrap();
        let root = utf8(tmp.path().to_path_buf());
        plant_rollout(
            &root,
            "work",
            "stable",
            &format!("rollout-2026-06-03T10-00-00-{OTHER_ID}.jsonl"),
            &format!("{{\"forked_from_id\":\"{ID}\",\"role\":\"user\"}}\n"),
        );
        let accounts = ["work".parse().unwrap()];
        assert!(find_owner(&root, &accounts, ID).is_none());
        assert!(find_owner(&root, &accounts, "user").is_none());
        // The last segment of an id is no id.
        assert!(find_owner(&root, &accounts, "d263b73f7300").is_none());
    }

    fn write_names(root: &Utf8Path, account: &str, group: &str, lines: &[(&str, &str)]) {
        use std::fmt::Write as _;

        let dir = root
            .join("accounts")
            .join(account)
            .join("groups")
            .join(group);
        std::fs::create_dir_all(dir.as_std_path()).unwrap();
        let mut text = String::from("not json\n");
        for (id, name) in lines {
            writeln!(
                text,
                "{{\"id\":\"{id}\",\"thread_name\":\"{name}\",\"updated_at\":\"x\"}}"
            )
            .unwrap();
        }
        std::fs::write(dir.join("session_index.jsonl").as_std_path(), text).unwrap();
    }

    #[test]
    fn find_by_name_reads_the_last_name_of_each_id() {
        let tmp = tempfile::tempdir().unwrap();
        let root = utf8(tmp.path().to_path_buf());
        write_names(
            &root,
            "work",
            "stable",
            &[(ID, "old"), (OTHER_ID, "new"), (ID, "new")],
        );
        let accounts = ["work".parse().unwrap()];
        assert_eq!(find_by_name(&root, &accounts, "old").len(), 0);
        let ids: Vec<_> = find_by_name(&root, &accounts, "new")
            .into_iter()
            .map(|thread| thread.thread_id)
            .collect();
        assert_eq!(ids, [ID, OTHER_ID]);
    }

    #[test]
    fn find_by_name_takes_the_group_with_the_rollout() {
        let tmp = tempfile::tempdir().unwrap();
        let root = utf8(tmp.path().to_path_buf());
        for account in ["a", "b", "c"] {
            write_names(&root, account, "stable", &[(ID, "talk")]);
        }
        plant_rollout(&root, "b", "stable", &format!("rollout-{ID}.jsonl"), "{}\n");
        let accounts = ["a", "b", "c"].map(|account| account.parse().unwrap());
        assert_eq!(
            find_by_name(&root, &accounts, "talk"),
            [NamedThread {
                thread_id: ID.to_owned(),
                account: "b".parse().unwrap(),
                group_id: "stable".to_owned(),
            }]
        );
    }

    #[test]
    fn is_uuid_accepts_only_the_form_of_an_id() {
        assert!(is_uuid(ID));
        assert!(!is_uuid(""));
        assert!(!is_uuid("my-talk"));
        assert!(!is_uuid(&ID[1..]));
        assert!(!is_uuid(&ID.replace('-', "a")));
    }
}
