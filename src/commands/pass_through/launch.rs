//! Launch of the child for one attempt.
//!
//! What this is: preparation of `CODEX_HOME`, the child run, and the work
//! after the child ended.
//! What this is not: account selection, retries, or resume routing.
#![allow(clippy::missing_errors_doc, clippy::result_large_err)]

use camino::Utf8PathBuf;

use super::{SignalSession, has_json_flag};
use crate::adapters::spawner::Spawner as _;
use crate::domain::child_invocation::{ChildEnv, ChildInvocation};

/// Run the child for one attempt. Returns the exit code plus stdout and
/// stderr buffers.
///
/// When `capture` is `true`, the child's streams are tee'd to the
/// parent's real stdio **and** independently captured (each capped at
/// `failover::MAX_CAPTURE_BYTES`). The two streams are returned
/// separately so callers can run `failover::classify_run` on each without
/// manufacturing a synthetic interleaving — concatenating them risks
/// false-positive line boundaries (a partial line on stdout joined to a
/// fragment on stderr) and false negatives (real interleaving reordered
/// into a non-matching shape).
///
/// When `capture` is `false`, the child inherits the parent's stdio
/// directly (no pipe, no tee overhead) and the returned buffers are
/// empty.
pub(crate) fn run_once(
    ctx: &crate::context::AppContext,
    argv: &[std::ffi::OsString],
    resolved: &crate::services::account::resolver::ResolvedAccount,
    session: &SignalSession,
    capture: bool,
    group_id_override: Option<&str>,
    stdin_replay: Option<&crate::domain::child_invocation::StdinReplay>,
) -> Result<(i32, Vec<u8>, Vec<u8>), crate::error::AppError> {
    let json_mode = has_json_flag(argv);
    let effective_capture = capture || json_mode;
    let account = &resolved.id;
    tracing::info!(
        op = "pass-through.run-once",
        status = "start",
        argc = argv.len(),
        account = %account
    );
    let prepared = prepare_invocation(ctx, argv, resolved, group_id_override)?;

    let cache_config = cache_config_target(ctx);
    let session_config = prepared.session_dir.path.join("config.toml");
    let PreparedInvocation {
        mut invocation,
        session_dir,
        baseline_projects,
        group_id,
        cwd,
    } = prepared;

    invocation.stdin = stdin_replay.cloned();
    let result = run_child(ctx, invocation, session, effective_capture);
    sync_group_auth_to_seed(ctx, account, &session_dir.path);
    persist_trust(&session_config, &cache_config, baseline_projects.as_ref());
    crate::services::hook_trust::collect(&session_dir.path, &ctx.config.paths.state_dir);

    if json_mode
        && let Ok((_, stdout_buf, _)) = &result
        && let Some(thread_id) =
            crate::services::session::thread_index::extract_thread_id(stdout_buf)
    {
        let entry = crate::services::session::thread_index::ThreadEntry {
            thread_id,
            account: resolved.id.to_string(),
            group_id,
            cwd,
            created_at: crate::services::session::thread_index::utc_now_rfc3339(),
        };
        if let Err(err) =
            crate::services::session::thread_index::append(&ctx.config.paths.state_dir, &entry)
        {
            tracing::warn!(
                op = "thread_index.append",
                thread_id = %entry.thread_id,
                err = %err,
                "failed to append thread index entry"
            );
        }
    }
    result
}

pub(super) struct PreparedInvocation {
    pub(super) invocation: ChildInvocation,
    session_dir: crate::services::session::dir::SessionDir,
    baseline_projects: Option<toml::Table>,
    group_id: String,
    cwd: camino::Utf8PathBuf,
}

pub(super) fn prepare_invocation(
    ctx: &crate::context::AppContext,
    argv: &[std::ffi::OsString],
    resolved: &crate::services::account::resolver::ResolvedAccount,
    group_id_override: Option<&str>,
) -> Result<PreparedInvocation, crate::error::AppError> {
    ctx.ensure_child_version()?;
    let child_binary = ctx.resolved_child().map_err(map_child_err)?;

    let group_id = if let Some(override_gid) = group_id_override {
        match override_gid.parse::<crate::services::session::group_id::GroupId>() {
            Ok(gid) => gid.as_str().to_owned(),
            Err(reason) => {
                tracing::warn!(
                    op = "prepare.group_id_override",
                    override_gid,
                    reason = %reason,
                    "invalid group_id in thread index; falling back to current"
                );
                let group = crate::services::session::group_id::current(ctx)?;
                group.id.as_str().to_owned()
            }
        }
    } else {
        let group = crate::services::session::group_id::current(ctx)?;
        group.id.as_str().to_owned()
    };
    let root = crate::services::session::dir::resolve_session_root(
        ctx.config.paths.runtime_dir.as_deref(),
        &ctx.config.paths.state_dir,
    )?;
    let account = &resolved.id;
    let session_dir = crate::services::session::dir::session_dir(&root.path, account, &group_id)?;
    let cwd = current_cwd()?;
    let config_recipe = ctx.config.config_recipe.active.clone();
    materialize_account_auth_seed(ctx, account, &session_dir.path)?;

    let hook_state = crate::services::hook_trust::collect_before_compose(
        &session_dir.path,
        &ctx.config.paths.state_dir,
    );
    let (env, baseline_projects) = if let Some(recipe_name) = config_recipe.as_deref() {
        let composition = crate::services::config_recipe::compose(
            recipe_name,
            &crate::services::config_recipe::ConfigRecipePaths {
                recipes_dir: ctx.config.config_recipe.recipes_dir.clone(),
                configs_dir: ctx.config.config_recipe.configs_dir.clone(),
                profiles_dir: ctx.config.config_recipe.profiles_dir.clone(),
                cache_config: cache_config_path(ctx),
            },
        )?;
        crate::services::config_recipe::write_session_artifacts(&composition, &session_dir.path)?;
        (composition.env, composition.baseline_projects)
    } else {
        crate::services::config_recipe::write_stock_session_artifacts(&session_dir.path)?;
        (std::collections::BTreeMap::new(), None)
    };
    hook_state.restore();

    let meta = crate::services::session::meta::SessionMeta::new(
        config_recipe.as_deref(),
        &group_id,
        cwd.as_ref(),
        account.as_str(),
        crate::services::account::resolver::source_label(resolved.source),
    );
    crate::services::session::meta::write(&session_dir.path, &meta)?;

    let mut child_env = ChildEnv::scrubbed_default();
    child_env
        .set
        .push(("CODEX_HOME".to_owned(), session_dir.path.clone().into()));
    for (key, value) in env {
        if key.starts_with("CODEX_SESSION_") {
            return Err(crate::config::ConfigError::EnvKeyInvalid {
                key,
                reason: "CODEX_SESSION_* keys are wrapper-private and may not be injected"
                    .to_owned(),
            }
            .into());
        }
        child_env.set.push((key, value.into()));
    }

    let inv = ChildInvocation {
        binary: child_binary.clone(),
        args: argv.to_vec(),
        env: child_env,
        stdin: None,
    };

    Ok(PreparedInvocation {
        invocation: inv,
        session_dir,
        baseline_projects,
        group_id,
        cwd,
    })
}

fn persist_trust(
    session_config: &camino::Utf8Path,
    cache_config: &camino::Utf8Path,
    baseline: Option<&toml::Table>,
) {
    match crate::services::trust_sync::persist_projects(session_config, cache_config, baseline) {
        Ok(crate::services::trust_sync::TrustSyncOutcome::Unchanged) => {
            tracing::debug!(op = "trust.persist", outcome = "unchanged");
        }
        Ok(crate::services::trust_sync::TrustSyncOutcome::Wrote { added, changed }) => {
            tracing::info!(
                op = "trust.persist",
                outcome = "wrote",
                added,
                changed,
                path = %cache_config
            );
        }
        Err(err) => {
            tracing::warn!(
                op = "trust.persist",
                status = "error",
                err.kind = err.kind(),
                err = %err,
                path = %err.path(),
            );
        }
    }
}

fn run_child(
    ctx: &crate::context::AppContext,
    inv: ChildInvocation,
    session: &SignalSession,
    capture: bool,
) -> Result<(i32, Vec<u8>, Vec<u8>), crate::error::AppError> {
    let (status, stdout, stderr) = if capture {
        let spawn_result = ctx.spawner.spawn_and_wait_output(inv, &session.child_pid);
        session
            .child_pid
            .store(0, std::sync::atomic::Ordering::SeqCst);
        let output = spawn_result?;
        (output.status, output.stdout, output.stderr)
    } else {
        let spawn_result = ctx.spawner.spawn_and_wait(inv, &session.child_pid);
        session
            .child_pid
            .store(0, std::sync::atomic::Ordering::SeqCst);
        let status = spawn_result?;
        (status, Vec::new(), Vec::new())
    };

    let exit_code = finalize_child_status(status, &session.guard)?;
    Ok((exit_code, stdout, stderr))
}

fn materialize_account_auth_seed(
    ctx: &crate::context::AppContext,
    account: &crate::services::account::AccountId,
    session_dir: &camino::Utf8Path,
) -> Result<(), crate::error::AppError> {
    let registry = crate::services::account::registry::Registry::from_config(&ctx.config);
    let seed = registry.group_auth_seed_path(account);
    let group_auth = session_dir.join("auth.json");
    if group_auth.as_std_path().exists() || !seed.as_std_path().exists() {
        return Ok(());
    }
    let bytes = crate::services::auth::secure_file_read(&seed)?;
    crate::adapters::fs::atomic_write(&group_auth, &bytes)
        .map_err(crate::services::auth::AuthError::from)?;
    Ok(())
}

/// Propagate token refreshes from the session group copy back to the account seed.
/// See `docs/auth-gate-spec.md` §6 for rationale.
fn sync_group_auth_to_seed(
    ctx: &crate::context::AppContext,
    account: &crate::services::account::AccountId,
    session_dir: &camino::Utf8Path,
) {
    let group_auth = session_dir.join("auth.json");
    let registry = crate::services::account::registry::Registry::from_config(&ctx.config);
    let seed = registry.group_auth_seed_path(account);

    let Ok(group_bytes) = std::fs::read(group_auth.as_std_path()) else {
        return;
    };
    let seed_bytes = std::fs::read(seed.as_std_path()).unwrap_or_default();
    if group_bytes == seed_bytes {
        return;
    }
    tracing::info!(
        op = "auth.sync",
        account = %account,
        "group auth differs from seed; syncing refreshed token back"
    );
    if let Err(err) = crate::adapters::fs::atomic_write(&seed, &group_bytes) {
        tracing::warn!(
            op = "auth.sync",
            account = %account,
            error = %err,
            "failed to sync refreshed auth back to seed"
        );
    }
}

fn finalize_child_status(
    status: std::process::ExitStatus,
    sig_guard: &crate::adapters::spawner::SignalGuard,
) -> Result<i32, crate::error::AppError> {
    match status.code() {
        // Child exited cleanly. If the wrapper itself observed a fatal
        // signal (e.g. user pressed Ctrl-C and the child trapped it),
        // surface it with conventional shell semantics (exit 128+sig).
        // The kernel never reported a signal on the child, so this is
        // the only chance we have to propagate the user's intent.
        Some(0) => sig_guard.observed_signal().map_or(Ok(0), |signal| {
            let synthetic =
                <std::process::ExitStatus as std::os::unix::process::ExitStatusExt>::from_raw(
                    signal,
                );
            Err(crate::error::AppError::ChildSignaled(synthetic))
        }),
        Some(code) => Ok(code),
        // Child died of a signal. Prefer the kernel-reported status — it
        // names the exact signal the child took (which may differ from
        // the signal the wrapper observed, e.g. when the child SIGSEGV'd
        // independently of the user's Ctrl-C).
        None => Err(crate::error::AppError::ChildSignaled(status)),
    }
}

pub(super) fn current_cwd() -> Result<Utf8PathBuf, crate::config::ConfigError> {
    Utf8PathBuf::try_from(std::env::current_dir().map_err(crate::config::ConfigError::CurrentDir)?)
        .map_err(crate::config::ConfigError::from)
}

fn map_child_err(err: &crate::adapters::spawner::SpawnerError) -> crate::error::AppError {
    match err {
        crate::adapters::spawner::SpawnerError::NotFound {
            tried,
            path_searched,
        } => crate::error::AppError::ChildNotFound {
            tried: tried.clone().into_std_path_buf(),
            path_searched: path_searched.clone(),
        },
        crate::adapters::spawner::SpawnerError::NotExecutable { path } => {
            crate::error::AppError::ChildNotExecutable {
                path: path.clone().into_std_path_buf(),
            }
        }
        crate::adapters::spawner::SpawnerError::Recursion { path } => {
            crate::error::AppError::ChildRecursion { path: path.clone() }
        }
        crate::adapters::spawner::SpawnerError::Exec(io) => {
            crate::error::AppError::ChildExec(std::io::Error::new(io.kind(), io.to_string()))
        }
        crate::adapters::spawner::SpawnerError::NonUtf8Path(_) => {
            crate::error::AppError::Other(anyhow::anyhow!("non-utf8 child path"))
        }
    }
}

fn cache_config_path(ctx: &crate::context::AppContext) -> Option<Utf8PathBuf> {
    let path = cache_config_target(ctx);
    path.is_file().then_some(path)
}

/// Canonical cache config target path — used both as the source of the
/// machine-local layer during `compose()` (gated on existence by
/// `cache_config_path`) and as the destination for trust-sync writes.
/// Always `<cache_dir>/configs.toml`.
fn cache_config_target(ctx: &crate::context::AppContext) -> Utf8PathBuf {
    ctx.config.paths.cache_dir.join("configs.toml")
}
