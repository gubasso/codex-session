//! Scoring formula is adapted verbatim from caam (Coding Agent Account
//! Manager) ADR D7. Source:
//! `Dicklesworthstone/coding_agent_account_manager` @ `internal/rotation/rotation.go`.

#![allow(clippy::result_large_err)]

use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use super::{
    AccountError, AccountId, cooldown, quota,
    registry::{AccountEntry, Registry},
    token_expiry,
};
use crate::clock::now_unix;

const LONG_IDLE_SECS: u64 = 7 * 24 * 60 * 60;
/// Dominates the reachable score spread so any above-knee account outranks any
/// below-knee account, while below-knee accounts remain selectable.
const BELOW_KNEE_PENALTY: f64 = 1000.0;

pub(crate) fn pick(
    ctx: &crate::context::AppContext,
    exclude: &HashSet<AccountId>,
) -> Result<AccountId, AccountError> {
    let registry = Registry::from_config(&ctx.config);
    let accounts = registry.list()?;
    let lru = registry.current()?;
    let ttl = Duration::from_secs(ctx.config.account.quota_ttl_secs);
    let now = SystemTime::now();

    let mut candidates = Vec::with_capacity(accounts.len());
    for entry in accounts {
        if exclude.contains(&entry.id) {
            tracing::debug!(account = %entry.id, reason = "already-tried");
            continue;
        }
        if let Some(reason) = unusable_reason(ctx, &registry, &entry) {
            tracing::debug!(account = %entry.id, reason);
            continue;
        }

        let plan_bonus = quota::plan_bonus(ctx, &entry.id);
        let quota_state = match quota::get(ctx, &entry.id, ttl) {
            Ok(quota::QuotaResult::Ok(quota)) => QuotaState::Known(quota),
            Ok(quota::QuotaResult::ApiKeyMode) => QuotaState::ApiKeyMode,
            Err(err) => {
                tracing::warn!(
                    op = "quota.fetch",
                    account = %entry.id,
                    outcome = "error",
                    err = %err
                );
                QuotaState::Unknown
            }
        };

        candidates.push(Candidate {
            id: entry.id,
            last_used_at: entry.last_used_at,
            lru: lru.as_ref(),
            quota_state,
            plan_bonus,
        });
    }

    let picked = pick_from_candidates(
        &candidates,
        now,
        ctx.config.account.five_hour_threshold,
        ctx.config.account.weekly_floor,
        ctx.config.account.five_hour_weight,
    )?;

    tracing::info!(
        op = "account.select",
        account = %picked.id,
        total = picked.total
    );
    Ok(picked.id)
}

pub(crate) fn is_usable(
    ctx: &crate::context::AppContext,
    registry: &Registry,
    entry: &AccountEntry,
) -> bool {
    unusable_reason(ctx, registry, entry).is_none()
}

pub(crate) fn unusable_reason(
    ctx: &crate::context::AppContext,
    registry: &Registry,
    entry: &AccountEntry,
) -> Option<String> {
    try_unusable_reason(ctx, registry, entry)
        .unwrap_or_else(|err| Some(format!("account state error: {err}")))
}

fn try_unusable_reason(
    ctx: &crate::context::AppContext,
    registry: &Registry,
    entry: &AccountEntry,
) -> Result<Option<String>, AccountError> {
    if !entry.has_auth {
        return Ok(Some("no auth".to_owned()));
    }
    if let Some(reason) = cooldown_reason(registry, &entry.id)? {
        return Ok(Some(reason));
    }
    if token_expired(ctx, &entry.id) {
        return Ok(Some("token expired".to_owned()));
    }
    Ok(None)
}

fn cooldown_reason(
    registry: &Registry,
    account: &AccountId,
) -> Result<Option<String>, AccountError> {
    let account_root = registry.account_dir(account);
    let Some(cd) = cooldown::read(&account_root)? else {
        return Ok(None);
    };
    if !cooldown::is_active(&cd, now_unix()) {
        return Ok(None);
    }
    Ok(Some(format!(
        "cooldown until {}",
        format_unix_rfc3339(cd.reset_at_unix)
    )))
}

fn format_unix_rfc3339(value: u64) -> String {
    let Ok(timestamp) = i64::try_from(value) else {
        return value.to_string();
    };
    let Ok(datetime) = time::OffsetDateTime::from_unix_timestamp(timestamp) else {
        return value.to_string();
    };
    datetime
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| value.to_string())
}

#[derive(Debug, Clone)]
struct Candidate<'a> {
    id: AccountId,
    last_used_at: Option<SystemTime>,
    lru: Option<&'a AccountId>,
    quota_state: QuotaState,
    plan_bonus: i64,
}

#[derive(Debug, Clone)]
enum QuotaState {
    Known(quota::Quota),
    ApiKeyMode,
    Unknown,
}

#[derive(Debug, Clone)]
struct ScoredCandidate {
    id: AccountId,
    total: f64,
    tie_five_hour: Option<f64>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct ScoreBreakdown {
    pub(crate) base: f64,
    pub(crate) plan_bonus: f64,
    pub(crate) recency: f64,
    pub(crate) recency_label: String,
    pub(crate) avail_score: f64,
    pub(crate) five_hour_pct: Option<f64>,
    pub(crate) weekly_pct: Option<f64>,
    pub(crate) five_hour_weight: f64,
    pub(crate) weekly_pressure: f64,
    pub(crate) fh_pressure: f64,
    pub(crate) pressure_label: String,
    pub(crate) total: f64,
    pub(crate) eligible: bool,
    pub(crate) ineligible_reason: Option<String>,
    pub(crate) tie_five_hour: Option<f64>,
}

fn pick_from_candidates(
    candidates: &[Candidate<'_>],
    now: SystemTime,
    five_hour_threshold: f64,
    weekly_floor: f64,
    five_hour_weight: f64,
) -> Result<ScoredCandidate, AccountError> {
    let mut best: Option<ScoredCandidate> = None;

    for candidate in candidates {
        let scored = score_candidate(
            candidate,
            now,
            five_hour_threshold,
            weekly_floor,
            five_hour_weight,
        );

        let replace =
            best.as_ref()
                .is_none_or(|current| match scored.total.partial_cmp(&current.total) {
                    Some(std::cmp::Ordering::Greater) => true,
                    Some(std::cmp::Ordering::Less) | None => false,
                    Some(std::cmp::Ordering::Equal) => {
                        let scored_tie = scored.tie_five_hour.unwrap_or(f64::NEG_INFINITY);
                        let current_tie = current.tie_five_hour.unwrap_or(f64::NEG_INFINITY);
                        match scored_tie.partial_cmp(&current_tie) {
                            Some(std::cmp::Ordering::Greater) => true,
                            Some(std::cmp::Ordering::Less) | None => false,
                            Some(std::cmp::Ordering::Equal) => {
                                scored.id.as_str() < current.id.as_str()
                            }
                        }
                    }
                });
        if replace {
            best = Some(scored);
        }
    }

    best.map_or_else(
        || {
            tracing::warn!(op = "account.select_no_eligible");
            Err(AccountError::NoEligible { report: Vec::new() })
        },
        Ok,
    )
}

fn score_candidate(
    candidate: &Candidate<'_>,
    now: SystemTime,
    five_hour_threshold: f64,
    weekly_floor: f64,
    five_hour_weight: f64,
) -> ScoredCandidate {
    let params = ScoringParams {
        plan_bonus: candidate.plan_bonus,
        last_used_at: candidate.last_used_at,
        is_lru: candidate.lru == Some(&candidate.id),
        now,
        five_hour_threshold,
        weekly_floor,
        five_hour_weight,
    };
    let breakdown = score_for_display(&candidate.quota_state, &params);

    ScoredCandidate {
        id: candidate.id.clone(),
        total: breakdown.total,
        tie_five_hour: breakdown.tie_five_hour,
    }
}

pub(crate) struct ScoringParams {
    pub(crate) plan_bonus: i64,
    pub(crate) last_used_at: Option<SystemTime>,
    pub(crate) is_lru: bool,
    pub(crate) now: SystemTime,
    pub(crate) five_hour_threshold: f64,
    pub(crate) weekly_floor: f64,
    pub(crate) five_hour_weight: f64,
}

pub(crate) fn score_from_quota_result(
    result: &quota::QuotaResult,
    params: &ScoringParams,
) -> ScoreBreakdown {
    let quota_state = match result {
        quota::QuotaResult::Ok(value) => QuotaState::Known(value.clone()),
        quota::QuotaResult::ApiKeyMode => QuotaState::ApiKeyMode,
    };
    score_for_display(&quota_state, params)
}

fn score_for_display(quota_state: &QuotaState, params: &ScoringParams) -> ScoreBreakdown {
    let base = 100.0;
    #[allow(
        clippy::cast_precision_loss,
        reason = "plan_bonus is a small bounded integer (0, 20, or 30)"
    )]
    let plan_bonus_f = params.plan_bonus as f64;
    let (recency, recency_label) = if params.is_lru {
        (-30.0, "LRU penalty".to_owned())
    } else if params
        .last_used_at
        .and_then(|ts| params.now.duration_since(ts).ok())
        .is_some_and(|duration| duration.as_secs() > LONG_IDLE_SECS)
    {
        (20.0, "long idle bonus".to_owned())
    } else {
        (0.0, "neutral".to_owned())
    };

    let (
        avail_score,
        weekly_pressure,
        fh_pressure,
        five_hour_pct,
        weekly_pct,
        tie_five_hour,
        eligible,
        ineligible_reason,
    ) = match quota_state {
        QuotaState::Known(quota) => {
            let fh = quota.five_hour.as_ref().map(|window| window.percent_left);
            let wk = quota.weekly.as_ref().map(|window| window.percent_left);

            if fh.is_none() && wk.is_none() {
                // No windows reported: treat like Unknown — no availability
                // signal, no gate.
                (0.0, 0.0, 0.0, None, None, None, true, None)
            } else {
                let fht = params.five_hour_threshold;
                let wf = params.weekly_floor;
                // Each *present* window must clear its gate; an absent window
                // imposes no gate (so weekly-only data gates on weekly alone).
                let eligible =
                    fh.is_none_or(|value| value > fht) && wk.is_none_or(|value| value > wf);
                let reason = (!eligible).then(|| {
                    format!("below penalty knee (5h<={fht}% or weekly<={wf}%): deprioritized")
                });
                let avail_score = weighted_avail(fh, wk, params.five_hour_weight) - 50.0;
                let weekly_pressure = if wk.is_some_and(|value| value < 20.0) {
                    -30.0
                } else {
                    0.0
                };
                let fh_pressure = if fh.is_some_and(|value| value < 15.0) {
                    -25.0
                } else {
                    0.0
                };
                (
                    avail_score,
                    weekly_pressure,
                    fh_pressure,
                    fh,
                    wk,
                    // Tie-break on five-hour when present, else fall back to
                    // weekly so weekly-only accounts still order deterministically.
                    fh.or(wk),
                    eligible,
                    reason,
                )
            }
        }
        QuotaState::ApiKeyMode | QuotaState::Unknown => {
            (0.0, 0.0, 0.0, None, None, None, true, None)
        }
    };
    let pressure_label = if weekly_pressure < 0.0 || fh_pressure < 0.0 {
        "penalized"
    } else {
        "none"
    }
    .to_owned();
    let knee_penalty = if eligible { 0.0 } else { -BELOW_KNEE_PENALTY };
    let total =
        base + plan_bonus_f + recency + avail_score + weekly_pressure + fh_pressure + knee_penalty;

    ScoreBreakdown {
        base,
        plan_bonus: plan_bonus_f,
        recency,
        recency_label,
        avail_score,
        five_hour_pct,
        weekly_pct,
        five_hour_weight: params.five_hour_weight,
        weekly_pressure,
        fh_pressure,
        pressure_label,
        total,
        eligible,
        ineligible_reason,
        tie_five_hour,
    }
}

/// Availability signal: the `five_hour_weight`-weighted mean of the present
/// window percentages, renormalized so a single present window carries full
/// weight (matches the two-window formula when both are present).
fn weighted_avail(five_hour: Option<f64>, weekly: Option<f64>, five_hour_weight: f64) -> f64 {
    let weekly_weight = 1.0 - five_hour_weight;
    match (five_hour, weekly) {
        (Some(fh), Some(wk)) => five_hour_weight.mul_add(fh, weekly_weight * wk),
        (Some(fh), None) => fh,
        (None, Some(wk)) => wk,
        (None, None) => 0.0,
    }
}

#[cfg(test)]
fn cooldown_active(registry: &Registry, account: &AccountId) -> Result<bool, AccountError> {
    let account_root = registry.account_dir(account);
    Ok(cooldown::read(&account_root)?
        .is_some_and(|cooldown| cooldown::is_active(&cooldown, now_unix())))
}

fn token_expired(ctx: &crate::context::AppContext, account: &AccountId) -> bool {
    let Ok(auth_path) = quota::resolve_auth_path(ctx, account) else {
        return false;
    };
    let Ok(data) = std::fs::read_to_string(auth_path.as_std_path()) else {
        return false;
    };
    let Ok(auth) = serde_json::from_str::<serde_json::Value>(&data) else {
        return false;
    };
    match token_expiry::token_expiry_from_auth(&auth) {
        token_expiry::TokenExpiry::ExpiresAt(exp) => now_unix() + 60 >= exp,
        _ => false,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::time::Duration;

    use super::{
        Candidate, LONG_IDLE_SECS, QuotaState, ScoringParams, cooldown_active, pick,
        pick_from_candidates, score_from_quota_result, token_expired,
    };

    fn test_ctx() -> (
        tempfile::TempDir,
        crate::context::AppContext,
        crate::services::account::registry::Registry,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let base = camino::Utf8PathBuf::try_from(temp.path().to_path_buf()).unwrap();
        let config = crate::config::Config {
            child: crate::config::ChildConfig { bin: None },
            config_recipe: crate::config::ConfigRecipeConfig {
                active: None,
                default: None,
                config_dir: base.join("config"),
                recipes_dir: base.join("config-recipes"),
                configs_dir: base.join("configs"),
                profiles_dir: base.join("profiles"),
            },
            paths: crate::config::PathsConfig {
                cache_dir: base.join("cache"),
                state_dir: base.join("state"),
                runtime_dir: Some(base.join("runtime")),
            },
            log: crate::config::LogConfig::default(),
            account: crate::config::AccountConfig::default(),
            session: crate::config::SessionConfig::default(),
            sources: crate::config::ConfigSources::default(),
        };
        let ctx = crate::context::AppContext::new(
            Arc::new(config),
            crate::cli::GlobalArgs::default(),
            base.join("home"),
        );
        let registry = crate::services::account::registry::Registry::from_config(&ctx.config);
        (temp, ctx, registry)
    }

    fn known(five_hour: f64, weekly: f64) -> QuotaState {
        QuotaState::Known(crate::services::account::quota::Quota {
            five_hour: Some(crate::services::account::quota::Window {
                percent_left: five_hour,
                reset_at_unix: 0,
            }),
            weekly: Some(crate::services::account::quota::Window {
                percent_left: weekly,
                reset_at_unix: 0,
            }),
        })
    }

    fn weekly_only(weekly: f64) -> QuotaState {
        QuotaState::Known(crate::services::account::quota::Quota {
            five_hour: None,
            weekly: Some(crate::services::account::quota::Window {
                percent_left: weekly,
                reset_at_unix: 0,
            }),
        })
    }

    fn quota_cache(five_hour: f64, weekly: f64) -> String {
        format!(
            r#"{{
    "fetched_at_unix": 4102444800,
    "ttl_secs": 30,
    "body": {{
        "kind": "ok",
        "five_hour": {{ "percent_left": {five_hour}, "reset_at_unix": 0 }},
        "weekly": {{ "percent_left": {weekly}, "reset_at_unix": 0 }}
    }}
}}"#
        )
    }

    fn write_quota_cache(ctx: &crate::context::AppContext, account: &str, body: &str) {
        let cache_dir = ctx.config.paths.state_dir.join("cache").join("quota");
        std::fs::create_dir_all(cache_dir.as_std_path()).unwrap();
        std::fs::write(
            cache_dir.join(format!("{account}.json")).as_std_path(),
            body,
        )
        .unwrap();
    }

    fn candidate<'a>(
        name: &str,
        quota_state: QuotaState,
        last_used_at: Option<std::time::SystemTime>,
        lru: Option<&'a crate::services::account::AccountId>,
        plan_bonus: i64,
    ) -> Candidate<'a> {
        Candidate {
            id: name.parse().unwrap(),
            last_used_at,
            lru,
            quota_state,
            plan_bonus,
        }
    }

    #[test]
    fn highest_score_wins() {
        let now = std::time::SystemTime::now();
        let candidates = vec![
            candidate("low", known(60.0, 60.0), None, None, 0),
            candidate("high", known(90.0, 80.0), None, None, 0),
        ];
        let picked = pick_from_candidates(&candidates, now, 50.0, 10.0, 0.70).unwrap();
        assert_eq!(picked.id.as_str(), "high");
    }

    #[test]
    fn below_knee_is_selectable() {
        let now = std::time::SystemTime::now();
        let candidates = vec![candidate("low", known(49.0, 80.0), None, None, 0)];
        let picked = pick_from_candidates(&candidates, now, 50.0, 10.0, 0.70).unwrap();
        assert_eq!(picked.id.as_str(), "low");
    }

    #[test]
    fn all_below_knee_picks_highest_remaining_quota() {
        let now = std::time::SystemTime::now();
        let candidates = vec![
            candidate("one", known(40.0, 90.0), None, None, 0),
            candidate("two", known(45.0, 90.0), None, None, 0),
        ];
        let picked = pick_from_candidates(&candidates, now, 50.0, 10.0, 0.70).unwrap();
        assert_eq!(picked.id.as_str(), "two");
    }

    #[test]
    fn above_knee_always_beats_below_knee() {
        let now = std::time::SystemTime::now();
        let candidates = vec![
            candidate("below", known(49.0, 99.0), None, None, 30),
            candidate("above", known(51.0, 12.0), None, None, 0),
        ];
        let picked = pick_from_candidates(&candidates, now, 50.0, 10.0, 0.70).unwrap();
        assert_eq!(picked.id.as_str(), "above");
    }

    #[test]
    fn below_knee_ordering_uses_remaining_quota() {
        let now = std::time::SystemTime::now();
        let candidates = vec![
            candidate("low", known(49.0, 40.0), None, None, 0),
            candidate("high", known(49.0, 80.0), None, None, 0),
        ];
        let picked = pick_from_candidates(&candidates, now, 50.0, 10.0, 0.70).unwrap();
        assert_eq!(picked.id.as_str(), "high");
    }

    #[test]
    fn empty_candidate_pool_returns_no_eligible() {
        let now = std::time::SystemTime::now();
        let candidates = Vec::new();
        let err = pick_from_candidates(&candidates, now, 50.0, 10.0, 0.70).unwrap_err();
        assert!(matches!(
            err,
            crate::services::account::AccountError::NoEligible { .. }
        ));
    }

    #[test]
    fn api_key_mode_is_eligible_without_quota_gate() {
        let now = std::time::SystemTime::now();
        let candidates = vec![candidate("api", QuotaState::ApiKeyMode, None, None, 0)];
        let picked = pick_from_candidates(&candidates, now, 50.0, 10.0, 0.70).unwrap();
        assert_eq!(picked.id.as_str(), "api");
    }

    #[test]
    fn lru_penalty_applies() {
        let now = std::time::SystemTime::now();
        let lru: crate::services::account::AccountId = "fav".parse().unwrap();
        let candidates = vec![
            candidate("fav", known(80.0, 80.0), None, Some(&lru), 0),
            candidate("other", known(70.0, 70.0), None, Some(&lru), 0),
        ];
        let picked = pick_from_candidates(&candidates, now, 50.0, 10.0, 0.70).unwrap();
        assert_eq!(picked.id.as_str(), "other");
    }

    #[test]
    fn long_idle_reward_applies() {
        let now = std::time::SystemTime::now();
        let idle = now - Duration::from_secs(LONG_IDLE_SECS + 60);
        let candidates = vec![
            candidate("idle", known(60.0, 60.0), Some(idle), None, 0),
            candidate("fresh", known(70.0, 70.0), None, None, 0),
        ];
        let picked = pick_from_candidates(&candidates, now, 50.0, 10.0, 0.70).unwrap();
        assert_eq!(picked.id.as_str(), "idle");
    }

    #[test]
    fn quota_error_like_unknown_keeps_account_eligible() {
        let now = std::time::SystemTime::now();
        let candidates = vec![candidate("unknown", QuotaState::Unknown, None, None, 0)];
        let picked = pick_from_candidates(&candidates, now, 50.0, 10.0, 0.70).unwrap();
        assert_eq!(picked.id.as_str(), "unknown");
    }

    #[test]
    fn pick_excludes_already_tried_and_does_not_set_current() {
        let (_temp, ctx, registry) = test_ctx();
        let high: crate::services::account::AccountId = "high".parse().unwrap();
        let low: crate::services::account::AccountId = "low".parse().unwrap();
        registry.add(&high).unwrap();
        registry.add(&low).unwrap();
        std::fs::write(
            registry.group_auth_seed_path(&high).as_std_path(),
            r#"{"api_key":"sk-test"}"#,
        )
        .unwrap();
        std::fs::write(
            registry.group_auth_seed_path(&low).as_std_path(),
            r#"{"api_key":"sk-test"}"#,
        )
        .unwrap();
        write_quota_cache(&ctx, "high", &quota_cache(95.0, 95.0));
        write_quota_cache(&ctx, "low", &quota_cache(70.0, 70.0));

        let mut exclude = HashSet::new();
        exclude.insert(high);
        let picked = pick(&ctx, &exclude).unwrap();

        assert_eq!(picked.as_str(), "low");
        assert!(registry.current().unwrap().is_none());
    }

    #[test]
    fn weighted_scoring_prefers_higher_five_hour_quota() {
        let now = std::time::SystemTime::now();
        let candidates = vec![
            candidate("a", known(45.0, 95.0), None, None, 0),
            candidate("b", known(75.0, 65.0), None, None, 0),
        ];
        let picked = pick_from_candidates(&candidates, now, 0.0, 0.0, 0.70).unwrap();
        assert_eq!(picked.id.as_str(), "b");
    }

    #[test]
    fn weekly_only_ranks_by_weekly_quota() {
        let now = std::time::SystemTime::now();
        let candidates = vec![
            candidate("low", weekly_only(40.0), None, None, 0),
            candidate("high", weekly_only(80.0), None, None, 0),
        ];
        let picked = pick_from_candidates(&candidates, now, 50.0, 10.0, 0.70).unwrap();
        assert_eq!(picked.id.as_str(), "high");
    }

    #[test]
    fn weekly_only_gates_on_weekly_floor_alone() {
        let now = std::time::SystemTime::now();
        // Weekly below the floor is deprioritized; the absent five-hour window
        // imposes no gate of its own.
        let score = score_from_quota_result(
            &crate::services::account::quota::QuotaResult::Ok(
                crate::services::account::quota::Quota {
                    five_hour: None,
                    weekly: Some(crate::services::account::quota::Window {
                        percent_left: 5.0,
                        reset_at_unix: 0,
                    }),
                },
            ),
            &ScoringParams {
                plan_bonus: 0,
                last_used_at: None,
                is_lru: false,
                now,
                five_hour_threshold: 50.0,
                weekly_floor: 10.0,
                five_hour_weight: 0.70,
            },
        );
        assert!(!score.eligible);
        assert_eq!(score.five_hour_pct, None);
        assert_eq!(score.weekly_pct, Some(5.0));
    }

    #[test]
    fn weekly_only_avail_uses_weekly_at_full_weight() {
        let now = std::time::SystemTime::now();
        let score = score_from_quota_result(
            &crate::services::account::quota::QuotaResult::Ok(
                crate::services::account::quota::Quota {
                    five_hour: None,
                    weekly: Some(crate::services::account::quota::Window {
                        percent_left: 90.0,
                        reset_at_unix: 0,
                    }),
                },
            ),
            &ScoringParams {
                plan_bonus: 0,
                last_used_at: None,
                is_lru: false,
                now,
                five_hour_threshold: 50.0,
                weekly_floor: 10.0,
                five_hour_weight: 0.70,
            },
        );
        assert!(score.eligible);
        // avail_score == weekly% - 50 (full weight on the lone window).
        assert!((score.avail_score - 40.0).abs() < f64::EPSILON);
        assert_eq!(score.tie_five_hour, Some(90.0));
    }

    #[test]
    fn score_from_quota_result_returns_breakdown() {
        let result = crate::services::account::quota::QuotaResult::Ok(
            crate::services::account::quota::Quota {
                five_hour: Some(crate::services::account::quota::Window {
                    percent_left: 80.0,
                    reset_at_unix: 0,
                }),
                weekly: Some(crate::services::account::quota::Window {
                    percent_left: 60.0,
                    reset_at_unix: 0,
                }),
            },
        );
        let now = std::time::SystemTime::now();
        let score = score_from_quota_result(
            &result,
            &ScoringParams {
                plan_bonus: 20,
                last_used_at: None,
                is_lru: false,
                now,
                five_hour_threshold: 50.0,
                weekly_floor: 10.0,
                five_hour_weight: 0.70,
            },
        );
        assert!(score.eligible);
        assert!(score.total > 100.0);
        assert_eq!(score.five_hour_pct, Some(80.0));
    }

    #[test]
    fn below_knee_breakdown_is_deprioritized_not_blocked() {
        let result = crate::services::account::quota::QuotaResult::Ok(
            crate::services::account::quota::Quota {
                five_hour: Some(crate::services::account::quota::Window {
                    percent_left: 49.0,
                    reset_at_unix: 0,
                }),
                weekly: Some(crate::services::account::quota::Window {
                    percent_left: 80.0,
                    reset_at_unix: 0,
                }),
            },
        );
        let now = std::time::SystemTime::now();
        let score = score_from_quota_result(
            &result,
            &ScoringParams {
                plan_bonus: 0,
                last_used_at: None,
                is_lru: false,
                now,
                five_hour_threshold: 50.0,
                weekly_floor: 10.0,
                five_hour_weight: 0.70,
            },
        );
        assert!(!score.eligible);
        assert!(score.total < -800.0);
        assert!(
            score
                .ineligible_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("deprioritized"))
        );
    }

    #[test]
    fn five_hour_pressure_penalty_below_15_percent() {
        let now = std::time::SystemTime::now();
        let candidates = vec![
            candidate("low5h", known(14.0, 80.0), None, None, 0),
            candidate("ok5h", known(55.0, 55.0), None, None, 0),
        ];
        let picked = pick_from_candidates(&candidates, now, 0.0, 0.0, 0.70).unwrap();
        assert_eq!(picked.id.as_str(), "ok5h");
    }

    #[test]
    fn cooldown_file_disqualifies_account() {
        let (_temp, _ctx, registry) = test_ctx();
        let id: crate::services::account::AccountId = "cool".parse().unwrap();
        registry.add(&id).unwrap();
        let account_root = registry.account_dir(&id);
        std::fs::create_dir_all(account_root.as_std_path()).unwrap();
        crate::services::account::cooldown::write(
            &account_root,
            &crate::services::account::cooldown::Cooldown {
                reset_at_unix: 4_102_444_800,
                reason: "429 detected".to_owned(),
                last_429_at_unix: 4_102_444_500,
                snippet_truncated: "HTTP 429 Too Many Requests".to_owned(),
                reset_source: None,
            },
        )
        .unwrap();

        assert!(cooldown_active(&registry, &id).unwrap());
    }

    #[test]
    fn token_expired_true_when_near_or_past_expiry() {
        let (_temp, ctx, registry) = test_ctx();
        let id: crate::services::account::AccountId = "expired".parse().unwrap();
        registry.add(&id).unwrap();
        let auth_path = registry.group_auth_seed_path(&id);
        std::fs::write(
            auth_path,
            r#"{"tokens":{"access_token":"eyJhbGciOiJub25lIn0.eyJleHAiOjE3MDAwMDAwMDB9."}}"#,
        )
        .unwrap();

        assert!(token_expired(&ctx, &id));
    }

    #[test]
    fn token_expired_false_when_valid() {
        let (_temp, ctx, registry) = test_ctx();
        let id: crate::services::account::AccountId = "valid".parse().unwrap();
        registry.add(&id).unwrap();
        let auth_path = registry.group_auth_seed_path(&id);
        std::fs::write(
            auth_path,
            r#"{"tokens":{"access_token":"eyJhbGciOiJub25lIn0.eyJleHAiOjQxMDI0NDQ4MDB9."}}"#,
        )
        .unwrap();

        assert!(!token_expired(&ctx, &id));
    }

    #[test]
    fn token_expired_false_when_missing_token() {
        let (_temp, ctx, registry) = test_ctx();
        let id: crate::services::account::AccountId = "missing".parse().unwrap();
        registry.add(&id).unwrap();
        let auth_path = registry.group_auth_seed_path(&id);
        std::fs::write(auth_path, r#"{"tokens":{}}"#).unwrap();

        assert!(!token_expired(&ctx, &id));
    }

    #[test]
    fn token_expired_false_when_malformed_jwt() {
        let (_temp, ctx, registry) = test_ctx();
        let id: crate::services::account::AccountId = "badjwt".parse().unwrap();
        registry.add(&id).unwrap();
        let auth_path = registry.group_auth_seed_path(&id);
        std::fs::write(auth_path, r#"{"tokens":{"access_token":"bad"}}"#).unwrap();

        assert!(!token_expired(&ctx, &id));
    }

    #[test]
    fn token_expired_false_for_api_key_mode() {
        let (_temp, ctx, registry) = test_ctx();
        let id: crate::services::account::AccountId = "apikey".parse().unwrap();
        registry.add(&id).unwrap();
        let auth_path = registry.group_auth_seed_path(&id);
        std::fs::write(auth_path, r#"{"api_key":"sk-test"}"#).unwrap();

        assert!(!token_expired(&ctx, &id));
    }

    #[test]
    fn token_expired_false_when_auth_missing() {
        let (_temp, ctx, registry) = test_ctx();
        let id: crate::services::account::AccountId = "missingfile".parse().unwrap();
        registry.add(&id).unwrap();

        assert!(!token_expired(&ctx, &id));
    }
}
