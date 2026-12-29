#![allow(clippy::unwrap_used)]
#![allow(missing_docs)]

//! Each command that names a conversation runs in the account and the group of
//! that conversation. The conversations here belong to `beta/own`, and the
//! automatic choice takes another account.

mod support;

use std::path::PathBuf;
use support::TestEnv;

const ID: &str = "019e8e4f-8428-70d3-8f18-d263b73f739d";
const OTHER_ID: &str = "019e8e50-8428-70d3-8f18-d263b73f7300";
const UNKNOWN_ID: &str = "019e8e51-8428-70d3-8f18-d263b73f7311";
const NAME: &str = "my-talk";

fn new_env() -> TestEnv {
    let env = TestEnv::new();
    env.make_fake_codex();
    env.seed_account("beta", "{\"token\":\"beta\"}\n");
    env.seed_account("alpha", "{\"token\":\"alpha\"}\n");
    // `beta` has the least quota left, so the automatic choice avoids it.
    for (account, left) in [("default", 90.0), ("alpha", 80.0), ("beta", 10.0)] {
        env.write_quota_cache(
            account,
            &format!(
                r#"{{"fetched_at_unix":4102444800,"ttl_secs":30,"body":{{"kind":"ok",
                "five_hour":{{"percent_left":{left},"reset_at_unix":4102448400}},
                "weekly":{{"percent_left":{left},"reset_at_unix":4103053200}}}}}}"#
            ),
        );
    }
    let selected = codex_home(&env, &["exec", "hi"]);
    assert_ne!(selected, owner_dir(&env), "the control must not hit beta");
    assert!(!selected.to_string_lossy().contains("/beta/"));
    env
}

fn owner_dir(env: &TestEnv) -> PathBuf {
    env.named_group_dir("beta", "own")
}

fn cmd(env: &TestEnv, args: &[&str]) -> assert_cmd::Command {
    let mut cmd = env.cmd();
    cmd.env("CODEX_SESSION_GROUP", "cur").args(args);
    cmd
}

/// `CODEX_HOME` of the dry run of a codex command.
fn codex_home(env: &TestEnv, args: &[&str]) -> PathBuf {
    let mut full = vec!["--dry-run", "--"];
    full.extend(args);
    let assert = cmd(env, &full).assert().success();
    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    let home = stdout
        .lines()
        .find_map(|line| line.trim().split_once("CODEX_HOME=").map(|(_, home)| home))
        .unwrap();
    PathBuf::from(home)
}

#[track_caller]
fn assert_owner(env: &TestEnv, args: &[&str]) {
    assert_eq!(codex_home(env, args), owner_dir(env), "command: {args:?}");
}

/// Exit 75, with no start of the child. Returns stderr.
#[track_caller]
fn assert_refused(env: &TestEnv, args: &[&str]) -> String {
    let mut full = vec!["--"];
    full.extend(args);
    let assert = cmd(env, &full).assert().failure().code(75);
    assert!(!env.argv_file.exists(), "the child started for {args:?}");
    String::from_utf8(assert.get_output().stderr.clone()).unwrap()
}

/// Run the command with the stub child and return the argv that it got.
fn child_argv(env: &TestEnv, args: &[&str]) -> Vec<String> {
    let mut full = vec!["--"];
    full.extend(args);
    cmd(env, &full).assert().success();
    env.argv()
}

fn write_file(path: &std::path::Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

fn add_rollout(env: &TestEnv, account: &str, group: &str, id: &str, cwd: &str) {
    write_file(
        &env.named_group_dir(account, group).join(format!(
            "sessions/2026/12/20/rollout-2026-12-20T10-00-00-{id}.jsonl"
        )),
        &format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"{cwd}\"}}}}\n"
        ),
    );
}

fn rename(env: &TestEnv, account: &str, group: &str, id: &str, name: &str) {
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(
            env.named_group_dir(account, group)
                .join("session_index.jsonl"),
        )
        .unwrap();
    writeln!(
        file,
        "{{\"id\":\"{id}\",\"thread_name\":\"{name}\",\"updated_at\":\"2026-12-20T10:00:00Z\"}}"
    )
    .unwrap();
}

/// Write the thread index. Each entry is an id and a group of `beta`.
fn write_index(env: &TestEnv, entries: &[(&str, &str)]) {
    let lines: Vec<_> = entries
        .iter()
        .map(|(id, group)| {
            format!(
                "{{\"thread-id\":\"{id}\",\"account\":\"beta\",\"group-id\":\"{group}\",\
                \"cwd\":\"/\",\"created-at\":\"2026-12-20T10:00:00Z\"}}\n"
            )
        })
        .collect();
    write_file(
        &env.state_session_root().join("thread-index.jsonl"),
        &lines.concat(),
    );
}

/// An environment with the conversation `ID` in `beta/own`.
fn env_with_conversation() -> TestEnv {
    let env = new_env();
    add_rollout(&env, "beta", "own", ID, "/elsewhere");
    env
}

fn env_with_name() -> TestEnv {
    let env = env_with_conversation();
    rename(&env, "beta", "own", ID, NAME);
    env
}

#[test]
fn queue_thread_routes_to_owner() {
    let env = env_with_conversation();
    let attached = format!("--thread={ID}");
    assert_owner(&env, &["queue", &attached, "--message=x"]);
    assert_owner(&env, &["queue", "--message=x", &attached]);
    assert_owner(&env, &["queue", "--thread", ID, "--message", "x"]);
    assert_owner(&env, &["queue", "--message", "x", "--thread", ID]);
}

#[test]
fn fork_exec_fork_archive_unarchive_delete_route_to_owner() {
    let env = env_with_conversation();
    for args in [
        &["fork", ID][..],
        &["exec", "fork", ID],
        &["archive", ID],
        &["unarchive", ID],
        &["delete", ID],
        &["delete", "--force", ID],
    ] {
        assert_owner(&env, args);
    }
}

#[test]
fn resume_with_options_before_the_id_routes_to_owner() {
    let env = env_with_conversation();
    for args in [
        &["resume", "-m", "x", ID][..],
        &["exec", "resume", "--json", ID],
        &["e", "resume", ID],
        &["-m", "x", "resume", ID],
    ] {
        assert_owner(&env, args);
    }
}

#[test]
fn migrate_rollouts_routes_to_owner() {
    let env = env_with_conversation();
    add_rollout(&env, "beta", "own", OTHER_ID, "/elsewhere");
    assert_owner(&env, &["migrate-rollouts", "--thread", ID]);
    assert_owner(
        &env,
        &[
            "migrate-rollouts",
            &format!("--thread={ID}"),
            "--thread",
            OTHER_ID,
        ],
    );
}

#[test]
fn migrate_rollouts_with_two_owners_fails() {
    let env = env_with_conversation();
    add_rollout(&env, "beta", "second", OTHER_ID, "/elsewhere");
    let stderr = assert_refused(
        &env,
        &["migrate-rollouts", "--thread", ID, "--thread", OTHER_ID],
    );
    assert!(stderr.contains("the conversations have different owners"));
    assert!(stderr.contains(&format!("{ID} (account beta, group own)")));
    assert!(stderr.contains(&format!("{OTHER_ID} (account beta, group second)")));
}

#[test]
fn unknown_id_fails_and_starts_no_child() {
    let env = env_with_conversation();
    for args in [
        &["resume", UNKNOWN_ID][..],
        &["resume", "-m", "x", UNKNOWN_ID],
        &["exec", "resume", UNKNOWN_ID],
        &["e", "resume", UNKNOWN_ID],
        &["fork", UNKNOWN_ID],
        &["exec", "fork", UNKNOWN_ID],
        &["queue", "--thread", UNKNOWN_ID, "--message", "x"],
        &["archive", UNKNOWN_ID],
        &["unarchive", UNKNOWN_ID],
        &["delete", UNKNOWN_ID],
        &["delete", "--force", UNKNOWN_ID],
        &["migrate-rollouts", "--thread", UNKNOWN_ID],
        &["migrate-rollouts", "--thread", ID, "--thread", UNKNOWN_ID],
    ] {
        let stderr = assert_refused(&env, args);
        assert!(
            stderr.contains(&format!("no conversation `{UNKNOWN_ID}`")),
            "command: {args:?}, stderr: {stderr}"
        );
    }
}

#[test]
fn name_routes_to_owner() {
    let env = env_with_name();
    for args in [
        &["resume", NAME][..],
        &["exec", "resume", NAME],
        &["fork", NAME],
        &["exec", "fork", NAME],
        &["queue", "--thread", NAME, "--message", "x"],
        &["archive", NAME],
        &["unarchive", NAME],
        &["delete", NAME],
        &["delete", "--force", NAME],
    ] {
        assert_owner(&env, args);
    }
}

#[test]
fn renamed_conversation_uses_the_last_name() {
    let env = env_with_name();
    rename(&env, "beta", "own", ID, "new-talk");
    assert_owner(&env, &["resume", "new-talk"]);
    let stderr = assert_refused(&env, &["resume", NAME]);
    assert!(stderr.contains("no conversation `my-talk`"));
    assert!(stderr.contains("a name is known only after a rename"));
}

#[test]
fn ambiguous_name_lists_the_ids() {
    let env = env_with_name();
    add_rollout(&env, "alpha", "own", OTHER_ID, "/elsewhere");
    rename(&env, "alpha", "own", OTHER_ID, NAME);
    for args in [&["resume", NAME][..], &["queue", "--thread", NAME]] {
        let stderr = assert_refused(&env, args);
        assert!(stderr.contains("conversation name `my-talk` is ambiguous"));
        assert!(stderr.contains(&format!("{ID} (account beta, group own)")));
        assert!(stderr.contains(&format!("{OTHER_ID} (account alpha, group own)")));
    }
    // An id stays exact.
    assert_owner(&env, &["resume", ID]);
}

#[test]
fn name_is_replaced_by_its_id() {
    let env = env_with_name();
    for (args, expected) in [
        (
            &["resume", "-m", "x", NAME][..],
            &["resume", "-m", "x", ID][..],
        ),
        (
            &["exec", "resume", NAME, "hi"],
            &["exec", "resume", ID, "hi"],
        ),
        (&["fork", NAME], &["fork", ID]),
        (&["exec", "fork", NAME, "hi"], &["exec", "fork", ID, "hi"]),
        (&["queue", "--thread", NAME], &["queue", "--thread", ID]),
        (&["archive", NAME], &["archive", ID]),
        (&["unarchive", NAME], &["unarchive", ID]),
        (&["delete", NAME], &["delete", ID]),
        (&["delete", "--force", NAME], &["delete", "--force", NAME]),
    ] {
        assert_eq!(child_argv(&env, args), expected);
        assert_owner(&env, args);
    }
}

/// The conversation `ID` comes from `exec` and has the name. The first message of
/// the interactive conversation `OTHER_ID` in the same group is the same text, and
/// codex takes a first message as a name.
fn env_with_first_message_like_the_name() -> TestEnv {
    let env = new_env();
    for (id, source, message) in [(ID, "exec", "hello"), (OTHER_ID, "cli", NAME)] {
        write_file(
            &owner_dir(&env).join(format!(
                "sessions/2026/12/20/rollout-2026-12-20T10-00-00-{id}.jsonl"
            )),
            &format!(
                "{{\"type\":\"session_meta\",\
                \"payload\":{{\"id\":\"{id}\",\"source\":\"{source}\"}}}}\n\
                {{\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\
                \"message\":\"{message}\"}}}}\n"
            ),
        );
    }
    rename(&env, "beta", "own", ID, NAME);
    env
}

#[test]
fn delete_and_archive_name_the_renamed_conversation() {
    let env = env_with_first_message_like_the_name();
    assert_eq!(child_argv(&env, &["delete", NAME]), ["delete", ID]);
    assert_eq!(child_argv(&env, &["archive", NAME]), ["archive", ID]);
}

#[test]
fn queue_names_the_renamed_conversation_when_it_is_archived() {
    let env = env_with_first_message_like_the_name();
    let file = format!("rollout-2026-12-20T10-00-00-{ID}.jsonl");
    let archive = owner_dir(&env).join("archived_sessions");
    std::fs::create_dir_all(&archive).unwrap();
    std::fs::rename(
        owner_dir(&env).join("sessions/2026/12/20").join(&file),
        archive.join(&file),
    )
    .unwrap();
    assert_eq!(
        child_argv(&env, &["queue", "--thread", NAME, "--message", "x"]),
        ["queue", "--thread", ID, "--message", "x"]
    );
    assert_eq!(
        child_argv(&env, &["queue", &format!("--thread={NAME}")]),
        ["queue".to_owned(), format!("--thread={ID}")]
    );
}

#[test]
fn id_in_capital_letters_routes_to_owner() {
    let env = env_with_conversation();
    let id = ID.to_uppercase();
    assert_owner(&env, &["archive", &id]);
    assert_owner(&env, &["resume", &id]);
    assert_owner(&env, &["migrate-rollouts", "--thread", &id]);
}

#[test]
fn exec_resume_name_routes_from_another_directory() {
    let env = env_with_name();
    let here = env.tmp.path().join("here");
    std::fs::create_dir_all(&here).unwrap();
    cmd(&env, &["exec", "resume", NAME, "hi"])
        .current_dir(&here)
        .assert()
        .success();
    assert_eq!(env.argv(), ["exec", "resume", ID, "hi"]);
    assert!(owner_dir(&env).join("config.toml").exists());
}

#[test]
fn archived_and_compressed_rollouts_are_found() {
    let env = new_env();
    let owner = owner_dir(&env);
    write_file(
        &owner.join(format!(
            "archived_sessions/rollout-2026-12-20T10-00-00-{ID}.jsonl"
        )),
        "{}\n",
    );
    write_file(
        &owner.join(format!(
            "sessions/2026/12/20/rollout-2026-12-20T10-00-00-{OTHER_ID}.jsonl.zst"
        )),
        "",
    );
    assert_owner(&env, &["unarchive", ID]);
    assert_owner(&env, &["resume", ID]);
    assert_owner(&env, &["resume", OTHER_ID]);
}

#[test]
fn resume_of_archived_conversation_keeps_the_answer_of_codex() {
    let env = new_env();
    write_file(
        &owner_dir(&env).join(format!(
            "archived_sessions/rollout-2026-12-20T10-00-00-{ID}.jsonl"
        )),
        "{}\n",
    );
    let child = env.make_fake_codex_in_dir(
        "archived",
        "#!/usr/bin/env bash\n[ \"$1\" = --version ] && exit 0\n\
        echo 'Error: thread/resume failed: session is archived. (code -32600)' >&2\nexit 1\n",
    );
    let assert = cmd(&env, &["exec", "resume", ID])
        .env("CODEX_SESSION_CHILD_BIN", child.join("codex"))
        .assert()
        .failure()
        .code(1);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("session is archived"));
    assert!(!stderr.contains("sandbox mismatch"));
}

#[test]
fn fork_last_uses_the_index() {
    let env = env_with_conversation();
    add_rollout(&env, "beta", "cur", OTHER_ID, "/elsewhere");
    write_index(&env, &[(OTHER_ID, "cur"), (ID, "own")]);

    assert_eq!(child_argv(&env, &["fork", "--last"]), ["fork", OTHER_ID]);
    assert_eq!(
        codex_home(&env, &["fork", "--last"]),
        env.named_group_dir("beta", "cur")
    );
    assert_owner(&env, &["fork", "--last", "--all-groups"]);
}

#[test]
fn stale_index_entry_fails_and_starts_no_child() {
    let env = new_env();
    write_index(&env, &[(ID, "own"), (ID, "cur")]);
    for args in [
        &["resume", ID][..],
        &["exec", "resume", ID],
        &["fork", ID],
        &["exec", "fork", ID],
        &["queue", "--thread", ID, "--message", "x"],
        &["archive", ID],
        &["unarchive", ID],
        &["delete", ID],
        &["delete", "--force", ID],
        &["migrate-rollouts", "--thread", ID],
        &["resume", "--last"],
        &["exec", "resume", "--last"],
        &["resume", "--last", "--all-groups"],
        &["resume", "--all"],
        &["fork", "--last"],
    ] {
        let stderr = assert_refused(&env, args);
        assert!(
            stderr.contains(&format!("no conversation `{ID}`"))
                && stderr.contains("the conversation is no longer on disk"),
            "command: {args:?}, stderr: {stderr}"
        );
    }
    assert!(!env.named_group_dir("beta", "own").exists());
}

/// Run the commands while nobody can read `path`. Each one fails with exit 74,
/// names the path, and starts no child.
#[track_caller]
fn assert_unreadable(env: &TestEnv, path: &std::path::Path, commands: &[&[&str]]) {
    use std::os::unix::fs::PermissionsExt as _;
    let set_mode = |mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    for args in commands {
        set_mode(0o000);
        let output = cmd(env, &["--"]).args(*args).output().unwrap();
        set_mode(0o700);
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(74), "{args:?}: {stderr}");
        assert!(
            stderr.contains(path.to_str().unwrap()),
            "{args:?}: {stderr}"
        );
        assert!(!stderr.contains("no longer on disk"), "{args:?}: {stderr}");
        assert!(!env.argv_file.exists(), "the child started for {args:?}");
    }
}

#[test]
fn unreadable_folder_is_no_proof_that_a_conversation_is_gone() {
    let env = env_with_name();
    write_index(&env, &[(ID, "own"), (ID, "cur"), (ID, "own")]);
    let day = owner_dir(&env).join("sessions/2026/12/20");
    assert_unreadable(
        &env,
        &day,
        &[
            &["resume", ID],
            &["queue", "--thread", ID],
            &["delete", ID],
            &["resume", "--last", "--all-groups"],
        ],
    );
    // The folder of another group counts too, also with no index entry.
    let other = env.named_group_dir("alpha", "other").join("sessions");
    std::fs::create_dir_all(&other).unwrap();
    assert_unreadable(
        &env,
        &other,
        &[&["fork", UNKNOWN_ID], &["resume", "a-name"]],
    );
    let names = owner_dir(&env).join("session_index.jsonl");
    assert_unreadable(&env, &names, &[&["resume", NAME]]);
}

#[test]
fn unreadable_folder_does_not_hide_another_owner() {
    use std::os::unix::fs::PermissionsExt as _;
    let env = env_with_conversation();
    let other = env.named_group_dir("alpha", "other").join("sessions");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert_owner(&env, &["resume", ID]);
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn stale_index_entry_does_not_hide_the_owner() {
    let env = env_with_conversation();
    write_index(&env, &[(ID, "removed")]);
    assert_owner(&env, &["resume", ID]);
    assert_owner(&env, &["queue", "--thread", ID]);
}

#[test]
fn indexed_archived_and_compressed_rollouts_count() {
    let env = new_env();
    let name = "rollout-2026-12-20T10-00-00";
    let owner = owner_dir(&env);
    write_file(
        &owner.join(format!("archived_sessions/{name}-{ID}.jsonl")),
        "{}\n",
    );
    write_file(
        &owner.join(format!("sessions/2026/12/20/{name}-{OTHER_ID}.jsonl.zst")),
        "",
    );
    write_index(&env, &[(ID, "own"), (OTHER_ID, "own")]);
    assert_owner(&env, &["unarchive", ID]);
    assert_owner(&env, &["resume", OTHER_ID]);
}

#[test]
fn delete_ignores_cooldown_of_owner() {
    let env = env_with_conversation();
    write_file(
        &env.named_account_root("beta").join("cooldown.json"),
        r#"{"reset_at_unix":4102448400,"reason":"429 detected",
        "last_429_at_unix":4102448340,"snippet_truncated":"HTTP 429"}"#,
    );
    assert_owner(&env, &["delete", ID]);
    // The control: a command that starts a turn is blocked.
    let stderr = assert_refused(&env, &["fork", ID]);
    assert!(stderr.contains("resume blocked"));
}

#[test]
fn only_a_resume_records_the_owner() {
    // `--last` takes the last entry, so a deleted conversation must not be it.
    let env = env_with_conversation();
    let index = env.state_session_root().join("thread-index.jsonl");
    child_argv(&env, &["delete", ID]);
    assert!(!index.exists());
    child_argv(&env, &["resume", ID]);
    assert!(std::fs::read_to_string(index).unwrap().contains(ID));
}

#[test]
fn remote_and_cloud_keep_the_selected_account() {
    let env = env_with_conversation();
    let selected = codex_home(&env, &["exec", "hi"]);
    for args in [
        &["resume", "--remote", "host", ID][..],
        &["--remote=host", "fork", UNKNOWN_ID],
        &["queue", "--thread", ID, "--remote", "host"],
        &["exec", "resume", "--cloud", ID],
    ] {
        assert_eq!(codex_home(&env, args), selected, "command: {args:?}");
    }
}

#[test]
fn pickers_keep_the_selected_account() {
    let env = env_with_conversation();
    let selected = codex_home(&env, &["exec", "hi"]);
    for args in [
        &["resume"][..],
        &["fork"],
        &["fork", "--all"],
        &["agents"],
        &["migrate-rollouts"],
    ] {
        assert_eq!(codex_home(&env, args), selected, "command: {args:?}");
    }
}
