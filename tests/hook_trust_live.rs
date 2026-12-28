//! Live check of the carried hook trust against the real `codex`.
//!
//! It trusts a hook through `codex-session app-server`, with the same request
//! as the `/hooks` screen of Codex, and lists the hooks again in another
//! account and group. The hook must be `trusted` there, and `modified` after a
//! change of its command. A run of `codex-session exec` then shows that Codex
//! runs the trusted hook and skips the changed one.
//!
//! The check needs a `codex` on the `PATH` and no login. It sends no message to
//! a model: the model provider is a local server that refuses each request, and
//! Codex runs a `SessionStart` hook before it connects. The plugins of Codex are
//! off, because Codex fetches their list from the network. Every folder is a
//! throwaway folder, and the login file is made up.
//!
//! Tier: Live, because it runs the real `codex`.
//! Invocation:
//! `CODEX_SESSION_LIVE_TESTS=1 cargo nextest run --profile live -E 'binary(hook_trust_live)'`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(missing_docs)]

mod support;

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};
use support::TestEnv;
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

fn live_tests_enabled() -> bool {
    std::env::var("CODEX_SESSION_LIVE_TESTS").is_ok_and(|v| v == "1" || v == "true")
}

/// A model provider that answers each request with an error. A closed port does
/// not end a run, because Codex then waits for the network.
struct Provider {
    runtime: tokio::runtime::Runtime,
    server: MockServer,
}

impl Provider {
    fn start() -> Self {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let server = runtime.block_on(async {
            let server = MockServer::start().await;
            Mock::given(any())
                .respond_with(ResponseTemplate::new(400))
                .mount(&server)
                .await;
            server
        });
        Self { runtime, server }
    }

    fn requests(&self) -> usize {
        let requests = self.runtime.block_on(self.server.received_requests());
        requests.unwrap().len()
    }
}

fn set_hook(env: &TestEnv, provider: &Provider, command: &str) {
    let url = provider.server.uri();
    let layer = format!(
        r#"model_provider = "local"
check_for_update_on_startup = false

[analytics]
enabled = false

[features]
plugins = false

[model_providers.local]
name = "local"
base_url = "{url}/v1"
request_max_retries = 0
stream_max_retries = 0

[[hooks.SessionStart]]

[[hooks.SessionStart.hooks]]
type = "command"
command = "{command}"
"#
    );
    env.install_config_recipe("default", "config-layers:\n  - base\n", &[("base", &layer)]);
}

/// `codex-session` around the real `codex`, in the throwaway folders.
fn command(env: &TestEnv, state_home: &Path, account: &str, group: &str) -> Command {
    let codex = which::which("codex").expect("the live check needs codex on the PATH");
    let mut cmd = env.std_cmd();
    cmd.env("XDG_STATE_HOME", state_home)
        .env("XDG_DATA_HOME", env.tmp.path().join("data"))
        .env("CODEX_SESSION_CHILD_BIN", codex)
        .current_dir(&env.home)
        .args(["--account", account, "--group", group]);
    cmd
}

/// Start a session with `exec`. It fails at the provider, after the hooks of
/// the session start.
fn exec(env: &TestEnv, provider: &Provider, state_home: &Path, account: &str, group: &str) {
    let before = provider.requests();
    let output = command(env, state_home, account, group)
        .args(["exec", "--skip-git-repo-check", "hi"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    // The run got as far as the provider, so a hook that did not run was
    // skipped and not merely missed.
    assert!(provider.requests() > before, "{stderr}");
}

/// One `codex-session app-server` with its stdio.
struct AppServer {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Value>,
    next_id: u64,
}

impl AppServer {
    fn start(env: &TestEnv, state_home: &Path, account: &str, group: &str) -> Self {
        let mut child = command(env, state_home, account, group)
            .arg("app-server")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, messages) = channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                if let Ok(message) = serde_json::from_str(&line)
                    && sender.send(message).is_err()
                {
                    break;
                }
            }
        });
        let mut server = Self {
            child,
            stdin,
            messages,
            next_id: 0,
        };
        let client = json!({"name": "hook-trust-live", "version": "0"});
        server.request("initialize", &json!({ "clientInfo": client }));
        server.send(&json!({"method": "initialized"}));
        server
    }

    fn send(&mut self, message: &Value) {
        writeln!(self.stdin, "{message}").unwrap();
    }

    fn request(&mut self, method: &str, params: &Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"id": id, "method": method, "params": params}));
        loop {
            let mut message = self
                .messages
                .recv_timeout(Duration::from_secs(20))
                .unwrap_or_else(|err| panic!("no answer to {method}: {err}"));
            if message["id"] == json!(id) {
                assert!(message["error"].is_null(), "{method}: {message}");
                return message["result"].take();
            }
        }
    }

    /// The one hook of the layer.
    fn hook(&mut self) -> Value {
        let result = self.request("hooks/list", &json!({ "cwds": [] }));
        let hooks = result["data"][0]["hooks"].as_array().unwrap();
        assert_eq!(hooks.len(), 1, "{result}");
        hooks[0].clone()
    }

    fn trust(&mut self, hook: &Value) {
        let key = hook["key"].as_str().unwrap();
        let state = json!({ key: { "trusted_hash": hook["currentHash"] } });
        let edit = json!({"keyPath": "hooks.state", "value": state, "mergeStrategy": "upsert"});
        self.request(
            "config/batchWrite",
            &json!({ "edits": [edit], "reloadUserConfig": true }),
        );
    }

    /// Close the input, which ends the server, and wait for the wrapper.
    fn stop(self) {
        let Self {
            mut child, stdin, ..
        } = self;
        drop(stdin);
        assert!(child.wait().unwrap().success());
    }
}

/// The status of the hook at a new start.
fn status(env: &TestEnv, state_home: &Path, account: &str, group: &str) -> String {
    let mut server = AppServer::start(env, state_home, account, group);
    let hook = server.hook();
    server.stop();
    hook["trustStatus"].as_str().unwrap().to_owned()
}

fn check_trust_is_carried(env: &TestEnv, state_home: &Path) {
    let provider = Provider::start();
    let ran = env.tmp.path().join("ran");
    let changed_ran = env.tmp.path().join("changed-ran");
    let touch = |path: &Path| format!("touch '{}'", path.display());

    set_hook(env, &provider, &touch(&ran));
    exec(env, &provider, state_home, "alpha", "g1");
    assert!(!ran.exists(), "nobody trusted the hook yet");

    let mut server = AppServer::start(env, state_home, "alpha", "g1");
    let hook = server.hook();
    assert_eq!(hook["trustStatus"], "untrusted");
    server.trust(&hook);
    assert_eq!(server.hook()["trustStatus"], "trusted");
    server.stop();

    assert_eq!(status(env, state_home, "alpha", "g1"), "trusted");
    assert_eq!(status(env, state_home, "beta", "g2"), "trusted");

    exec(env, &provider, state_home, "beta", "g2");
    assert!(ran.exists(), "the trusted hook runs in the second account");

    set_hook(env, &provider, &touch(&changed_ran));
    assert_eq!(status(env, state_home, "beta", "g2"), "modified");
    assert_eq!(status(env, state_home, "alpha", "g1"), "modified");
    exec(env, &provider, state_home, "beta", "g2");
    assert!(!changed_ran.exists(), "the changed hook does not run");
}

fn live_env() -> TestEnv {
    let env = TestEnv::new_empty();
    for account in ["alpha", "beta"] {
        env.seed_account(account, "{\"OPENAI_API_KEY\":\"made-up-key\"}\n");
    }
    env
}

#[test]
fn live_codex_accepts_the_carried_trust() {
    if !live_tests_enabled() {
        eprintln!("skipped: set CODEX_SESSION_LIVE_TESTS=1 to run live tests");
        return;
    }
    let env = live_env();
    check_trust_is_carried(&env, &env.state_home);
}

/// Codex resolves `CODEX_HOME` before it builds a key, so the carried key
/// must hold the resolved path.
#[test]
fn live_codex_accepts_the_carried_trust_behind_a_symlink() {
    if !live_tests_enabled() {
        eprintln!("skipped: set CODEX_SESSION_LIVE_TESTS=1 to run live tests");
        return;
    }
    let env = live_env();
    let link = env.tmp.path().join("state-link");
    std::os::unix::fs::symlink(&env.state_home, &link).unwrap();
    check_trust_is_carried(&env, &link);
}
