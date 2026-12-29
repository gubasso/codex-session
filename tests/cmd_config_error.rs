#![allow(clippy::unwrap_used)]
#![allow(missing_docs)]

pub mod support;

use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::Path;

use predicates::prelude::*;
use support::TestEnv;

fn write_file(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }

    std::fs::write(path, contents).unwrap();
}

#[test]
fn malformed_toml_in_user_config_exits_seventy_eight() {
    let env = TestEnv::new();
    let config_path = env.wrapper_user_config_path();
    write_file(&config_path, "[log]\nverbose = [\n");

    // `version` is the canonical "benign wrapper verb" that goes through
    // the dispatch path and forces config loading. `help` is owned by
    // clap (Tier 1) and short-circuits before the config layer.
    let assert = env.cmd().arg("version").assert().code(78);
    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    let path = config_path.to_string_lossy();
    assert!(
        stderr.contains("config:"),
        "stderr must mention a config failure: {stderr}"
    );
    assert!(
        stderr.contains(path.as_ref()),
        "stderr must include the config path {path}: {stderr}"
    );
    if stderr.contains("line ") {
        assert!(
            stderr.contains("(line "),
            "stderr advertised a line but not in the rendered where-line shape: {stderr}"
        );
    }
}

#[test]
fn unknown_key_in_user_config_mentions_the_key() {
    let env = TestEnv::new();
    write_file(&env.wrapper_user_config_path(), "surprise = true\n");

    env.cmd()
        .arg("version")
        .assert()
        .code(78)
        .stderr(predicate::str::contains("surprise"));
}

#[test]
fn explicit_missing_config_exits_seventy_eight() {
    let env = TestEnv::new();
    let missing = env.tmp.path().join("missing.toml");

    env.cmd()
        .args(["--config", missing.to_str().unwrap(), "version"])
        .assert()
        .code(78)
        .stderr(predicate::str::contains(
            "explicit config file does not exist",
        ))
        .stderr(predicate::str::contains("CODEX_SESSION_CONFIG").not());
}

/// The file exists, so the defaults must not apply in its place.
#[test]
fn unreadable_user_config_exits_seventy_eight() {
    let env = TestEnv::new();
    let config_path = env.wrapper_user_config_path();
    let expect_error = |why: &str| {
        env.cmd()
            .arg("version")
            .timeout(std::time::Duration::from_secs(10))
            .assert()
            .code(78)
            .stderr(predicate::str::contains(
                "config: cannot read the configuration file",
            ))
            .stderr(predicate::str::contains(config_path.to_str().unwrap()))
            .stderr(predicate::str::contains(why));
    };

    write_file(&config_path, "");
    std::fs::set_permissions(&config_path, std::fs::Permissions::from_mode(0o000)).unwrap();
    expect_error("Permission denied");
    std::fs::remove_file(&config_path).unwrap();

    std::fs::create_dir(&config_path).unwrap();
    expect_error("not a regular file");
    std::fs::remove_dir(&config_path).unwrap();

    symlink(env.tmp.path().join("missing.toml"), &config_path).unwrap();
    expect_error("points to nothing");
    std::fs::remove_file(&config_path).unwrap();

    let folder = config_path.parent().unwrap();
    std::fs::remove_dir(folder).unwrap();
    symlink(env.tmp.path().join("missing"), folder).unwrap();
    expect_error("points to nothing");
}

#[test]
fn missing_user_config_folder_means_the_defaults() {
    let env = TestEnv::new();
    env.make_fake_codex();
    std::fs::remove_dir_all(&env.config_home).unwrap();

    env.cmd().arg("version").assert().success();
}

#[test]
fn dangling_project_config_exits_seventy_eight() {
    let env = TestEnv::new();
    let folder = env.home.join("repo/.codex-session");
    std::fs::create_dir_all(&folder).unwrap();
    symlink("missing.toml", folder.join("config.toml")).unwrap();

    env.cmd()
        .current_dir(env.home.join("repo"))
        .arg("version")
        .assert()
        .code(78)
        .stderr(predicate::str::contains("points to nothing"));
}
