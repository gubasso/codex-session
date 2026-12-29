#![allow(clippy::unwrap_used)]
#![allow(missing_docs)]

mod support;

use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use predicates::prelude::*;
use support::TestEnv;

/// An empty group folder of `default` whose last activity is `days` old.
fn group_of_age(env: &TestEnv, days: u64) -> PathBuf {
    let group = env.group_dir(&format!("age-{days}"));
    std::fs::create_dir_all(&group).unwrap();
    set_age(&group, Duration::from_secs(days * 24 * 3600));
    group
}

fn set_age(path: &Path, age: Duration) {
    let time = filetime::FileTime::from_system_time(SystemTime::now() - age);
    filetime::set_file_mtime(path, time).unwrap();
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// A folder of the old layout, which the first good start removes.
fn legacy_folder(env: &TestEnv) -> PathBuf {
    let legacy = env.legacy_state_sessions_root().join("pid-old");
    std::fs::create_dir_all(&legacy).unwrap();
    set_age(&legacy, Duration::from_secs(48 * 3600));
    legacy
}

fn write_user_config(env: &TestEnv, contents: &str) {
    std::fs::write(env.wrapper_user_config_path(), contents).unwrap();
}

/// Start with a mistake in the configuration. It must delete nothing.
fn assert_refused(env: &TestEnv, start: &mut assert_cmd::Command) -> String {
    let group = group_of_age(env, 10_000);
    let legacy = legacy_folder(env);

    let assert = start.timeout(Duration::from_secs(10)).assert().code(78);

    assert!(group.exists(), "a refused start deleted a group folder");
    assert!(legacy.exists(), "a refused start deleted a legacy folder");
    String::from_utf8(assert.get_output().stderr.clone()).unwrap()
}

#[test]
fn a_group_folder_stays_for_thirty_days_by_default() {
    let env = TestEnv::new();
    env.make_fake_codex_printing_stdout("OK");
    let kept = group_of_age(&env, 29);
    let removed = group_of_age(&env, 31);

    env.cmd().arg("exec").assert().success().stdout("OK");

    assert!(kept.exists());
    assert!(!removed.exists());
}

#[test]
fn the_user_file_sets_the_retention() {
    let env = TestEnv::new();
    env.make_fake_codex();
    let young = group_of_age(&env, 2);
    let middle = group_of_age(&env, 99);
    let old = group_of_age(&env, 101);

    write_user_config(&env, "[session]\nretention_days = 4294967295\n");
    env.cmd().arg("version").assert().success();
    assert!(old.exists());

    write_user_config(&env, "[session]\nretention_days = 100\n");
    env.cmd().arg("version").assert().success();
    assert!(middle.exists());
    assert!(!old.exists());

    write_user_config(&env, "[session]\nretention_days = 1\n");
    env.cmd().arg("version").assert().success();
    assert!(!young.exists());
    assert!(!middle.exists());
}

#[test]
fn an_empty_session_table_means_the_default() {
    let env = TestEnv::new();
    env.make_fake_codex();
    write_user_config(&env, "[session]\n");
    let kept = group_of_age(&env, 29);
    let removed = group_of_age(&env, 31);

    env.cmd().arg("version").assert().success();

    assert!(kept.exists());
    assert!(!removed.exists());
}

#[test]
fn a_wrong_retention_deletes_nothing() {
    for value in [
        "0",
        "-1",
        "1.5",
        "30.0",
        "\"30\"",
        "true",
        "[30]",
        "4294967296",
        "99999999999999999999",
        "-99999999999999999999",
    ] {
        let env = TestEnv::new();
        env.make_fake_codex();
        write_user_config(&env, &format!("[session]\nretention_days = {value}\n"));

        let stderr = assert_refused(&env, env.cmd().arg("version"));

        let file = env.wrapper_user_config_path();
        for part in [
            file.to_str().unwrap(),
            "`retention_days` must be a whole number from 1 to 4294967295",
        ] {
            assert!(stderr.contains(part), "{value}: no `{part}` in {stderr}");
        }
    }
}

/// The message tells about the syntax, not about the rule of the key.
#[test]
fn a_syntax_error_beside_the_key_is_a_parse_error() {
    for contents in [
        "[session]\nretention_days = 90\nretention_days = 90\n",
        "[session]\nretention_days = \n",
        "[log]\nverbose = 99999999999999999999 # not retention_days\n",
    ] {
        let env = TestEnv::new();
        env.make_fake_codex();
        write_user_config(&env, contents);
        let stderr = assert_refused(&env, env.cmd().arg("version"));
        assert!(stderr.contains("config: parse error"), "{stderr}");
        assert!(!stderr.contains("must be a whole number"), "{stderr}");

        let env = TestEnv::new();
        env.make_fake_codex();
        let project = env.home.join(".codex-session/config.toml");
        std::fs::create_dir_all(project.parent().unwrap()).unwrap();
        std::fs::write(&project, contents).unwrap();
        let stderr = assert_refused(&env, env.cmd().current_dir(&env.home).arg("version"));
        assert!(stderr.contains("config: parse error"), "{stderr}");
        assert!(!stderr.contains("a project file cannot"), "{stderr}");
    }
}

#[test]
fn an_unknown_session_key_deletes_nothing() {
    let env = TestEnv::new();
    env.make_fake_codex();
    write_user_config(&env, "[session]\nretention_dais = 90\n");

    let stderr = assert_refused(&env, env.cmd().arg("version"));

    assert!(stderr.contains("unknown key `retention_dais`"), "{stderr}");
}

#[test]
fn the_key_in_the_account_table_deletes_nothing() {
    for value in ["90", "0", "\"90\""] {
        let contents = format!("[account]\nweekly_floor = 10.0\nretention_days = {value}\n");
        let belongs = "the key belongs in [session] of the user file";

        let env = TestEnv::new();
        env.make_fake_codex();
        write_user_config(&env, &contents);
        let stderr = assert_refused(&env, env.cmd().arg("version"));
        let file = env.wrapper_user_config_path();
        assert!(stderr.contains(file.to_str().unwrap()), "{stderr}");
        assert!(stderr.contains(belongs), "{stderr}");

        let env = TestEnv::new();
        env.make_fake_codex();
        let explicit = env.tmp.path().join("explicit.toml");
        std::fs::write(
            &explicit,
            format!("[session]\nretention_days = 90\n{contents}"),
        )
        .unwrap();
        let stderr = assert_refused(
            &env,
            env.cmd()
                .args(["--config", explicit.to_str().unwrap(), "version"]),
        );
        assert!(stderr.contains(explicit.to_str().unwrap()), "{stderr}");
        assert!(stderr.contains(belongs), "{stderr}");

        let env = TestEnv::new();
        env.make_fake_codex();
        let project = env.home.join(".codex-session/config.toml");
        std::fs::create_dir_all(project.parent().unwrap()).unwrap();
        std::fs::write(&project, &contents).unwrap();
        let stderr = assert_refused(&env, env.cmd().current_dir(&env.home).arg("version"));
        let user_file = env.wrapper_user_config_path();
        assert!(stderr.contains(project.to_str().unwrap()), "{stderr}");
        assert!(
            stderr.contains(&format!(
                "move the key to [session] in your user file {}",
                user_file.display()
            )),
            "{stderr}"
        );
    }
}

#[test]
fn the_key_hidden_below_the_account_table_deletes_nothing() {
    for (contents, message) in [
        (
            "[account]\nsession.retention_days = 90\n",
            "unknown key `session`",
        ),
        (
            "[account.session]\nretention_days = 90\n",
            "unknown key `session`",
        ),
        ("[account.foo]\nretention_days = 90\n", "unknown key `foo`"),
        (
            "[account]\nretention-days = 90\n",
            "unknown key `retention-days`",
        ),
        (
            "[account.pinned]\nretention_days = 90\n",
            "config: parse error",
        ),
        (
            "[account.default]\nretention_days = 90\n",
            "config: parse error",
        ),
    ] {
        let env = TestEnv::new();
        env.make_fake_codex();
        write_user_config(&env, contents);

        let stderr = assert_refused(&env, env.cmd().arg("version"));

        assert!(stderr.contains(message), "{contents}: {stderr}");
    }
}

#[test]
fn an_old_account_key_is_still_accepted() {
    for key in ["pinned", "default"] {
        let env = TestEnv::new();
        env.make_fake_codex();
        write_user_config(&env, &format!("[account]\n{key} = \"work\"\n"));

        env.cmd().arg("version").assert().success();
    }
}

#[test]
fn a_project_file_cannot_set_the_retention() {
    for value in ["1", "90", "0", "99999999999999999999"] {
        let env = TestEnv::new();
        env.make_fake_codex();
        write_user_config(&env, "[session]\nretention_days = 90\n");
        let below = env.home.join("repo/below");
        let project = env.home.join("repo/.codex-session/config.toml");
        std::fs::create_dir_all(&below).unwrap();
        std::fs::create_dir_all(project.parent().unwrap()).unwrap();
        std::fs::write(&project, format!("[session]\nretention_days = {value}\n")).unwrap();

        let stderr = assert_refused(&env, env.cmd().current_dir(&below).arg("version"));

        for part in [
            project.to_str().unwrap(),
            "`retention_days`",
            env.wrapper_user_config_path().to_str().unwrap(),
        ] {
            assert!(stderr.contains(part), "{value}: no `{part}` in {stderr}");
        }
    }
}

#[test]
fn no_environment_variable_sets_the_retention() {
    let env = TestEnv::new();
    env.make_fake_codex();
    let group = group_of_age(&env, 29);

    env.cmd()
        .env("CODEX_SESSION_RETENTION_DAYS", "1")
        .env("CODEX_SESSION_SESSION_RETENTION_DAYS", "1")
        .arg("version")
        .assert()
        .success();

    assert!(group.exists());
}

#[test]
fn an_explicit_file_without_the_key_cleans_up_no_group_folder() {
    let env = TestEnv::new();
    env.make_fake_codex();
    write_user_config(&env, "[session]\nretention_days = 1\n");
    let group = group_of_age(&env, 10_000);
    let explicit = env.tmp.path().join("explicit.toml");
    let start = |contents: &str| {
        std::fs::write(&explicit, contents).unwrap();
        env.cmd()
            .env("RUST_LOG", "debug")
            .arg("--log-stderr")
            .args(["--config", explicit.to_str().unwrap(), "config", "status"])
            .assert()
            .success()
    };

    for contents in ["", "[session]\n"] {
        start(contents)
            .stdout(predicate::str::contains(
                "retention-days: (not set, no clean-up)",
            ))
            .stderr(predicate::str::contains(
                "the --config file does not set retention_days",
            ));
        assert!(group.exists());
    }

    start("[session]\nretention_days = 20000\n")
        .stdout(predicate::str::contains("retention-days: 20000"));
    assert!(group.exists());

    start("[session]\nretention_days = 90\n");
    assert!(!group.exists());
}

#[test]
fn an_unreadable_user_file_deletes_nothing() {
    type Prepare = fn(&Path);
    let cases: [(&str, Prepare); 4] = [
        ("no permission", |file| {
            std::fs::write(file, "[session]\nretention_days = 90\n").unwrap();
            set_mode(file, 0o000);
        }),
        ("dangling link", |file| {
            symlink("missing.toml", file).unwrap();
        }),
        ("folder", |file| std::fs::create_dir(file).unwrap()),
        ("folder above that nobody can search", |file| {
            std::fs::write(file, "[session]\nretention_days = 90\n").unwrap();
            set_mode(file.parent().unwrap(), 0o000);
        }),
    ];
    for (case, prepare) in cases {
        let env = TestEnv::new();
        env.make_fake_codex();
        let file = env.wrapper_user_config_path();
        prepare(&file);

        let stderr = assert_refused(&env, env.cmd().arg("version"));

        set_mode(file.parent().unwrap(), 0o700);

        assert!(
            stderr.contains("cannot read the configuration file"),
            "{case}: {stderr}"
        );
    }
}

#[test]
fn prune_legacy_pid_dirs_runs_once() {
    let env = TestEnv::new();
    env.make_fake_codex_printing_stdout("OK");

    let runtime_legacy = env.legacy_runtime_sessions_root().join("pid-old");
    let state_legacy = env.legacy_state_sessions_root().join("pid-old");
    std::fs::create_dir_all(&runtime_legacy).unwrap();
    std::fs::create_dir_all(&state_legacy).unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(48 * 3600);
    filetime::set_file_mtime(&runtime_legacy, filetime::FileTime::from_system_time(old)).unwrap();
    filetime::set_file_mtime(&state_legacy, filetime::FileTime::from_system_time(old)).unwrap();

    env.cmd().arg("exec").assert().success().stdout("OK");

    assert!(!runtime_legacy.exists());
    assert!(!state_legacy.exists());
    assert!(
        env.state_session_root()
            .join("state/.legacy-pruned")
            .exists()
    );

    let second = env
        .legacy_state_sessions_root()
        .join("pid-fresh-but-second-run");
    std::fs::create_dir_all(&second).unwrap();
    filetime::set_file_mtime(&second, filetime::FileTime::from_system_time(old)).unwrap();

    env.cmd().arg("exec").assert().success().stdout("OK");

    assert!(second.exists(), "legacy prune should run only once");
}
