#![allow(clippy::unwrap_used, clippy::panic)]
#![allow(missing_docs)]

//! The clean-up keeps a group folder that is in use or had recent activity.
//!
//! The group folder belongs to the account `default`. The wrapper that cleans
//! up starts in the account `other`, so its own start touches nothing there.

mod support;

use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::time::{Duration, SystemTime};

use support::TestEnv;

const ROLLOUT: &str = "sessions/2026/12/20/rollout-2026-12-20T10-00-00-abc.jsonl";
const ARCHIVED_ROLLOUT: &str = "archived_sessions/rollout-2026-12-20T10-00-00-abc.jsonl";
const DATABASE: &str = "state_5.sqlite";
const CONTROL_SOCKET: &str = "app-server-control/app-server-control.sock";

fn new_env() -> TestEnv {
    let env = TestEnv::new();
    env.make_fake_codex();
    env.seed_account("other", "{\"token\":\"other\"}\n");
    env
}

/// Start the wrapper in the other account, which runs the clean-up.
fn clean_up(env: &TestEnv) {
    env.cmd()
        .args(["--account", "other", "--group", "other", "version"])
        // A clean-up that blocks fails the test.
        .timeout(Duration::from_secs(10))
        .assert()
        .success();
}

/// A group folder of `default` with a rollout, an archived rollout, and a
/// database, all of it 31 days old.
fn old_group(env: &TestEnv, name: &str) -> PathBuf {
    let group = env.group_dir(name);
    for file in [ROLLOUT, ARCHIVED_ROLLOUT, DATABASE] {
        let path = group.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "{}\n").unwrap();
    }
    make_old(&group);
    group
}

/// Set the time of `path` and of everything below it to 31 days ago.
fn make_old(path: &Path) {
    let metadata = std::fs::symlink_metadata(path).unwrap();
    if metadata.is_dir() {
        for entry in std::fs::read_dir(path).unwrap() {
            make_old(&entry.unwrap().path());
        }
    }
    let time = filetime::FileTime::from_system_time(
        SystemTime::now() - Duration::from_secs(31 * 24 * 3600),
    );
    filetime::set_symlink_file_times(path, time, time).unwrap();
}

/// Set only the time of one file to now, as a write to an open file does.
fn touch(path: &Path) {
    filetime::set_file_mtime(path, filetime::FileTime::now()).unwrap();
}

/// A wrapper of `default` whose stub child holds a rollout and waits. Both
/// processes end when the value drops.
struct RunningSession {
    wrapper: Child,
    child_pid: rustix::process::Pid,
    group: PathBuf,
}

impl RunningSession {
    fn start(env: &TestEnv, name: &str) -> Self {
        let group = env.group_dir(name);
        let pid_file = env.tmp.path().join("child.pid");
        let stub = env.tmp.path().join("waiting-codex");
        std::fs::write(
            &stub,
            format!(
                "#!/usr/bin/env bash\n\
                 if [ \"${{1:-}}\" = \"--version\" ]; then exit 0; fi\n\
                 mkdir -p \"$CODEX_HOME/sessions/2026/12/20\"\n\
                 printf '{{}}\\n' > \"$CODEX_HOME/{ROLLOUT}\"\n\
                 printf '%s' \"$$\" > '{pid}.tmp'\n\
                 mv '{pid}.tmp' '{pid}'\n\
                 exec sleep 60\n",
                pid = pid_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();

        let wrapper = env
            .std_cmd()
            .args(["--account", "default", "--group", name, "exec", "hi"])
            .env("CODEX_SESSION_CHILD_BIN", &stub)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        for _ in 0..200 {
            if pid_file.is_file() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        Self {
            wrapper,
            child_pid: rustix::process::Pid::from_raw(pid.parse().unwrap()).unwrap(),
            group,
        }
    }

    fn kill(&mut self) {
        let _ = self.wrapper.kill();
        let _ = self.wrapper.wait();
        let _ = rustix::process::kill_process(self.child_pid, rustix::process::Signal::KILL);
    }
}

impl Drop for RunningSession {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Link the control path of `group` to `socket`, with old times.
fn link_control_socket(group: &Path, socket: &Path) {
    let control = group.join(CONTROL_SOCKET);
    assert!(
        control.as_os_str().len() > 107,
        "the path must be longer than a socket address can be"
    );
    std::fs::create_dir_all(control.parent().unwrap()).unwrap();
    symlink(socket, control).unwrap();
    make_old(group);
}

#[test]
fn running_session_with_old_times_survives() {
    let env = new_env();
    let session = RunningSession::start(&env, "running");
    make_old(&session.group);

    clean_up(&env);

    assert!(session.group.join(ROLLOUT).exists());
}

#[test]
fn running_session_survives_the_shortest_retention() {
    let env = new_env();
    std::fs::write(
        env.wrapper_user_config_path(),
        "[session]\nretention_days = 1\n",
    )
    .unwrap();
    let session = RunningSession::start(&env, "running");
    make_old(&session.group);
    let unused = old_group(&env, "unused");

    clean_up(&env);

    assert!(session.group.join(ROLLOUT).exists());
    assert!(!unused.exists());
}

#[test]
fn recent_rollout_in_old_folder_survives() {
    let env = new_env();
    let group = old_group(&env, "rollout");
    touch(&group.join(ROLLOUT));

    clean_up(&env);

    assert!(group.join(ROLLOUT).exists());
}

#[test]
fn recent_archived_rollout_survives() {
    let env = new_env();
    let group = old_group(&env, "archived");
    touch(&group.join(ARCHIVED_ROLLOUT));

    clean_up(&env);

    assert!(group.join(ARCHIVED_ROLLOUT).exists());
}

#[test]
fn recent_database_write_survives() {
    let env = new_env();
    let group = old_group(&env, "database");
    touch(&group.join(DATABASE));

    clean_up(&env);

    assert!(group.join(ROLLOUT).exists());
}

#[test]
fn listening_control_socket_survives() {
    let env = new_env();
    let group = old_group(&env, &"s".repeat(64));
    let socket = env.tmp.path().join("server.sock");
    let _listener = UnixListener::bind(&socket).unwrap();
    link_control_socket(&group, &socket);

    clean_up(&env);

    assert!(group.join(ROLLOUT).exists());
}

/// A server that hangs accepts nothing, so its queue fills up. A connection
/// that waits would then block each start.
#[test]
fn full_control_socket_queue_survives() {
    use rustix::net::{AddressFamily, SocketAddrUnix, SocketType};

    let env = new_env();
    let group = old_group(&env, &"f".repeat(64));
    let socket = env.tmp.path().join("hung.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    rustix::net::listen(&listener, 0).unwrap();
    let address = SocketAddrUnix::new(&socket).unwrap();
    let mut queued = Vec::new();
    loop {
        let client = rustix::net::socket(AddressFamily::UNIX, SocketType::STREAM, None).unwrap();
        rustix::fs::fcntl_setfl(&client, rustix::fs::OFlags::NONBLOCK).unwrap();
        match rustix::net::connect(&client, &address) {
            Ok(()) => queued.push(client),
            Err(rustix::io::Errno::WOULDBLOCK) => break,
            Err(errno) => panic!("cannot fill the queue: {errno}"),
        }
        assert!(queued.len() < 100, "the queue never fills");
    }
    link_control_socket(&group, &socket);

    clean_up(&env);

    assert!(group.join(ROLLOUT).exists());
}

/// The delete must not start: without the fix it removed what it could read.
#[test]
fn unreadable_rollout_folder_survives() {
    let env = new_env();
    let group = old_group(&env, "unreadable");
    let sessions = group.join("sessions");
    let set_mode = |mode| {
        std::fs::set_permissions(&sessions, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    set_mode(0o000);

    clean_up(&env);

    set_mode(0o700);
    for file in [ROLLOUT, ARCHIVED_ROLLOUT, DATABASE] {
        assert!(group.join(file).exists(), "{file} is gone");
    }
}

#[test]
fn old_folder_without_activity_is_removed() {
    let env = new_env();
    let group = old_group(&env, "old");

    clean_up(&env);

    assert!(!group.exists());
    assert!(
        env.account_root().join("locks/old.lock").is_file(),
        "the clean-up never deletes a lock file"
    );
}

#[test]
fn dead_socket_link_does_not_keep_the_folder() {
    let env = new_env();

    // The socket file stays, and nobody listens.
    let refused = old_group(&env, &"r".repeat(64));
    let socket = env.tmp.path().join("dead.sock");
    drop(UnixListener::bind(&socket).unwrap());
    link_control_socket(&refused, &socket);

    // The socket file is gone too.
    let dangling = old_group(&env, &"d".repeat(64));
    link_control_socket(&dangling, &env.tmp.path().join("missing.sock"));

    clean_up(&env);

    assert!(!refused.exists());
    assert!(!dangling.exists());
}

#[test]
fn lease_ends_with_a_killed_wrapper() {
    let env = new_env();
    let mut session = RunningSession::start(&env, "killed");
    session.kill();
    make_old(&session.group);

    clean_up(&env);

    assert!(!session.group.exists());
}
