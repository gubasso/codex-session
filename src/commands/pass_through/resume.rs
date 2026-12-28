//! Conversation path of the pass-through command.
//!
//! What this is: routing of a command that names a conversation to the
//! account and the group that own it.
//! What this is not: preparation or run of the child.
#![allow(clippy::missing_errors_doc, clippy::result_large_err)]

use super::launch::{current_cwd, prepare_invocation, run_once};
use super::{SignalSession, has_json_flag, is_interactive_passthrough};
use crate::cli::conversation::{self, Target};
use crate::clock::now_unix;
use crate::services::account::error::ConversationMatch;
use crate::services::account::resolver::{AccountResolutionSource, ResolvedAccount};
use crate::services::account::{AccountError, AccountId};
use crate::services::session::{group_id::GroupId, rollout_scan, thread_index};

/// The account and the group that own a conversation.
struct Owner {
    resolved: ResolvedAccount,
    group_id: String,
    thread_id: String,
    /// The entry that the thread index misses. Only a real run that resumes the
    /// conversation writes it, never a `--dry-run`.
    missing_entry: Option<thread_index::ThreadEntry>,
}

impl Owner {
    fn from_index(entry: thread_index::ThreadEntry) -> Result<Self, crate::error::AppError> {
        let malformed = |what: &str, value: &str, reason: &str| {
            anyhow::anyhow!(
                "thread index entry for `{}` contains malformed {what} `{value}`: {reason}",
                entry.thread_id,
            )
        };
        let id: AccountId = entry
            .account
            .parse()
            .map_err(|reason: String| malformed("account", &entry.account, &reason))?;
        // With a malformed group, the launch falls back to the current one.
        entry
            .group_id
            .parse::<GroupId>()
            .map_err(|reason| malformed("group", &entry.group_id, &reason))?;
        Ok(Self {
            resolved: ResolvedAccount {
                id,
                source: AccountResolutionSource::ThreadIndex,
            },
            group_id: entry.group_id,
            thread_id: entry.thread_id,
            missing_entry: None,
        })
    }

    fn from_scan(
        account: AccountId,
        group_id: String,
        thread_id: String,
    ) -> Result<Self, crate::error::AppError> {
        let missing_entry = Some(thread_index::ThreadEntry {
            thread_id: thread_id.clone(),
            account: account.to_string(),
            group_id: group_id.clone(),
            cwd: current_cwd()?,
            created_at: thread_index::utc_now_rfc3339(),
        });
        Ok(Self {
            resolved: ResolvedAccount {
                id: account,
                source: AccountResolutionSource::RolloutScan,
            },
            group_id,
            thread_id,
            missing_entry,
        })
    }

    /// A clean-up or a deletion can leave an index entry with no conversation.
    /// Codex creates the rollout before it ends, and the wrapper writes the entry
    /// after that, so a live conversation always passes.
    fn has_rollout(
        &self,
        root: Option<&camino::Utf8Path>,
        unreadable: &mut rollout_scan::Unreadable,
    ) -> bool {
        root.is_some_and(|root| {
            rollout_scan::find_in_group(
                root,
                &self.resolved.id,
                &self.group_id,
                &self.thread_id,
                unreadable,
            )
            .is_some()
        })
    }

    fn as_match(&self) -> ConversationMatch {
        ConversationMatch {
            thread_id: self.thread_id.clone(),
            account: self.resolved.id.clone(),
            group_id: self.group_id.clone(),
        }
    }
}

/// Find the owner of an id or a name, or fail. Never fall back to another
/// account: codex looks only in its own `CODEX_HOME` there.
fn find_owner(
    ctx: &crate::context::AppContext,
    conversation: &str,
) -> Result<Owner, crate::error::AppError> {
    // Codex accepts an id in capital letters and stores it in small ones.
    let lower_case;
    let conversation = if rollout_scan::is_uuid(conversation) {
        lower_case = conversation.to_ascii_lowercase();
        &lower_case
    } else {
        conversation
    };
    let state_dir = &ctx.config.paths.state_dir;
    let root = session_root(ctx)?;
    let mut unreadable = rollout_scan::Unreadable::default();
    let indexed = thread_index::lookup(state_dir, conversation)?
        .map(Owner::from_index)
        .transpose()?;
    let indexed = match indexed {
        Some(owner) if owner.has_rollout(root.as_deref(), &mut unreadable) => return Ok(owner),
        stale => stale,
    };

    let registry = crate::services::account::registry::Registry::from_config(&ctx.config);
    if let Some(root) = root {
        let accounts: Vec<_> = registry.list()?.into_iter().map(|entry| entry.id).collect();
        if let Some(owner) =
            rollout_scan::find_owner(&root, &accounts, conversation, &mut unreadable)
        {
            tracing::info!(
                op = "resume.resolve",
                thread_id = %conversation,
                account = %owner.account,
                group_id = %owner.group_id,
                session_dir = %owner.session_dir,
                rollout_path = %owner.rollout_path,
                source = "rollout-scan",
            );
            return Owner::from_scan(owner.account, owner.group_id, conversation.to_owned());
        }
        if !rollout_scan::is_uuid(conversation)
            && let Some(owner) =
                find_named_owner(ctx, &root, &accounts, conversation, &mut unreadable)?
        {
            return Ok(owner);
        }
    }

    if let Some(owner) = &indexed {
        registry.expect_account_dir(&owner.resolved.id)?;
    }
    Err(owner_missing(ctx, conversation, indexed.is_some(), unreadable)?.into())
}

fn owner_missing(
    ctx: &crate::context::AppContext,
    conversation: &str,
    gone: bool,
    unreadable: rollout_scan::Unreadable,
) -> Result<AccountError, crate::error::AppError> {
    // The conversation is possibly there, so do not call it unknown or gone.
    if let Some((path, source)) = unreadable.0 {
        return Ok(AccountError::RegistryIo { path, source });
    }
    let recent = thread_index::recent_entries(&ctx.config.paths.state_dir, 5)?
        .into_iter()
        .filter(|entry| entry.thread_id != conversation)
        .map(|entry| crate::services::account::error::ThreadCandidate {
            thread_id: entry.thread_id,
            account: entry.account,
            group_id: entry.group_id,
            created_at: entry.created_at,
        })
        .collect();
    Ok(AccountError::ResumeOwnerMissing {
        conversation: conversation.to_owned(),
        gone,
        recent,
    })
}

fn find_named_owner(
    ctx: &crate::context::AppContext,
    root: &camino::Utf8Path,
    accounts: &[AccountId],
    name: &str,
    unreadable: &mut rollout_scan::Unreadable,
) -> Result<Option<Owner>, crate::error::AppError> {
    let mut matches = rollout_scan::find_by_name(root, accounts, name, unreadable);
    if matches.len() > 1 {
        return Err(AccountError::ConversationAmbiguous {
            name: name.to_owned(),
            matches: matches
                .into_iter()
                .map(|thread| ConversationMatch {
                    thread_id: thread.thread_id,
                    account: thread.account,
                    group_id: thread.group_id,
                })
                .collect(),
        }
        .into());
    }
    let Some(thread) = matches.pop() else {
        return Ok(None);
    };
    tracing::info!(
        op = "resume.resolve",
        thread_id = %thread.thread_id,
        account = %thread.account,
        group_id = %thread.group_id,
        source = "session-name",
    );
    let indexed = thread_index::lookup(&ctx.config.paths.state_dir, &thread.thread_id)?
        .is_some_and(|entry| {
            entry.account == thread.account.as_str() && entry.group_id == thread.group_id
        });
    let mut owner = Owner::from_scan(thread.account, thread.group_id, thread.thread_id)?;
    if indexed {
        owner.missing_entry = None;
    }
    Ok(Some(owner))
}

/// The folder that holds the groups of all accounts, if it exists.
fn session_root(
    ctx: &crate::context::AppContext,
) -> Result<Option<camino::Utf8PathBuf>, crate::error::AppError> {
    let inspected = crate::services::session::dir::inspect_session_root(
        ctx.config.paths.runtime_dir.as_deref(),
        &ctx.config.paths.state_dir,
    )?;
    Ok(
        (!inspected.root_missing && !inspected.accounts_subdir_missing)
            .then_some(inspected.root.path),
    )
}

/// One command runs in one `CODEX_HOME`, so all its conversations need the
/// same owner.
fn find_common_owner(
    ctx: &crate::context::AppContext,
    conversations: &[String],
) -> Result<Owner, crate::error::AppError> {
    let mut owners = conversations
        .iter()
        .map(|conversation| find_owner(ctx, conversation))
        .collect::<Result<Vec<_>, _>>()?;
    let differ = owners.windows(2).any(|pair| {
        pair[0].resolved.id != pair[1].resolved.id || pair[0].group_id != pair[1].group_id
    });
    if differ {
        return Err(AccountError::ConversationOwnersDiffer {
            matches: owners.iter().map(Owner::as_match).collect(),
        }
        .into());
    }
    if owners.is_empty() {
        return Err(anyhow::anyhow!("the command names no conversation").into());
    }
    Ok(owners.swap_remove(0))
}

fn find_last_owner(
    ctx: &crate::context::AppContext,
    all_groups: bool,
) -> Result<Owner, crate::error::AppError> {
    let state_dir = &ctx.config.paths.state_dir;
    let (entry, scope) = if all_groups {
        (
            thread_index::last_any(state_dir)?,
            crate::services::account::error::ResumeIndexScope::AllGroups,
        )
    } else {
        let group = crate::services::session::group_id::current(ctx)?;
        (
            thread_index::last_for_group(state_dir, group.id.as_str())?,
            crate::services::account::error::ResumeIndexScope::CurrentGroup,
        )
    };
    let Some(entry) = entry else {
        return Err(AccountError::ResumeIndexEmpty { scope }.into());
    };
    let owner = Owner::from_index(entry)?;
    crate::services::account::registry::Registry::from_config(&ctx.config)
        .expect_account_dir(&owner.resolved.id)?;
    let mut unreadable = rollout_scan::Unreadable::default();
    if owner.has_rollout(session_root(ctx)?.as_deref(), &mut unreadable) {
        Ok(owner)
    } else {
        Err(owner_missing(ctx, &owner.thread_id, true, unreadable)?.into())
    }
}

/// Run a command in the account and the group of the conversation it names.
pub(super) fn run_resume(
    ctx: &crate::context::AppContext,
    argv: &[std::ffi::OsString],
    target: &Target,
) -> Result<i32, crate::error::AppError> {
    tracing::info!(op = "resume", status = "start", ?target);

    let command = conversation::command(argv);
    let starts_turn = command.is_some_and(conversation::Command::starts_turn);
    let (owner, effective_argv) = match target {
        Target::None => return Err(anyhow::anyhow!("the command names no conversation").into()),
        Target::Last { all_groups } => {
            let owner = find_last_owner(ctx, *all_groups)?;
            let argv = conversation::last_to_id(argv, &owner.thread_id);
            (owner, argv)
        }
        Target::Named(conversations) => {
            let owner = find_common_owner(ctx, conversations)?;
            let argv = conversation::name_to_id(argv, &owner.thread_id);
            (owner, argv)
        }
    };
    let Owner {
        resolved,
        group_id,
        thread_id,
        missing_entry,
    } = owner;
    warn_ignored_pin(ctx, &thread_id, &resolved.id)?;

    // This path bypasses `gate::ensure`, so mirror its auth assessment
    // here (see `gate::assess`): first confirm the owner account still exists
    // (stale index / rollout data can resolve to a removed account → `NotFound`
    // with a real remediation), then check the auth seed. A bare seed
    // `.exists()` check alone would misreport a deleted account as `AuthMissing`
    // and hint `account refresh <name>` for an account that no longer exists.
    let registry = crate::services::account::registry::Registry::from_config(&ctx.config);
    registry.expect_account_dir(&resolved.id)?;
    let seed = registry.group_auth_seed_path(&resolved.id);
    if !seed.as_std_path().exists() {
        return Err(AccountError::AuthMissing { name: resolved.id }.into());
    }

    // The other commands start no turn, so the quota does not matter to them.
    if starts_turn && let Some(owner) = resume_preflight_block(ctx, &registry, &resolved)? {
        return Err(AccountError::ResumeBlocked {
            thread_id,
            owner,
            others: resume_other_lines(ctx, &registry, &resolved.id)?,
        }
        .into());
    }

    if ctx.global.dry_run {
        return write_dry_run(ctx, &effective_argv, &resolved, &group_id);
    }

    // Real execution only (never under `--dry-run`): announce the recovery and
    // backfill the thread index so the next resume is a clean hit. The last
    // entry is what `--last` resumes, so only a resume adds one.
    if let Some(entry) = missing_entry
        && command.is_some_and(conversation::Command::resumes)
    {
        announce_and_backfill_recovery(ctx, &thread_id, &resolved.id, &entry)?;
    }

    let session = SignalSession::install()?;
    let interactive = is_interactive_passthrough(argv);
    let (exit_code, stdout, stderr) = run_once(
        ctx,
        &effective_argv,
        &resolved,
        &session,
        !interactive,
        Some(&group_id),
        None,
    )?;
    if starts_turn
        && !interactive
        && let Some(err) = resume_blocked_from_live_rate_limit(
            ctx,
            &registry,
            &resolved,
            &thread_id,
            &group_id,
            exit_code,
            has_json_flag(&effective_argv),
            &stdout,
            &stderr,
        )?
    {
        return Err(err.into());
    }
    Ok(exit_code)
}

/// A conversation is bound to its account (F16), so an explicit `--account` or
/// environment pin cannot move it. Say so instead of silently dropping the pin.
fn warn_ignored_pin(
    ctx: &crate::context::AppContext,
    thread_id: &str,
    owner: &AccountId,
) -> Result<(), crate::error::AppError> {
    if let crate::services::account::resolver::AccountIntent::Pinned { id: pinned, .. } =
        crate::services::account::resolver::intent(ctx)?
        && pinned != *owner
    {
        ctx.ui.write_warning(&format!(
            "warning: --account '{pinned}' ignored; thread {thread_id} owned by {owner} \
            (a conversation always runs in the account of its owner)"
        ))?;
        tracing::warn!(
            op = "resume",
            pinned = %pinned,
            owner = %owner,
            "explicit account pin overridden by thread owner"
        );
    }
    Ok(())
}

fn write_dry_run(
    ctx: &crate::context::AppContext,
    argv: &[std::ffi::OsString],
    resolved: &ResolvedAccount,
    group_id: &str,
) -> Result<i32, crate::error::AppError> {
    let prepared = prepare_invocation(ctx, argv, resolved, Some(group_id))?;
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
    tracing::info!(op = "resume", status = "ok", outcome = "dry-run");
    Ok(0)
}

/// On the real (non-dry-run) execution path, emit the rollout-scan recovery
/// warning and backfill the thread index so the next resume is a clean index
/// hit. A failed append is non-fatal (logged, not surfaced).
fn announce_and_backfill_recovery(
    ctx: &crate::context::AppContext,
    thread_id: &str,
    owner: &crate::services::account::AccountId,
    entry: &crate::services::session::thread_index::ThreadEntry,
) -> Result<(), crate::error::AppError> {
    ctx.ui.write_warning(&format!(
        "warning: thread index had no entry for thread {thread_id}; \
        recovered owner '{owner}' from rollout store; pinned resume to it"
    ))?;
    if let Err(err) =
        crate::services::session::thread_index::append(&ctx.config.paths.state_dir, entry)
    {
        tracing::warn!(
            op = "thread_index.append",
            thread_id = %entry.thread_id,
            err = %err,
            "failed to append recovered thread index entry"
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn resume_blocked_from_live_rate_limit(
    ctx: &crate::context::AppContext,
    registry: &crate::services::account::registry::Registry,
    resolved: &crate::services::account::resolver::ResolvedAccount,
    thread_id: &str,
    group_id: &str,
    exit_code: i32,
    json_mode: bool,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<Option<crate::services::account::AccountError>, crate::error::AppError> {
    let events = crate::services::account::codex_events::scan_events(stdout);
    let Some(classification) = crate::services::account::failover::classify_run(
        &events, exit_code, json_mode, stdout, stderr,
    ) else {
        return Ok(None);
    };
    // The resume path is account-bound and cannot rotate, so only a rate limit
    // or credit exhaustion blocks the resume (-> `ResumeBlocked`). The unhandled categories that
    // `run_auto` surfaces via `codex_unhandled_error` get the same styled
    // stderr + log-pointer UX here too, instead of letting codex's raw output
    // stand silently. Auth failures keep the existing pass-through behavior.
    match &classification.category {
        crate::services::account::failover::Category::RateLimit(_) => {}
        crate::services::account::failover::Category::CreditExhausted => {
            // Resume is owner-bound, so credit exhaustion blocks it just like
            // a rate limit — but with credit-specific labels, and a
            // reset-aware cooldown derived from the owner's own usage windows
            // (the error carries no reset; see `retry::credit_cooldown` and
            // docs/upstream-codex.md §F9).
            let (reset, source) =
                crate::services::account::retry::credit_cooldown(ctx, &resolved.id);
            crate::services::account::retry::write_cooldown(
                registry,
                &resolved.id,
                "credits",
                &classification.snippet,
                reset,
                source,
            )?;
            let owner = crate::services::account::retry::account_outcome_line(
                ctx,
                registry,
                &resolved.id,
                crate::services::account::error::OutcomeState::CreditExhausted,
                format!("out of credits: {}", classification.snippet),
            );
            return Ok(Some(
                crate::services::account::AccountError::ResumeBlocked {
                    thread_id: thread_id.to_owned(),
                    owner,
                    others: resume_other_lines(ctx, registry, &resolved.id)?,
                },
            ));
        }
        crate::services::account::failover::Category::NoRolloutFound => {
            let rollout = session_root(ctx)?.and_then(|root| {
                rollout_scan::find_in_group(
                    &root,
                    &resolved.id,
                    group_id,
                    thread_id,
                    &mut rollout_scan::Unreadable::default(),
                )
            });
            // Codex refuses an archived conversation and says how to restore it.
            if rollout.as_ref().is_some_and(|rollout| rollout.archived) {
                return Ok(None);
            }
            return Ok(Some(
                crate::services::account::AccountError::ResumeNoRollout {
                    thread_id: thread_id.to_owned(),
                    owner: resolved.id.clone(),
                    reason: if rollout.is_some() {
                        crate::services::account::error::ResumeNoRolloutReason::SandboxMismatch
                    } else {
                        crate::services::account::error::ResumeNoRolloutReason::RolloutMissing
                    },
                    snippet: classification.snippet.clone(),
                },
            ));
        }
        crate::services::account::failover::Category::ContextWindowExceeded
        | crate::services::account::failover::Category::ServerError
        | crate::services::account::failover::Category::Unclassified => {
            return Err(crate::services::account::retry::codex_unhandled_error(
                ctx,
                &classification,
                exit_code,
            ));
        }
        crate::services::account::failover::Category::AuthFailure => return Ok(None),
    }

    crate::services::account::retry::write_cooldown(
        registry,
        &resolved.id,
        "429",
        &classification.snippet,
        classification.reset_after_seconds,
        classification.reset_source,
    )?;
    let owner = crate::services::account::retry::account_outcome_line(
        ctx,
        registry,
        &resolved.id,
        crate::services::account::error::OutcomeState::RateLimited429,
        format!("429 rate limit: {}", classification.snippet),
    );
    Ok(Some(
        crate::services::account::AccountError::ResumeBlocked {
            thread_id: thread_id.to_owned(),
            owner,
            others: resume_other_lines(ctx, registry, &resolved.id)?,
        },
    ))
}

fn resume_preflight_block(
    ctx: &crate::context::AppContext,
    registry: &crate::services::account::registry::Registry,
    resolved: &crate::services::account::resolver::ResolvedAccount,
) -> Result<Option<crate::services::account::error::AccountOutcomeLine>, crate::error::AppError> {
    let account_root = registry.account_dir(&resolved.id);
    if let Some(cd) = crate::services::account::cooldown::read(&account_root)
        .map_err(crate::services::account::AccountError::from)?
        && crate::services::account::cooldown::is_active(&cd, now_unix())
    {
        return Ok(Some(crate::services::account::retry::account_outcome_line(
            ctx,
            registry,
            &resolved.id,
            crate::services::account::error::OutcomeState::Cooldown,
            format!("cooldown active: {}", cd.reason),
        )));
    }

    let ttl = std::time::Duration::from_secs(ctx.config.account.quota_ttl_secs);
    let Ok(crate::services::account::quota::QuotaResult::Ok(quota)) =
        crate::services::account::quota::get(ctx, &resolved.id, ttl)
    else {
        return Ok(None);
    };
    if let Some(five_hour) = quota
        .five_hour
        .as_ref()
        .filter(|window| window.percent_left <= 0.0)
    {
        return Ok(Some(crate::services::account::retry::account_outcome_line(
            ctx,
            registry,
            &resolved.id,
            crate::services::account::error::OutcomeState::FiveHourExhausted,
            format!(
                "five-hour quota exhausted ({:.1}% left)",
                five_hour.percent_left
            ),
        )));
    }
    if let Some(weekly) = quota
        .weekly
        .as_ref()
        .filter(|window| window.percent_left <= 0.0)
    {
        return Ok(Some(crate::services::account::retry::account_outcome_line(
            ctx,
            registry,
            &resolved.id,
            crate::services::account::error::OutcomeState::WeeklyExhausted,
            format!("weekly quota exhausted ({:.1}% left)", weekly.percent_left),
        )));
    }

    Ok(None)
}

fn resume_other_lines(
    ctx: &crate::context::AppContext,
    registry: &crate::services::account::registry::Registry,
    owner: &crate::services::account::AccountId,
) -> Result<Vec<crate::services::account::error::AccountOutcomeLine>, crate::error::AppError> {
    let mut lines = Vec::new();
    for entry in registry.list()? {
        if &entry.id == owner {
            continue;
        }
        let (state, outcome) =
            crate::services::account::retry::alternate_state(ctx, registry, &entry);
        lines.push(crate::services::account::retry::account_outcome_line(
            ctx, registry, &entry.id, state, outcome,
        ));
    }
    Ok(lines)
}
