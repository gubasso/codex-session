//! Pass-through command path.
//!
//! What this is: the handler for forwarded child invocations (including
//! bare `codex-session`, which forwards an empty child argv -> Codex TUI).
//! What this is not: clap parsing or child process execution primitives.
#![allow(clippy::missing_errors_doc, clippy::result_large_err)]

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::AtomicI32;

mod launch;
mod resume;

pub(crate) use launch::run_once;

use launch::prepare_invocation;
use resume::run_resume;

/// Pairs the shared child-PID slot with the once-installed signal-forwarding
/// guard. Created once per wrapper invocation by the entry point and reused
/// across every retry attempt — installing a fresh forwarder per attempt
/// would leak iterator threads whose stale `child_pid` Arcs (now `0`) would
/// take the no-child branch on a later signal and terminate the wrapper.
pub(crate) struct SignalSession {
    pub(crate) child_pid: Arc<AtomicI32>,
    pub(crate) guard: crate::adapters::spawner::SignalGuard,
}

impl SignalSession {
    pub(crate) fn install() -> Result<Self, crate::error::AppError> {
        let child_pid = Arc::new(AtomicI32::new(0));
        let guard = crate::adapters::spawner::install_signal_forwarding(Arc::clone(&child_pid))
            .map_err(crate::error::AppError::Io)?;
        Ok(Self { child_pid, guard })
    }
}

/// Run the non-`self` path.
pub(crate) fn run(
    ctx: &crate::context::AppContext,
    argv: &[std::ffi::OsString],
) -> Result<i32, crate::error::AppError> {
    tracing::info!(op = "pass-through", status = "start", argc = argv.len());

    let first_arg = argv.first().and_then(|a| a.to_str()).unwrap_or("");
    match first_arg {
        "login" => {
            let opts = crate::services::account::gate::LoginOptions::from_argv(&argv[1..]);
            return crate::services::account::gate::run_login(ctx, &opts);
        }
        "logout" => return crate::services::account::gate::run_logout(ctx),
        _ => {}
    }

    let target = crate::cli::conversation::target(argv);
    if target != crate::cli::conversation::Target::None {
        return run_resume(ctx, argv, &target);
    }

    let outcome = crate::services::account::gate::ensure(ctx)?;

    if ctx.global.dry_run {
        let resolved = match &outcome {
            crate::services::account::gate::GateOutcome::Resolved(resolved) => resolved.clone(),
            crate::services::account::gate::GateOutcome::AutoDeferred => {
                crate::services::account::resolver::resolve_for_exec(ctx, &HashSet::new())?
            }
        };
        let prepared = prepare_invocation(ctx, argv, &resolved, None)?;
        let dry_ctx = crate::domain::child_invocation::DryRunContext {
            account: resolved.id.to_string(),
            account_source: crate::services::account::resolver::source_label(resolved.source)
                .to_owned(),
        };
        ctx.ui.write_dry_run(
            &crate::domain::child_invocation::dry_run_report_with_context(
                &prepared.invocation,
                Some(&dry_ctx),
            ),
        )?;
        tracing::info!(op = "pass-through", status = "ok", outcome = "dry-run");
        return Ok(0);
    }
    match outcome {
        crate::services::account::gate::GateOutcome::Resolved(resolved) => {
            crate::services::account::retry::single_attempt(ctx, argv, &resolved)
        }
        crate::services::account::gate::GateOutcome::AutoDeferred => {
            if is_interactive_passthrough(argv) {
                crate::services::account::retry::run_auto_interactive(ctx, argv)
            } else {
                crate::services::account::retry::run_auto(ctx, argv)
            }
        }
    }
}

pub(crate) fn has_json_flag(argv: &[std::ffi::OsString]) -> bool {
    argv.iter().any(|arg| arg.to_str() == Some("--json"))
}

/// Shape-only: argv looks like an interactive TUI launch (not exec, not --json).
/// Pure and deterministic so it can be unit-tested without a real terminal.
fn argv_is_interactive_shape(argv: &[std::ffi::OsString]) -> bool {
    if has_json_flag(argv) {
        return false;
    }
    // Forwarded argv always starts with a non-flag verb token: clap's
    // `external_subcommand` capture consumes wrapper global flags first and
    // rejects unknown leading flags with EX_USAGE, so `--flag exec ...` can
    // never reach this predicate.
    // `codex exec ...` and `codex exec resume <id>` are non-interactive streaming runs.
    !is_exec_verb(argv)
}

/// True when the forwarded argv starts with the `exec` verb or its upstream
/// alias `e` (docs/upstream-codex.md F18).
pub(crate) fn is_exec_verb(argv: &[std::ffi::OsString]) -> bool {
    matches!(argv.first().and_then(|a| a.to_str()), Some("exec" | "e"))
}

/// True when this launch is an interactive TUI attached to a real terminal, so the
/// child must inherit stdio (codex checks isatty on stdout/stdin and refuses a pipe).
///
/// Deliberately stricter than `gate::ensure`'s stdin-only interactive check:
/// the stdio capture decision requires an stdout terminal too (codex's
/// `isatty(stdout)` startup check), whereas prompt gating only needs stdin.
fn is_interactive_passthrough(argv: &[std::ffi::OsString]) -> bool {
    argv_is_interactive_shape(argv)
        && crate::ui::terminal::stdout_is_terminal()
        && crate::ui::terminal::stdin_is_terminal()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn av(items: &[&str]) -> Vec<OsString> {
        items.iter().map(|s| OsString::from(*s)).collect()
    }

    #[test]
    fn has_json_flag_present() {
        let argv = vec![
            OsString::from("exec"),
            OsString::from("--json"),
            OsString::from("hello"),
        ];
        assert!(has_json_flag(&argv));
    }

    #[test]
    fn has_json_flag_absent() {
        let argv = vec![OsString::from("exec"), OsString::from("hello")];
        assert!(!has_json_flag(&argv));
    }

    #[test]
    fn has_json_flag_empty() {
        assert!(!has_json_flag(&[]));
    }

    #[test]
    fn has_json_flag_not_exact_match() {
        let argv = vec![OsString::from("--json=true")];
        assert!(!has_json_flag(&argv));
    }

    #[test]
    fn argv_is_interactive_shape_classifies() {
        // Interactive (TUI) shapes:
        assert!(argv_is_interactive_shape(&av(&[]))); // bare TUI
        assert!(argv_is_interactive_shape(&av(&["resume"]))); // interactive picker
        assert!(argv_is_interactive_shape(&av(&["resume", "ID"]))); // interactive resume
        assert!(argv_is_interactive_shape(&av(&["some prompt"]))); // prompt-only TUI
        // Non-interactive shapes:
        assert!(!argv_is_interactive_shape(&av(&["exec", "do"]))); // exec
        assert!(!argv_is_interactive_shape(&av(&["e", "do"]))); // exec alias
        assert!(!argv_is_interactive_shape(&av(&["exec", "resume", "ID"]))); // exec resume
        assert!(!argv_is_interactive_shape(&av(&["--json"]))); // json forces capture
    }
}
