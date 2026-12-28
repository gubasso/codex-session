#![allow(clippy::unwrap_used)]
#![allow(clippy::expect_used)]
#![allow(missing_docs)]

//! Hook state: end-to-end round trip.
//!
//! A fake `codex` writes `[hooks.state]` into `$CODEX_HOME/config.toml` as
//! Codex does (F19 of `docs/upstream-codex.md`). The tests read what a later
//! `codex` finds there, in the same and in another account and group.

mod support;

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::time::{Duration, Instant};

use support::TestEnv;

/// The fake `codex`:
///
/// - It records its argv and copies its `CODEX_HOME` files to `$T_SEEN`.
/// - It writes `$T_STATE` over the file `$T_FILE`, or `config.toml`. In the
///   text, `@HOME@` stands for `CODEX_HOME`.
/// - With `$T_GATE`, it creates `$T_GATE.ready` and waits for `$T_GATE.go`.
///   After it, it writes `$T_LATE_STATE` in the same way.
const FAKE_CODEX: &str = r#"#!/usr/bin/env bash
set -eu
[ "${1:-}" = "--version" ] && exit 0
put() { printf '%s' "${1//@HOME@/$CODEX_HOME}" > "$CODEX_HOME/${T_FILE:-config.toml}"; }
if [ -n "${T_SEEN:-}" ]; then
  mkdir -p "$T_SEEN"
  cp "$CODEX_HOME"/*config.toml "$T_SEEN/"
  printf '%s\n' "$CODEX_HOME" > "$T_SEEN/home"
  printf '%s\n' "$@" > "$T_SEEN/argv"
fi
[ -n "${T_STATE+set}" ] && put "$T_STATE"
if [ -n "${T_GATE:-}" ]; then
  touch "$T_GATE.ready"
  while [ ! -e "$T_GATE.go" ]; do sleep 0.02; done
  [ -n "${T_LATE_STATE+set}" ] && put "$T_LATE_STATE"
fi
exit 0
"#;

/// A layer with one hook and no decision about it.
const LAYER: &str = r#"model = "gpt-5"

[[hooks.SessionStart]]

[[hooks.SessionStart.hooks]]
type = "command"
command = "true"
"#;

/// The key of the hook of `LAYER`, with the place of `CODEX_HOME` open.
const HOOK: &str = "@HOME@/config.toml:session_start:0:0";

struct Fixture {
    env: TestEnv,
}

impl Fixture {
    fn new() -> Self {
        let fixture = Self::without_recipe();
        fixture.set_layer(LAYER);
        fixture
    }

    fn without_recipe() -> Self {
        let env = TestEnv::new_empty();
        for account in ["alpha", "beta"] {
            env.seed_account(account, "{\"token\":\"made-up\"}\n");
        }
        let dir = env.make_fake_codex_in_dir("fake", FAKE_CODEX);
        std::fs::rename(dir.join("codex"), env.fake_bin.join("codex")).unwrap();
        Self { env }
    }

    fn set_layer(&self, body: &str) {
        self.env
            .install_config_recipe("default", "config-layers:\n  - base\n", &[("base", body)]);
    }

    fn path(&self, name: &str) -> PathBuf {
        self.env.tmp.path().join(name)
    }

    fn store_path(&self) -> PathBuf {
        self.env.state_session_root().join("hook-state.toml")
    }

    /// The entries of the store.
    fn store(&self) -> toml::Table {
        state_table(&read(&self.store_path()))
    }

    fn command(&self, account: &str, group: &str) -> assert_cmd::Command {
        let mut cmd = self.env.cmd();
        cmd.args(["--account", account, "--group", group, "exec", "hi"]);
        cmd
    }

    /// One session that leaves `state` in its `config.toml`.
    fn session(&self, account: &str, group: &str, state: &str) {
        self.command(account, group)
            .env("T_STATE", state)
            .assert()
            .success();
    }

    /// One session that changes nothing. Returns what its `codex` found.
    fn look(&self, account: &str, group: &str) -> Seen {
        let dir = self.path("seen");
        let _ = std::fs::remove_dir_all(&dir);
        self.command(account, group)
            .env("T_SEEN", &dir)
            .assert()
            .success();
        Seen { dir }
    }

    /// A session that writes `state` and stays open. At its end, it writes
    /// `late_state`.
    fn open(&self, account: &str, group: &str, state: Option<&str>, late: Option<&str>) -> Open {
        let gate = self.path(&format!("gate-{account}-{group}"));
        let mut cmd = self.env.std_cmd();
        cmd.args(["--account", account, "--group", group, "exec", "hi"])
            .env("T_GATE", &gate)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null());
        if let Some(state) = state {
            cmd.env("T_STATE", state);
        }
        if let Some(late) = late {
            cmd.env("T_LATE_STATE", late);
        }
        let open = Open {
            child: cmd.spawn().unwrap(),
            gate,
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while !open.gate.with_extension("ready").exists() {
            assert!(Instant::now() < deadline, "the session did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        open
    }
}

struct Open {
    child: Child,
    gate: PathBuf,
}

impl Open {
    fn close(mut self) {
        std::fs::write(self.gate.with_extension("go"), "").unwrap();
        assert!(self.child.wait().unwrap().success());
    }

    /// Kill the wrapper, so that it does no work after its child. Then let
    /// the child end.
    fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        std::fs::write(self.gate.with_extension("go"), "").unwrap();
    }
}

struct Seen {
    dir: PathBuf,
}

impl Seen {
    fn text(&self, file: &str) -> String {
        std::fs::read_to_string(self.dir.join(file)).unwrap()
    }

    fn state(&self) -> toml::Table {
        state_table(&self.text("config.toml"))
    }

    fn home(&self) -> String {
        self.text("home").trim().to_owned()
    }

    /// The entry of `key`, where `@HOME@` stands for this `CODEX_HOME`.
    fn entry(&self, key: &str) -> Option<toml::Table> {
        self.state()
            .get(&key.replace("@HOME@", &self.home()))
            .map(|value| value.as_table().unwrap().clone())
    }

    fn hash(&self, key: &str) -> Option<String> {
        Some(self.entry(key)?.get("trusted_hash")?.as_str()?.to_owned())
    }

    fn enabled(&self, key: &str) -> Option<bool> {
        self.entry(key)?.get("enabled")?.as_bool()
    }
}

fn state_table(text: &str) -> toml::Table {
    let config: toml::Table = toml::from_str(text).unwrap();
    config
        .get("hooks")
        .and_then(|hooks| hooks.get("state"))
        .and_then(toml::Value::as_table)
        .cloned()
        .unwrap_or_default()
}

fn entry(key: &str, body: &str) -> String {
    format!("[hooks.state.\"{key}\"]\n{body}\n")
}

fn trusted(key: &str, hash: &str) -> String {
    entry(key, &format!("trusted_hash = \"{hash}\""))
}

fn disabled(key: &str, hash: &str) -> String {
    entry(key, &format!("enabled = false\ntrusted_hash = \"{hash}\""))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn trust_survives_the_next_start() {
    let fx = Fixture::new();
    fx.session("alpha", "g1", &trusted(HOOK, "h1"));
    assert_eq!(fx.look("alpha", "g1").hash(HOOK).as_deref(), Some("h1"));
}

#[test]
fn trust_follows_to_another_account_and_group() {
    let fx = Fixture::new();
    fx.session("alpha", "g1", &trusted(HOOK, "h1"));

    let seen = fx.look("beta", "g2");
    assert!(seen.home().ends_with("beta/groups/g2"));
    assert_eq!(seen.hash(HOOK).as_deref(), Some("h1"));
    assert_eq!(seen.state().len(), 1, "no key of the first folder stays");
}

#[test]
fn trust_of_profile_and_hooks_json_is_mapped() {
    let fx = Fixture::new();
    let profile = "@HOME@/prof.config.toml:session_start:0:0";
    let json = "@HOME@/hooks.json:stop:0:0";
    fx.session(
        "alpha",
        "g1",
        &(trusted(profile, "hp") + &trusted(json, "hj")),
    );

    let seen = fx.look("beta", "g2");
    assert_eq!(seen.hash(profile).as_deref(), Some("hp"));
    assert_eq!(seen.hash(json).as_deref(), Some("hj"));
}

#[test]
fn project_and_plugin_keys_stay_verbatim() {
    let fx = Fixture::new();
    let project = "/work/app/.codex/hooks.json:stop:0:0";
    let flags = "/<session-flags>/config.toml:stop:0:0";
    let plugin = "tool@market:hooks/hooks.json:stop:0:0";
    let both = "trusted_hash = \"h1\"\ntrusted_content_hash = \"c1\"";
    fx.session(
        "alpha",
        "g1",
        &(trusted(project, "hp") + &trusted(flags, "hf") + &entry(plugin, both)),
    );

    let seen = fx.look("beta", "g2");
    assert_eq!(seen.hash(project).as_deref(), Some("hp"));
    assert_eq!(seen.hash(flags).as_deref(), Some("hf"));
    let plugin = seen.entry(plugin).unwrap();
    assert_eq!(plugin["trusted_hash"].as_str(), Some("h1"));
    assert_eq!(plugin["trusted_content_hash"].as_str(), Some("c1"));
}

#[test]
fn plugin_trust_without_content_hash_is_not_carried() {
    let fx = Fixture::new();
    let plugin = "tool@market:hooks/hooks.json:stop:0:0";
    fx.session("alpha", "g1", &disabled(plugin, "h1"));

    let seen = fx.look("beta", "g2");
    assert_eq!(seen.hash(plugin), None);
    assert_eq!(seen.enabled(plugin), Some(false), "the disable is safe");
}

#[test]
fn disabled_hook_stays_disabled_everywhere() {
    let fx = Fixture::new();
    fx.session("alpha", "g1", &disabled(HOOK, "h1"));
    for (account, group) in [("alpha", "g1"), ("alpha", "g2"), ("beta", "g1")] {
        let seen = fx.look(account, group);
        assert_eq!(seen.enabled(HOOK), Some(false), "{account}/{group}");
        assert_eq!(seen.hash(HOOK).as_deref(), Some("h1"));
    }
}

#[test]
fn removed_entry_is_removed_everywhere() {
    let fx = Fixture::new();
    fx.session("alpha", "g1", &trusted(HOOK, "h1"));
    assert!(fx.look("beta", "g2").entry(HOOK).is_some());

    // The user removes the entry from the file of one group between starts.
    std::fs::write(
        fx.env.named_group_dir("beta", "g2").join("config.toml"),
        LAYER,
    )
    .unwrap();
    assert_eq!(fx.look("beta", "g2").entry(HOOK), None);
    assert_eq!(fx.look("alpha", "g1").entry(HOOK), None);
}

#[test]
fn older_session_does_not_undo_a_disable() {
    let fx = Fixture::new();
    fx.session("alpha", "g1", &trusted(HOOK, "h1"));
    let older = fx.open("alpha", "g1", None, None);
    fx.session("beta", "g2", &disabled(HOOK, "h1"));
    older.close();
    assert_eq!(fx.look("alpha", "g1").enabled(HOOK), Some(false));
}

#[test]
fn newer_disable_survives_an_older_session_that_only_trusts() {
    let fx = Fixture::new();
    fx.session("alpha", "g1", &trusted(HOOK, "h1"));
    let older = fx.open("alpha", "g1", None, Some(&trusted(HOOK, "h2")));
    fx.session("beta", "g2", &disabled(HOOK, "h1"));
    older.close();

    let seen = fx.look("alpha", "g1");
    assert_eq!(seen.enabled(HOOK), Some(false));
    assert_eq!(
        seen.hash(HOOK).as_deref(),
        Some("h1"),
        "the store changed after the older session started"
    );
}

/// An approval that the user removed does not come back from a session that
/// ended with no collect.
#[test]
fn removed_trust_does_not_come_back_from_a_killed_session() {
    for delete_the_file in [true, false] {
        let fx = Fixture::new();
        if !delete_the_file {
            fx.look("alpha", "g1");
        }
        let empty = std::fs::read(fx.store_path()).ok();
        fx.open("beta", "g2", Some(&trusted(HOOK, "h1")), None)
            .kill();
        fx.session("alpha", "g1", &trusted(HOOK, "h1"));
        // Both forms lead back to the store that the killed session saw.
        match empty {
            None => std::fs::remove_file(fx.store_path()).unwrap(),
            Some(empty) => std::fs::write(fx.store_path(), empty).unwrap(),
        }

        assert_eq!(fx.look("alpha", "g1").entry(HOOK), None);
        assert_eq!(fx.look("beta", "g2").entry(HOOK), None);
        assert_eq!(fx.look("alpha", "g1").entry(HOOK), None);
    }
}

/// An enable of an older session, open or killed, and in both forms, does not
/// undo a newer disable.
#[test]
fn older_enable_does_not_undo_a_newer_disable() {
    let enabled = entry(HOOK, "enabled = true\ntrusted_hash = \"h1\"");
    for form in [&enabled, &trusted(HOOK, "h1")] {
        for killed in [true, false] {
            let fx = Fixture::new();
            fx.session("alpha", "g1", &disabled(HOOK, "h1"));
            let older = fx.open("beta", "g2", Some(form), None);
            fx.session("alpha", "g1", &enabled);
            fx.session("alpha", "g1", &disabled(HOOK, "h1"));
            if killed {
                older.kill();
            } else {
                older.close();
            }
            fx.look("beta", "g2");
            assert_eq!(
                fx.look("alpha", "g3").enabled(HOOK),
                Some(false),
                "killed: {killed}, form: {form}"
            );
        }
    }
}

/// Sessions that overlap and decide nothing new do not refuse the decision of
/// each other.
#[test]
fn session_without_a_new_decision_makes_no_other_session_stale() {
    let fx = Fixture::new();
    fx.session("alpha", "g1", &trusted(HOOK, "h1"));
    let project = "/work/app/.codex/hooks.json:stop:0:0";
    let both = trusted(HOOK, "h1") + &trusted(project, "hp");
    let open = fx.open("alpha", "g2", None, Some(&both));
    fx.look("beta", "g1");
    fx.session("beta", "g2", &trusted(HOOK, "h1"));
    open.close();
    assert_eq!(fx.look("beta", "g1").hash(project).as_deref(), Some("hp"));
}

#[test]
fn folder_without_baseline_does_not_bring_a_trust_back() {
    let fx = Fixture::new();
    fx.session("alpha", "g1", &trusted(HOOK, "h1"));
    std::fs::remove_file(
        fx.env
            .named_group_dir("alpha", "g1")
            .join(".codex-session-hook-state.toml"),
    )
    .unwrap();
    std::fs::remove_file(fx.store_path()).unwrap();

    assert_eq!(fx.look("alpha", "g1").entry(HOOK), None);
    assert!(fx.store().is_empty());
}

#[test]
fn layer_value_wins_over_the_store() {
    let fx = Fixture::new();
    let project = "/work/app/.codex/hooks.json:stop:0:0";
    fx.session("alpha", "g1", &disabled(project, "h1"));

    fx.set_layer(&(LAYER.to_owned() + &entry(project, "enabled = true")));
    let seen = fx.look("alpha", "g1");
    assert_eq!(seen.enabled(project), Some(true));
    assert_eq!(
        seen.hash(project).as_deref(),
        Some("h1"),
        "filled beside it"
    );

    // The value of the layer is no decision, so the store keeps its own.
    fx.set_layer(LAYER);
    assert_eq!(fx.look("alpha", "g1").enabled(project), Some(false));
}

#[test]
fn value_of_a_profile_file_is_not_collected() {
    let fx = Fixture::new();
    let project = "/work/app/.codex/hooks.json:stop:0:0";
    let profile = entry(project, "enabled = true");
    fx.env.write_profile_file("prof", &profile);
    fx.session("alpha", "g1", &disabled(project, "h1"));

    for group in ["g1", "g2", "g1"] {
        let seen = fx.look("alpha", group);
        assert_eq!(seen.enabled(project), Some(false), "{group}");
        assert_eq!(seen.text("prof.config.toml"), profile);
    }
}

#[test]
fn decision_written_to_a_profile_file_is_collected() {
    let fx = Fixture::new();
    fx.env.write_profile_file("prof", "model = \"gpt-5\"\n");
    fx.command("alpha", "g1")
        .env("T_FILE", "prof.config.toml")
        .env("T_STATE", trusted(HOOK, "h1"))
        .assert()
        .success();

    let seen = fx.look("beta", "g2");
    assert_eq!(seen.hash(HOOK).as_deref(), Some("h1"));
    assert_eq!(seen.text("prof.config.toml"), "model = \"gpt-5\"\n");
}

#[test]
fn second_start_keeps_the_trust_of_an_open_session() {
    let fx = Fixture::new();
    let open = fx.open("alpha", "g1", Some(&trusted(HOOK, "h1")), None);
    assert_eq!(fx.look("alpha", "g1").hash(HOOK).as_deref(), Some("h1"));
    open.close();
    assert_eq!(fx.look("beta", "g2").hash(HOOK).as_deref(), Some("h1"));
}

#[test]
fn failed_start_keeps_the_decisions_of_an_open_session() {
    let fx = Fixture::new();
    fx.session("alpha", "g1", &trusted(HOOK, "h1"));
    let open = fx.open("alpha", "g1", None, Some(&disabled(HOOK, "h1")));

    fx.env
        .write_config_recipe_manifest("default", "config-layers:\n  - absent\n");
    fx.command("alpha", "g1").assert().failure();
    fx.set_layer(LAYER);

    open.close();
    let seen = fx.look("beta", "g2");
    assert_eq!(seen.enabled(HOOK), Some(false));
    assert_eq!(seen.hash(HOOK).as_deref(), Some("h1"));
}

#[test]
fn killed_session_keeps_its_trust() {
    let fx = Fixture::new();
    let open = fx.open("alpha", "g1", Some(&trusted(HOOK, "h1")), None);
    open.kill();
    assert!(fx.store().is_empty(), "nothing ran after the child");
    assert_eq!(fx.look("alpha", "g1").hash(HOOK).as_deref(), Some("h1"));
}

#[test]
fn start_without_recipe_keeps_the_trust() {
    let fx = Fixture::without_recipe();
    let project = "/work/app/.codex/hooks.json:stop:0:0";
    fx.session("alpha", "g1", &trusted(project, "h1"));
    assert_eq!(fx.look("beta", "g2").hash(project).as_deref(), Some("h1"));
}

#[test]
fn config_recipe_compose_keeps_the_trust() {
    let fx = Fixture::new();
    fx.session("alpha", "g1", &trusted(HOOK, "h1"));
    fx.env
        .cmd()
        .args(["--account", "alpha", "--group", "g1"])
        .args(["config-recipe", "compose"])
        .assert()
        .success();

    let home = fx.env.named_group_dir("alpha", "g1");
    let state = state_table(&read(&home.join("config.toml")));
    let key = HOOK.replace("@HOME@", home.to_str().unwrap());
    assert_eq!(state[&key]["trusted_hash"].as_str(), Some("h1"));
}

#[test]
fn no_state_adds_no_table() {
    let fx = Fixture::new();
    let layer: toml::Table = toml::from_str(LAYER).unwrap();
    assert_eq!(
        fx.look("alpha", "g1").text("config.toml"),
        toml::to_string_pretty(&layer).unwrap()
    );

    let stock = Fixture::without_recipe();
    assert_eq!(stock.look("alpha", "g1").text("config.toml"), "");
}

#[test]
fn wrapper_never_adds_a_hash_or_the_bypass_flag() {
    let fx = Fixture::new();
    for (account, group) in [("alpha", "g1"), ("alpha", "g1"), ("beta", "g2")] {
        let seen = fx.look(account, group);
        assert!(!seen.text("config.toml").contains("trusted_hash"));
        assert_eq!(seen.text("argv"), "exec\nhi\n");
    }
    assert!(fx.store().is_empty());
}

#[test]
fn broken_store_does_not_stop_the_start() {
    let fx = Fixture::new();
    fx.session("alpha", "g1", &trusted(HOOK, "h1"));
    let good = read(&fx.store_path());
    let broken = format!("{good}\n[broken");
    std::fs::write(fx.store_path(), &broken).unwrap();

    assert_eq!(fx.look("alpha", "g1").entry(HOOK), None);
    fx.session("alpha", "g1", &trusted(HOOK, "h2"));
    assert_eq!(read(&fx.store_path()), broken, "the store stays as it is");

    // The starts with the broken store removed nothing.
    std::fs::write(fx.store_path(), good).unwrap();
    assert_eq!(fx.look("beta", "g2").hash(HOOK).as_deref(), Some("h1"));
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// The store has a mode that the wrapper refuses, while the user disables one
/// hook and removes the trust of another.
#[test]
fn decisions_stay_pending_while_the_store_is_unreadable() {
    let fx = Fixture::new();
    let project = "/work/app/.codex/hooks.json:stop:0:0";
    fx.session(
        "alpha",
        "g1",
        &(trusted(HOOK, "h1") + &trusted(project, "hp")),
    );
    let open = fx.open("alpha", "g1", None, Some(&disabled(HOOK, "h1")));
    set_mode(&fx.store_path(), 0o644);
    open.close();

    // The disable holds at once, and through more than one start.
    for _ in 0..2 {
        assert_eq!(fx.look("alpha", "g1").enabled(HOOK), Some(false));
    }

    set_mode(&fx.store_path(), 0o600);
    fx.look("alpha", "g1");
    let seen = fx.look("beta", "g2");
    assert_eq!(seen.enabled(HOOK), Some(false));
    assert_eq!(seen.hash(HOOK).as_deref(), Some("h1"));
    assert_eq!(seen.entry(project), None);
}

#[test]
fn file_that_does_not_parse_does_not_hide_the_others() {
    let fx = Fixture::new();
    let project = "/work/app/.codex/hooks.json:stop:0:0";
    fx.env.write_profile_file("prof", &trusted(project, "hp"));
    fx.session(
        "alpha",
        "g1",
        &(trusted(HOOK, "h1") + &trusted(project, "hp")),
    );

    let late = disabled(HOOK, "h1") + &trusted(project, "hp");
    let open = fx.open("alpha", "g1", None, Some(&late));
    let profile = fx
        .env
        .named_group_dir("alpha", "g1")
        .join("prof.config.toml");
    std::fs::write(profile, "[broken").unwrap();
    open.close();

    let seen = fx.look("alpha", "g1");
    assert_eq!(seen.enabled(HOOK), Some(false));
    assert_eq!(seen.hash(project).as_deref(), Some("hp"), "no removal");
}

#[test]
fn entry_with_a_wrong_type_is_dropped_whole() {
    let fx = Fixture::new();
    let wrong = "enabled = \"false\"\ntrusted_hash = \"h1\"";
    fx.session("alpha", "g1", &entry(HOOK, wrong));
    assert_eq!(fx.look("alpha", "g1").entry(HOOK), None);
}

#[test]
fn held_lock_does_not_stop_a_start_or_lose_a_disable() {
    let fx = Fixture::new();
    fx.session("alpha", "g1", &trusted(HOOK, "h1"));
    let open = fx.open("alpha", "g1", None, Some(&disabled(HOOK, "h1")));
    let lock = std::fs::File::open(fx.env.state_session_root().join(".hook-state.lock")).unwrap();
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive).unwrap();

    let begin = Instant::now();
    open.close();
    let seen = fx.look("alpha", "g1");
    assert!(begin.elapsed() < Duration::from_secs(20));
    assert_eq!(seen.enabled(HOOK), Some(false), "it holds at once");
    assert_eq!(fx.store().len(), 1);
    assert!(!read(&fx.store_path()).contains("enabled"));

    drop(lock);
    fx.look("alpha", "g1");
    assert_eq!(fx.look("beta", "g2").enabled(HOOK), Some(false));
}

const BASELINE: &str = ".codex-session-hook-state.toml";
const PENDING: &str = ".codex-session-hook-pending.toml";

/// A copy or a restore of the state folder can change the modes.
#[test]
fn other_mode_of_a_file_in_the_session_folder_loses_nothing() {
    let fx = Fixture::new();
    fx.session("alpha", "g1", &trusted(HOOK, "h1"));
    let folder = fx.env.named_group_dir("alpha", "g1");
    set_mode(&folder.join(BASELINE), 0o644);
    std::fs::write(folder.join(PENDING), "changes = []\n").unwrap();
    set_mode(&folder.join(PENDING), 0o644);

    let project = "/work/app/.codex/hooks.json:stop:0:0";
    let state = disabled(HOOK, "h1") + &trusted(project, "hp");
    let open = fx.open("alpha", "g1", Some(&state), None);
    set_mode(&folder.join(BASELINE), 0o644);
    open.close();

    let seen = fx.look("beta", "g2");
    assert_eq!(seen.enabled(HOOK), Some(false));
    assert_eq!(seen.hash(project).as_deref(), Some("hp"));
}

#[test]
fn broken_pending_file_does_not_hide_later_disables() {
    let fx = Fixture::new();
    fx.session("alpha", "g1", &trusted(HOOK, "h1"));
    let pending = fx.env.named_group_dir("alpha", "g1").join(PENDING);
    std::fs::write(&pending, "[broken").unwrap();

    fx.session("alpha", "g1", &disabled(HOOK, "h1"));
    assert_eq!(fx.look("alpha", "g1").enabled(HOOK), Some(false));
    assert!(!pending.exists());
}

#[test]
fn broken_baseline_keeps_a_disable_and_refuses_an_approval() {
    let fx = Fixture::new();
    let project = "/work/app/.codex/hooks.json:stop:0:0";
    fx.session("alpha", "g1", &trusted(HOOK, "h1"));
    let state = disabled(HOOK, "h1") + &trusted(project, "hp");
    let open = fx.open("alpha", "g1", Some(&state), None);
    let baseline = fx.env.named_group_dir("alpha", "g1").join(BASELINE);
    std::fs::write(baseline, "[broken").unwrap();
    open.close();

    let seen = fx.look("alpha", "g1");
    assert_eq!(seen.enabled(HOOK), Some(false));
    assert_eq!(seen.hash(HOOK).as_deref(), Some("h1"));
    assert_eq!(seen.entry(project), None);
}
