//! Crate-level error type and exit-code mapping.
//!
//! What this is: the wrapper's top-level typed error enum plus stderr/log
//! rendering and process-exit mapping.
//! What this is not: command dispatch or config loading.

#![allow(clippy::must_use_candidate)]

use std::borrow::Cow;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Application-wide error type.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AppError {
    /// Usage or clap parsing failure.
    #[error(transparent)]
    Usage(#[from] clap::Error),

    /// Configuration loading failure.
    #[error(transparent)]
    Config(#[from] crate::config::ConfigError),

    /// Missing `codex` on `PATH` or via override.
    #[error("failed to resolve wrapped codex binary")]
    ChildNotFound {
        /// Attempted path or program name.
        tried: PathBuf,
        /// PATH value consulted for lookup.
        path_searched: Option<OsString>,
    },

    /// The resolved child path is not executable.
    #[error("wrapped codex binary is not executable")]
    ChildNotExecutable {
        /// Non-executable child path.
        path: PathBuf,
    },

    /// The resolved child is older than the codex config contract this wrapper emits.
    #[error(
        "codex CLI version {found} is too old; codex-session requires >= {required}. \
        See docs/upstream-codex.md §F6c."
    )]
    ChildVersionTooOld {
        /// Parsed child version.
        found: String,
        /// Required codex version floor.
        required: &'static str,
    },

    /// The child version output was not parseable.
    #[allow(dead_code)]
    #[error("codex CLI version output not parseable: {raw}. See docs/upstream-codex.md §F6c.")]
    ChildVersionUnparseable {
        /// Raw version probe output.
        raw: String,
    },

    /// Exec failure after the child binary was resolved.
    #[error("exec failed: {0}")]
    ChildExec(#[source] std::io::Error),

    /// Child exited with a non-zero status.
    #[allow(dead_code)]
    #[error("child exited with status {0}")]
    ChildExitNonZero(i32),

    /// Child was terminated by a signal.
    #[error("child terminated by signal")]
    ChildSignaled(std::process::ExitStatus),

    /// Resolved child path equals the wrapper binary itself.
    #[error("child binary resolves to the wrapper itself")]
    ChildRecursion {
        /// Offending path that resolved to the wrapper.
        path: camino::Utf8PathBuf,
    },

    /// Auth-bridging validation or lock failure.
    #[error(transparent)]
    Auth(crate::services::auth::AuthError),

    /// Account registry / resolver failure.
    #[error(transparent)]
    Account(crate::services::account::AccountError),

    /// Unexpected I/O failure.
    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    /// Opaque application-edge failure.
    #[error(transparent)]
    Other(#[from] anyhow::Error),

    /// codex returned a structured error the wrapper does not yet model.
    #[error("codex returned an unhandled error")]
    CodexUnhandled {
        class: &'static str,
        snippet: String,
        log_glob: String,
        exit_code: u8,
    },
}

impl From<crate::adapters::spawner::SpawnerError> for AppError {
    fn from(err: crate::adapters::spawner::SpawnerError) -> Self {
        use crate::adapters::spawner::SpawnerError as E;

        match err {
            E::NotFound {
                tried,
                path_searched,
            } => Self::ChildNotFound {
                tried: tried.into_std_path_buf(),
                path_searched,
            },
            E::NotExecutable { path } => Self::ChildNotExecutable {
                path: path.into_std_path_buf(),
            },
            E::Exec(io) => Self::ChildExec(io),
            E::Recursion { path } => Self::ChildRecursion { path },
            E::NonUtf8Path(err) => Self::Other(anyhow::Error::new(err)),
        }
    }
}

impl From<crate::services::auth::AuthError> for AppError {
    fn from(err: crate::services::auth::AuthError) -> Self {
        Self::Auth(err)
    }
}

impl From<crate::services::account::AccountError> for AppError {
    fn from(err: crate::services::account::AccountError) -> Self {
        Self::Account(err)
    }
}

impl AppError {
    /// Return the stable machine-readable error kind.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Usage(_) => "usage",
            Self::Config(err) => err.kind(),
            Self::ChildNotFound { .. } => "child-not-found",
            Self::ChildNotExecutable { .. } => "child-not-executable",
            Self::ChildVersionTooOld { .. } => "child_version_too_old",
            Self::ChildVersionUnparseable { .. } => "child_version_unparseable",
            Self::ChildExec(_) => "child-exec",
            Self::ChildExitNonZero(_) => "child-exit-nonzero",
            Self::ChildSignaled(_) => "child-signaled",
            Self::ChildRecursion { .. } => "child-recursion",
            Self::Auth(err) => err.kind(),
            Self::Account(err) => err.kind(),
            Self::CodexUnhandled { .. } => "codex-unhandled",
            Self::Io(err) if err.kind() == std::io::ErrorKind::NotFound => "io-not-found",
            Self::Io(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                "io-permission-denied"
            }
            Self::Io(_) => "io-other",
            Self::Other(_) => "internal",
        }
    }

    /// Convert the application error into a process exit code.
    pub(crate) fn exit_code(&self) -> u8 {
        match self {
            Self::Usage(err) => clap_exit_code(err),
            Self::Config(_)
            | Self::ChildVersionTooOld { .. }
            | Self::ChildVersionUnparseable { .. } => 78,
            Self::ChildNotFound { .. } => 127,
            Self::ChildNotExecutable { .. } => 126,
            Self::ChildExitNonZero(code) => u8::try_from(*code).unwrap_or(u8::MAX),
            Self::ChildSignaled(status) => status
                .signal()
                .and_then(|signal| u8::try_from(128 + signal).ok())
                .unwrap_or(70),
            Self::CodexUnhandled { exit_code, .. } => *exit_code,
            Self::Account(err) => match err {
                crate::services::account::AccountError::InvalidName { .. }
                | crate::services::account::AccountError::NonInteractive { .. }
                | crate::services::account::AccountError::NoAccounts
                | crate::services::account::AccountError::NoneSelected => 64,
                crate::services::account::AccountError::NotFound { .. }
                | crate::services::account::AccountError::AlreadyExists { .. }
                | crate::services::account::AccountError::PingProfileMissing { .. } => 78,
                crate::services::account::AccountError::NoEligible { .. }
                | crate::services::account::AccountError::AutoExhausted { .. }
                | crate::services::account::AccountError::ResumeBlocked { .. }
                | crate::services::account::AccountError::ResumeOwnerMissing { .. }
                | crate::services::account::AccountError::ConversationAmbiguous { .. }
                | crate::services::account::AccountError::ConversationOwnersDiffer { .. }
                | crate::services::account::AccountError::ResumeIndexEmpty { .. }
                | crate::services::account::AccountError::ResumeNoRollout { .. }
                | crate::services::account::AccountError::LoginFailed { .. }
                | crate::services::account::AccountError::AuthMissing { .. } => 75,
                crate::services::account::AccountError::QuotaFetch { .. } => 69,
                crate::services::account::AccountError::QuotaParse { .. } => 65,
                crate::services::account::AccountError::NativeAuthMissing => 66,
                crate::services::account::AccountError::RegistryIo { .. }
                | crate::services::account::AccountError::Cooldown { .. } => 74,
            },
            Self::ChildRecursion { .. } | Self::Other(_) => 70,
            Self::Auth(_) => 75,
            Self::Io(err) if err.kind() == std::io::ErrorKind::NotFound => 66,
            Self::Io(err) if err.kind() == std::io::ErrorKind::PermissionDenied => 77,
            Self::ChildExec(_) | Self::Io(_) => 74,
        }
    }
}

/// Render an application error to a user-facing writer.
pub(crate) fn render(mut out: impl std::io::Write, err: &AppError) -> std::io::Result<()> {
    if let AppError::Usage(clap_err) = err {
        let rendered = clap_err.render().ansi().to_string();
        return out.write_all(rendered.as_bytes());
    }

    let use_color = crate::ui::color::stderr_color();
    let detail = detail(err);
    writeln!(
        out,
        "{} {}",
        style_label("codex-session:", crate::ui::BOLD_RED, use_color),
        detail.what
    )?;
    if let Some(where_line) = format_where_line(err) {
        writeln!(
            out,
            "  {} {where_line}",
            style_label("where:", crate::ui::BOLD, use_color)
        )?;
    }
    writeln!(
        out,
        "  {} {}",
        style_label("why:  ", crate::ui::BOLD, use_color),
        detail.why_line
    )?;
    if let Some(hint) = error_hint(err) {
        writeln!(
            out,
            "  {} {hint}",
            style_label("hint: ", crate::ui::BOLD_CYAN, use_color)
        )?;
    }

    let mut prev = detail.why_line.clone();
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        let msg = cause.to_string();
        if msg != prev {
            writeln!(
                out,
                "  {} {msg}",
                style_label("caused by:", crate::ui::BOLD, use_color)
            )?;
            prev = msg;
        }
        source = cause.source();
    }

    Ok(())
}

/// Render an application error to stderr.
pub(crate) fn render_error(err: &AppError) -> std::io::Result<()> {
    let mut stderr = std::io::stderr().lock();
    render(&mut stderr, err)
}

/// Emit the structured log record for an application error.
pub(crate) fn log_error(err: &AppError) {
    let path = error_path(err);
    let line = error_line(err);
    let hint = error_hint(err);
    let hint_ref = hint.as_ref().map(std::convert::AsRef::as_ref);
    let outcome_lines = account_error_outcome_lines(err);
    // For ResumeBlocked the thread is account-bound: only the OWNER's reset
    // governs when the resume can continue. Folding free alternates into the
    // top-level `earliest_available_at_unix` would make the machine log claim
    // the thread is retryable now when the owner is still blocked. The
    // per-account records below still carry every account's own time.
    let earliest_available_at_unix =
        if let AppError::Account(crate::services::account::AccountError::ResumeBlocked {
            owner,
            ..
        }) = err
        {
            owner.available_at_unix
        } else {
            earliest_available(outcome_lines.iter().copied())
        };
    tracing::error!(
        op = "command.error",
        status = "error",
        err.kind = err.kind(),
        err.msg = %err,
        err.path = path.as_deref(),
        err.line = line,
        err.hint = hint_ref,
        earliest_available_at_unix,
    );
    for line in outcome_lines {
        tracing::error!(
            op = "command.error.account_outcome",
            account = %line.id,
            state = line.state.as_str(),
            outcome = %line.outcome,
            five_hour_left = line.five_hour_left,
            weekly_left = line.weekly_left,
            available_at_unix = line.available_at_unix,
        );
    }
}

/// Log, render, and map an application error into an exit code.
pub(crate) fn print_and_exit(err: &AppError, global: &crate::cli::GlobalArgs) -> ExitCode {
    log_error(err);
    if !global.silent {
        if let AppError::Usage(clap_err) = err {
            let _ = clap_err.print();
        } else {
            let _ = render_error(err);
        }
    }

    ExitCode::from(err.exit_code())
}

struct ErrorDetail {
    what: String,
    why_line: String,
}

fn detail(err: &AppError) -> ErrorDetail {
    match err {
        AppError::Usage(clap_err) => ErrorDetail {
            what: "invalid command usage".to_owned(),
            why_line: clap_err.to_string(),
        },
        AppError::Config(config_err) => config_error_detail(config_err),
        AppError::ChildNotFound {
            tried,
            path_searched,
        } => ErrorDetail {
            what: "failed to resolve wrapped codex binary".to_owned(),
            why_line: path_searched.as_ref().map_or_else(
                || format!("could not find `{}`", tried.display()),
                |path| {
                    format!(
                        "could not find `{}` on PATH={}",
                        tried.display(),
                        Path::new(path).display()
                    )
                },
            ),
        },
        AppError::ChildNotExecutable { path } => ErrorDetail {
            what: "failed to execute wrapped codex binary".to_owned(),
            why_line: format!("`{}` exists but is not executable", path.display()),
        },
        AppError::ChildVersionTooOld { found, required } => ErrorDetail {
            what: "wrapped codex binary is too old".to_owned(),
            why_line: format!("found codex {found}; codex-session requires >= {required}"),
        },
        AppError::ChildVersionUnparseable { raw } => ErrorDetail {
            what: "wrapped codex version could not be parsed".to_owned(),
            why_line: format!("raw `codex --version` output: {raw}"),
        },
        AppError::ChildExec(source) => ErrorDetail {
            what: "failed to hand control to the wrapped codex process".to_owned(),
            why_line: source.to_string(),
        },
        AppError::ChildExitNonZero(code) => ErrorDetail {
            what: "wrapped codex exited with a non-zero status".to_owned(),
            why_line: format!("child exited with status {code}"),
        },
        AppError::ChildSignaled(status) => ErrorDetail {
            what: "wrapped codex terminated due to a signal".to_owned(),
            why_line: status.signal().map_or_else(
                || "signal number unavailable".to_owned(),
                |signal| format!("child terminated by signal {signal}"),
            ),
        },
        AppError::ChildRecursion { .. } => ErrorDetail {
            what: "child binary resolves to the wrapper itself".to_owned(),
            why_line: "the resolved child path is the wrapper binary; this would loop forever"
                .to_owned(),
        },
        AppError::Auth(auth_err) => auth_error_detail(auth_err),
        AppError::Account(account_err) => account_error_detail(account_err),
        AppError::CodexUnhandled { class, snippet, .. } => ErrorDetail {
            what: "codex returned an unhandled error".to_owned(),
            why_line: format!("{class}: {}", first_line(snippet)),
        },
        AppError::Io(source) => ErrorDetail {
            what: "unexpected I/O failure".to_owned(),
            why_line: source.to_string(),
        },
        AppError::Other(source) => ErrorDetail {
            what: "internal wrapper failure".to_owned(),
            why_line: source.to_string(),
        },
    }
}

#[allow(clippy::too_many_lines)] // One arm for each error.
fn config_error_detail(err: &crate::config::ConfigError) -> ErrorDetail {
    use crate::config::ConfigError;

    match err {
        ConfigError::NoXdg => ErrorDetail {
            what: "config: missing XDG directories".to_owned(),
            why_line: "could not resolve HOME/XDG base directories".to_owned(),
        },
        ConfigError::NoHomeDir => ErrorDetail {
            what: "config: home directory could not be resolved".to_owned(),
            why_line: "BaseDirs::new() returned None or the home path was not UTF-8".to_owned(),
        },
        ConfigError::CurrentDir(source) => ErrorDetail {
            what: "config: failed to read current working directory".to_owned(),
            why_line: source.to_string(),
        },
        ConfigError::Parse { source, .. } => ErrorDetail {
            what: "config: parse error".to_owned(),
            why_line: source.to_string(),
        },
        ConfigError::UnknownKey { key, .. } => ErrorDetail {
            what: format!("config: unknown key `{key}`"),
            why_line: format!("`{key}` is not a recognized configuration key"),
        },
        ConfigError::ExplicitConfigMissing(_) => ErrorDetail {
            what: "config: explicit config file does not exist".to_owned(),
            why_line: "the file referenced by --config or CODEX_SESSION_CONFIG was not found"
                .to_owned(),
        },
        ConfigError::InvalidRetentionDays { .. } => ErrorDetail {
            what: "config: invalid value of `retention_days` in [session]".to_owned(),
            why_line: format!(
                "`retention_days` must be a whole number from 1 to {}",
                std::num::NonZeroU32::MAX
            ),
        },
        ConfigError::MisplacedRetentionDays { .. } => ErrorDetail {
            what: "config: `retention_days` is not a key of [account]".to_owned(),
            why_line: "the key belongs in [session] of the user file, or of the file that \
                replaces it with --config"
                .to_owned(),
        },
        ConfigError::ProjectRetentionDays { .. } => ErrorDetail {
            what: "config: a project file cannot set `retention_days`".to_owned(),
            why_line: "the key applies to the conversations of every account, so only the user \
                sets it"
                .to_owned(),
        },
        ConfigError::Unreadable { source, .. } => ErrorDetail {
            what: "config: cannot read the configuration file".to_owned(),
            why_line: source.to_string(),
        },
        ConfigError::NonUtf8Path(source) => ErrorDetail {
            what: "config: non-utf8 path".to_owned(),
            why_line: source.to_string(),
        },
        ConfigError::Io(source) => ErrorDetail {
            what: "config: io error".to_owned(),
            why_line: source.to_string(),
        },
        ConfigError::EnvParse {
            key,
            value,
            expected,
        } => ErrorDetail {
            what: format!("config: invalid environment override {key}={value}"),
            why_line: format!("expected {expected}"),
        },
        ConfigError::ConfigRecipeNotFound { name, .. } => ErrorDetail {
            what: format!("config: config-recipe `{name}` not found"),
            why_line: "the requested config-recipe manifest does not exist".to_owned(),
        },
        ConfigError::ManifestParse { .. } => ErrorDetail {
            what: "config: config-recipe manifest parse error".to_owned(),
            why_line: "the YAML manifest could not be parsed".to_owned(),
        },
        ConfigError::ManifestSchema { reason, .. } => ErrorDetail {
            what: "config: invalid config-recipe manifest".to_owned(),
            why_line: reason.clone(),
        },
        ConfigError::LayerNotFound { name, .. } => ErrorDetail {
            what: format!("config: config layer `{name}` not found"),
            why_line: "the config-recipe references a missing config layer".to_owned(),
        },
        ConfigError::ProfileFileNotFound { name, .. } => ErrorDetail {
            what: format!("config: profile file `{name}.config.toml` not found"),
            why_line: "the config-recipe's `profile-files:` list references a missing profile file"
                .to_owned(),
        },
        ConfigError::InvalidProfileFileName { name, .. } => ErrorDetail {
            what: format!("config: profile file `{name}.config.toml` has an invalid name"),
            why_line: "file stems under `profiles/` must match `[a-z0-9._-]+`; \
                rename the file or remove it before composing the recipe"
                .to_owned(),
        },
        ConfigError::LayerParse { .. } => ErrorDetail {
            what: "config: config layer parse error".to_owned(),
            why_line: "the TOML config layer could not be parsed".to_owned(),
        },
        ConfigError::MergeFailed { reason } => ErrorDetail {
            what: "config: config-recipe composition failed".to_owned(),
            why_line: reason.clone(),
        },
        ConfigError::LegacyProfileSyntax { location, reason } => ErrorDetail {
            what: format!("config: legacy profile syntax in {location}"),
            why_line: reason.clone(),
        },
        ConfigError::SessionDirUnresolvable { reason, .. } => ErrorDetail {
            what: "config: secure session directory could not be resolved".to_owned(),
            why_line: reason.clone(),
        },
        ConfigError::EnvKeyInvalid { key, reason } => ErrorDetail {
            what: format!("config: invalid config-recipe env key `{key}`"),
            why_line: reason.clone(),
        },
    }
}

fn auth_error_detail(err: &crate::services::auth::AuthError) -> ErrorDetail {
    use crate::services::auth::AuthError;

    match err {
        AuthError::Io { source, .. } => ErrorDetail {
            what: "auth: io error bridging auth.json".to_owned(),
            why_line: source.to_string(),
        },
        AuthError::SymlinkRefused { .. } => ErrorDetail {
            what: "auth: refused symlinked auth.json".to_owned(),
            why_line: "the file is a symbolic link; refusing to follow".to_owned(),
        },
        AuthError::HardlinkRefused { .. } => ErrorDetail {
            what: "auth: refused hardlinked auth.json".to_owned(),
            why_line: "the file has more than one hard link; refusing to use".to_owned(),
        },
        AuthError::BadOwnership { .. } => ErrorDetail {
            what: "auth: bad ownership or permissions on auth.json".to_owned(),
            why_line: "the file must be owned by you and mode 0600".to_owned(),
        },
    }
}

#[allow(clippy::too_many_lines)]
fn account_error_detail(err: &crate::services::account::AccountError) -> ErrorDetail {
    use crate::services::account::AccountError;

    match err {
        AccountError::InvalidName { value, reason } => ErrorDetail {
            what: format!("account: invalid account name `{value}`"),
            why_line: reason.clone(),
        },
        AccountError::NotFound { name, .. } => ErrorDetail {
            what: format!("account: `{name}` not found"),
            why_line: "the named account is not registered".to_owned(),
        },
        AccountError::AlreadyExists { name, .. } => ErrorDetail {
            what: format!("account: `{name}` already exists"),
            why_line: "the named account is already registered".to_owned(),
        },
        AccountError::RegistryIo { source, .. } => ErrorDetail {
            what: "account: registry io error".to_owned(),
            why_line: source.to_string(),
        },
        AccountError::NoEligible { report } => no_eligible_detail(report),
        AccountError::QuotaFetch { detail } => ErrorDetail {
            what: "account: quota fetch failed".to_owned(),
            why_line: detail.clone(),
        },
        AccountError::QuotaParse { detail } => ErrorDetail {
            what: "account: quota parse failed".to_owned(),
            why_line: detail.clone(),
        },
        AccountError::NonInteractive { action } => ErrorDetail {
            what: "account: interactive terminal required".to_owned(),
            why_line: action.clone(),
        },
        AccountError::LoginFailed { detail } => ErrorDetail {
            what: "account: authentication failed".to_owned(),
            why_line: detail.clone(),
        },
        AccountError::NativeAuthMissing => ErrorDetail {
            what: "account: no native auth.json found".to_owned(),
            why_line: "~/.codex/auth.json does not exist; run `codex login` first".to_owned(),
        },
        AccountError::AutoExhausted { report } => auto_exhausted_detail(report),
        AccountError::ResumeBlocked {
            thread_id,
            owner,
            others,
        } => resume_blocked_detail(thread_id, owner, others),
        AccountError::ResumeOwnerMissing {
            conversation,
            gone,
            recent,
        } => resume_owner_missing_detail(conversation, *gone, recent),
        AccountError::ConversationAmbiguous { name, matches } => {
            let mut why_line = "each of these conversations has the name:".to_owned();
            append_conversation_block(&mut why_line, matches);
            ErrorDetail {
                what: format!("account: conversation name `{name}` is ambiguous"),
                why_line,
            }
        }
        AccountError::ConversationOwnersDiffer { matches } => {
            let mut why_line = "one command runs in one account and one group:".to_owned();
            append_conversation_block(&mut why_line, matches);
            ErrorDetail {
                what: "account: the conversations have different owners".to_owned(),
                why_line,
            }
        }
        AccountError::ResumeIndexEmpty { scope } => ErrorDetail {
            what: "account: no recorded threads to resume".to_owned(),
            why_line: match scope {
                crate::services::account::error::ResumeIndexScope::CurrentGroup => {
                    "the thread index has no entries for the current group".to_owned()
                }
                crate::services::account::error::ResumeIndexScope::AllGroups => {
                    "the thread index has no entries in any group".to_owned()
                }
            },
        },
        AccountError::ResumeNoRollout {
            thread_id,
            owner,
            reason,
            snippet,
        } => ErrorDetail {
            what: format!("account: resume failed for thread {thread_id}"),
            why_line: match reason {
                crate::services::account::error::ResumeNoRolloutReason::SandboxMismatch => {
                    format!(
                        "owner '{owner}' still has the rollout locally (sandbox mismatch): {}",
                        first_line(snippet)
                    )
                }
                crate::services::account::error::ResumeNoRolloutReason::RolloutMissing => {
                    format!(
                        "owner '{owner}' no longer has the rollout (absent or deleted): {}",
                        first_line(snippet)
                    )
                }
            },
        },
        AccountError::AuthMissing { name } => ErrorDetail {
            what: format!("account: '{name}' has no valid authentication"),
            why_line: format!("run `codex-session account refresh {name}` to re-authenticate"),
        },
        AccountError::NoAccounts => ErrorDetail {
            what: "account: no accounts registered".to_owned(),
            why_line: "run `codex-session account add <name>` to create your first account"
                .to_owned(),
        },
        AccountError::NoneSelected => ErrorDetail {
            what: "account: no account selected".to_owned(),
            why_line: "pass `--account <name>` to pin one, or run `codex-session login`".to_owned(),
        },
        AccountError::PingProfileMissing { detail } => ErrorDetail {
            what: "account: the `ping` profile file is missing from your active \
                codex-session config-recipe."
                .to_owned(),
            why_line: detail.clone(),
        },
        AccountError::Cooldown(err) => ErrorDetail {
            what: "account: cooldown state failed".to_owned(),
            why_line: err.to_string(),
        },
    }
}

fn no_eligible_detail(
    report: &[crate::services::account::error::AccountOutcomeLine],
) -> ErrorDetail {
    let mut why_line = if report.is_empty() {
        "all accounts were filtered out".to_owned()
    } else {
        "no usable account is available".to_owned()
    };
    append_account_outcome_block(&mut why_line, report);
    ErrorDetail {
        what: "account: no eligible account".to_owned(),
        why_line,
    }
}

fn auto_exhausted_detail(
    report: &[crate::services::account::error::AccountOutcomeLine],
) -> ErrorDetail {
    let mut why_line = "no account could complete the request".to_owned();
    append_account_outcome_block(&mut why_line, report);
    ErrorDetail {
        what: "account: auto-selection exhausted".to_owned(),
        why_line,
    }
}

fn resume_blocked_detail(
    thread_id: &str,
    owner: &crate::services::account::error::AccountOutcomeLine,
    others: &[crate::services::account::error::AccountOutcomeLine],
) -> ErrorDetail {
    let mut why_line = format!(
        "thread `{thread_id}` belongs to account `{}`; that account cannot continue now",
        owner.id
    );
    append_account_outcome_block(&mut why_line, std::slice::from_ref(owner));
    if !others.is_empty() {
        why_line.push_str("\n  other accounts cannot continue this thread:");
        append_account_outcome_block(&mut why_line, others);
    }
    ErrorDetail {
        what: "account: resume blocked".to_owned(),
        why_line,
    }
}

fn resume_owner_missing_detail(
    conversation: &str,
    gone: bool,
    recent: &[crate::services::account::error::ThreadCandidate],
) -> ErrorDetail {
    let mut why_line = if gone {
        "the conversation is no longer on disk"
    } else {
        "no registered account has a conversation with this id or name"
    }
    .to_owned();
    append_thread_candidates_block(&mut why_line, recent);
    ErrorDetail {
        what: format!("account: no conversation `{conversation}`"),
        why_line,
    }
}

fn append_conversation_block(
    out: &mut String,
    matches: &[crate::services::account::error::ConversationMatch],
) {
    for found in matches {
        let _ = write!(
            out,
            "\n  • {} (account {}, group {})",
            found.thread_id, found.account, found.group_id
        );
    }
}

fn append_thread_candidates_block(
    out: &mut String,
    candidates: &[crate::services::account::error::ThreadCandidate],
) {
    if candidates.is_empty() {
        return;
    }
    out.push_str("\n  recent threads:");
    for candidate in candidates {
        let _ = write!(
            out,
            "\n  • {} ({}, {})",
            candidate.thread_id,
            candidate.account,
            candidate_age(candidate)
        );
    }
}

fn candidate_age(candidate: &crate::services::account::error::ThreadCandidate) -> String {
    use time::format_description::well_known::Rfc3339;

    let Ok(timestamp) = time::OffsetDateTime::parse(&candidate.created_at, &Rfc3339) else {
        return candidate.created_at.clone();
    };
    let Ok(unix) = u64::try_from(timestamp.unix_timestamp()) else {
        return candidate.created_at.clone();
    };
    crate::ui::human_age_since(unix)
}

fn append_account_outcome_block(
    out: &mut String,
    report: &[crate::services::account::error::AccountOutcomeLine],
) {
    for line in report {
        let _ = write!(out, "\n  • {}  {}", line.id, account_state_phrase(line));
        if let Some(value) = line.available_at_unix {
            let _ = write!(out, "  back in {}", availability_phrase(Some(value)));
        }
    }
    if let Some(earliest) = earliest_available(report.iter()) {
        let _ = write!(
            out,
            "\n  earliest available: {}",
            availability_phrase(Some(earliest))
        );
    }
}

fn account_state_phrase(line: &crate::services::account::error::AccountOutcomeLine) -> String {
    use crate::services::account::error::OutcomeState;

    let quota = match (line.five_hour_left, line.weekly_left) {
        (Some(five), Some(weekly)) => format!(" (5h {five:.1}% left / weekly {weekly:.1}% left)"),
        (Some(five), None) => format!(" (5h {five:.1}% left)"),
        (None, Some(weekly)) => format!(" (weekly {weekly:.1}% left)"),
        (None, None) => String::new(),
    };
    match line.state {
        OutcomeState::FiveHourExhausted => format!("five-hour quota exhausted{quota}"),
        OutcomeState::WeeklyExhausted => format!("weekly quota exhausted{quota}"),
        OutcomeState::CreditExhausted => format!("out of credits{quota}"),
        OutcomeState::RateLimited429 => format!("rate limited (429){quota}"),
        OutcomeState::AuthFailed401 => "auth failed (401)".to_owned(),
        OutcomeState::Cooldown => "cooldown active".to_owned(),
        OutcomeState::BelowKnee => format!("below penalty knee{quota}"),
        OutcomeState::NoAuth => "no auth".to_owned(),
        OutcomeState::TokenExpired => "token expired".to_owned(),
        OutcomeState::NotAttempted | OutcomeState::AttemptedUnknown => line.outcome.clone(),
    }
}

fn availability_phrase(available_at_unix: Option<u64>) -> String {
    available_at_unix.map_or_else(
        || "— (—)".to_owned(),
        |value| {
            format!(
                "{} ({})",
                crate::ui::human_duration_until(value),
                format_unix_clock(value)
            )
        },
    )
}

fn format_unix_clock(value: u64) -> String {
    let Ok(timestamp) = i64::try_from(value) else {
        return value.to_string();
    };
    let Ok(datetime) = time::OffsetDateTime::from_unix_timestamp(timestamp) else {
        return value.to_string();
    };
    // Short UTC clock (HH:MM); the "back in <dur>" already carries the relative
    // distance, so a full RFC3339 timestamp here is needlessly verbose for the
    // human-facing stderr block (see docs/design/cli-style-guide.md).
    format!("{:02}:{:02} UTC", datetime.hour(), datetime.minute())
}

fn earliest_available<'a>(
    lines: impl IntoIterator<Item = &'a crate::services::account::error::AccountOutcomeLine>,
) -> Option<u64> {
    lines
        .into_iter()
        .filter_map(|line| line.available_at_unix)
        .min()
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or(text)
}

fn account_error_outcome_lines(
    err: &AppError,
) -> Vec<&crate::services::account::error::AccountOutcomeLine> {
    match err {
        AppError::Account(
            crate::services::account::AccountError::AutoExhausted { report }
            | crate::services::account::AccountError::NoEligible { report },
        ) => report.iter().collect(),
        AppError::Account(crate::services::account::AccountError::ResumeBlocked {
            owner,
            others,
            ..
        }) => std::iter::once(owner).chain(others.iter()).collect(),
        _ => Vec::new(),
    }
}

fn format_where_line(err: &AppError) -> Option<String> {
    if matches!(err, AppError::CodexUnhandled { .. }) {
        return None;
    }
    let path = error_path(err)?;
    match error_line(err) {
        Some(line) => Some(format!("{path} (line {line})")),
        None => Some(path),
    }
}

fn error_path(err: &AppError) -> Option<String> {
    use crate::config::ConfigError;

    match err {
        AppError::Config(
            ConfigError::Parse { path, .. }
            | ConfigError::UnknownKey { path, .. }
            | ConfigError::ExplicitConfigMissing(path)
            | ConfigError::InvalidRetentionDays { path, .. }
            | ConfigError::MisplacedRetentionDays { path }
            | ConfigError::ProjectRetentionDays { path, .. }
            | ConfigError::Unreadable { path, .. }
            | ConfigError::ConfigRecipeNotFound { path, .. }
            | ConfigError::ManifestParse { path, .. }
            | ConfigError::ManifestSchema { path, .. }
            | ConfigError::LayerNotFound { path, .. }
            | ConfigError::ProfileFileNotFound { path, .. }
            | ConfigError::InvalidProfileFileName { path, .. }
            | ConfigError::LayerParse { path, .. },
        )
        | AppError::ChildRecursion { path } => Some(path.to_string()),
        AppError::ChildNotFound { tried, .. } => Some(tried.display().to_string()),
        AppError::ChildNotExecutable { path } => Some(path.display().to_string()),
        AppError::Auth(auth_err) => Some(auth_err.path().to_string()),
        AppError::Account(account_err) => account_err.path().map(ToString::to_string),
        AppError::CodexUnhandled { .. }
        | AppError::Usage(_)
        | AppError::ChildExec(_)
        | AppError::ChildVersionTooOld { .. }
        | AppError::ChildVersionUnparseable { .. }
        | AppError::ChildExitNonZero(_)
        | AppError::ChildSignaled(_)
        | AppError::Io(_)
        | AppError::Other(_)
        | AppError::Config(
            ConfigError::NoXdg
            | ConfigError::NoHomeDir
            | ConfigError::CurrentDir(_)
            | ConfigError::NonUtf8Path(_)
            | ConfigError::Io(_)
            | ConfigError::EnvParse { .. }
            | ConfigError::MergeFailed { .. }
            | ConfigError::LegacyProfileSyntax { .. }
            | ConfigError::SessionDirUnresolvable { .. }
            | ConfigError::EnvKeyInvalid { .. },
        ) => None,
    }
}

fn error_line(err: &AppError) -> Option<u32> {
    let crate::config::ConfigError::Parse { source, .. } = (match err {
        AppError::Config(config_err) => config_err,
        _ => return None,
    }) else {
        return None;
    };

    let rendered = source.to_string();
    let marker = "line ";
    let start = rendered.find(marker)? + marker.len();
    let digits: String = rendered[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    (!digits.is_empty()).then(|| digits.parse().ok()).flatten()
}

const PING_PROFILE_MISSING_HINT: &str = "\
add `profiles/ping.config.toml` to your codex-session config tree.\n\
The file should contain bare top-level keys (no [profiles.ping] header), e.g.:\n\n    \
model = \"gpt-5.4-mini\"\n    model_reasoning_effort = \"minimal\"\n\n\
See docs/upstream-codex.md §F6b for the codex v0.134+ profile contract.";

fn error_hint(err: &AppError) -> Option<Cow<'static, str>> {
    match err {
        AppError::Account(
            crate::services::account::AccountError::AutoExhausted { report }
            | crate::services::account::AccountError::NoEligible { report },
        ) => {
            let lines: Vec<_> = report.iter().collect();
            Some(account_report_hint(&lines))
        }
        AppError::Account(crate::services::account::AccountError::ResumeBlocked {
            owner, ..
        }) => {
            // Resume is account-bound: only the OWNER's state can unblock this
            // thread. Alternate accounts' cooldowns are irrelevant here, so the
            // hint is gated on the owner alone — never suggest clearing cooldowns
            // because some other account happens to be cooling down.
            Some(account_report_hint(std::slice::from_ref(&owner)))
        }
        AppError::Account(crate::services::account::AccountError::ResumeOwnerMissing {
            gone: true,
            ..
        }) => Some(Cow::Borrowed(
            "pass the id of another conversation, or start a new one with `codex-session exec …`",
        )),
        AppError::Account(crate::services::account::AccountError::ResumeOwnerMissing {
            ..
        }) => Some(Cow::Borrowed(
            "pass the id of the conversation; a name is known only after a rename",
        )),
        AppError::Account(crate::services::account::AccountError::ConversationAmbiguous {
            ..
        }) => Some(Cow::Borrowed(
            "pass one of these ids in the place of the name",
        )),
        AppError::Account(crate::services::account::AccountError::ConversationOwnersDiffer {
            ..
        }) => Some(Cow::Borrowed("run the command once for each owner")),
        AppError::Account(crate::services::account::AccountError::ResumeIndexEmpty { .. }) => {
            Some(Cow::Borrowed(
                "start a fresh thread with `codex-session exec …`, or pass an explicit thread id",
            ))
        }
        AppError::Account(crate::services::account::AccountError::ResumeNoRollout {
            reason,
            ..
        }) => Some(Cow::Borrowed(match reason {
            crate::services::account::error::ResumeNoRolloutReason::SandboxMismatch => {
                "rerun resume with the same `--sandbox` or bypass flags used by the original run"
            }
            crate::services::account::error::ResumeNoRolloutReason::RolloutMissing => {
                "the rollout is absent or deleted; start a fresh thread with `codex-session exec …`"
            }
        })),
        AppError::Config(crate::config::ConfigError::ProjectRetentionDays {
            user_file, ..
        }) => Some(Cow::Owned(format!(
            "move the key to [session] in your user file {user_file}"
        ))),
        AppError::CodexUnhandled { log_glob, .. } => {
            Some(Cow::Owned(format!("full detail in {log_glob}")))
        }
        _ => static_error_hint(err).map(Cow::Borrowed),
    }
}

fn account_report_hint(
    report: &[&crate::services::account::error::AccountOutcomeLine],
) -> Cow<'static, str> {
    use crate::services::account::error::OutcomeState;

    if report.is_empty() {
        return Cow::Borrowed("run `codex-session account health` for details");
    }
    let has_cooldown = report.iter().any(|line| {
        matches!(
            line.state,
            OutcomeState::Cooldown | OutcomeState::RateLimited429 | OutcomeState::AuthFailed401
        )
    });
    // A quota-window block (5-hour / weekly exhaustion) is NOT cleared by
    // `cooldown clear --all`; suggesting it there is misleading. Only offer the
    // clear hint when cooldowns are the actual block and no window exhaustion is
    // present among the reported accounts. Detect exhaustion from the quota
    // fields too, not just `state`: when an account is BOTH cooling down and out
    // of quota, `apply_quota` keeps `state == Cooldown` but still records
    // `five_hour_left`/`weekly_left` at 0%, so a state-only check would miss it
    // and wrongly recommend clearing cooldowns.
    // Credit exhaustion belongs to the window-exhaustion group, not the
    // cooldown group: clearing the cooldown does not add credits — the window
    // reset is the real unblock, and the credit cooldown is written to expire
    // exactly then (see `retry::credit_cooldown`). Offering
    // `cooldown clear --all` here would retry straight into the same failure.
    let has_credit_exhaustion = report
        .iter()
        .any(|line| matches!(line.state, OutcomeState::CreditExhausted));
    let has_window_exhaustion = has_credit_exhaustion
        || report.iter().any(|line| {
            matches!(
                line.state,
                OutcomeState::FiveHourExhausted | OutcomeState::WeeklyExhausted
            ) || line.five_hour_left.is_some_and(|left| left <= 0.0)
                || line.weekly_left.is_some_and(|left| left <= 0.0)
        });
    if has_cooldown && !has_window_exhaustion {
        return Cow::Borrowed(
            "run `codex-session account health` for details, or clear cooldowns with\
            `codex-session account cooldown clear --all` to retry early",
        );
    }
    if let Some(earliest) = earliest_available(report.iter().copied()) {
        // The window reset unblocks a credit-exhausted account on its own; a
        // top-up merely skips the wait (openai/codex#19830 offers the same two
        // remediations — see docs/upstream-codex.md §F9).
        if has_credit_exhaustion {
            return Cow::Owned(format!(
                "wait until the earliest reset shown ({}) and retry, or add \
                credits to the workspace to continue sooner",
                availability_phrase(Some(earliest))
            ));
        }
        return Cow::Owned(format!(
            "wait until the earliest reset shown ({}) and retry",
            availability_phrase(Some(earliest))
        ));
    }
    Cow::Borrowed("run `codex-session account health` for details")
}

#[allow(clippy::too_many_lines)]
const fn static_error_hint(err: &AppError) -> Option<&'static str> {
    use crate::config::ConfigError;
    use crate::services::auth::AuthError;

    match err {
        AppError::ChildNotFound { .. } => {
            Some("set CODEX_SESSION_CHILD_BIN or add codex to PATH and retry")
        }
        AppError::ChildNotExecutable { .. } => {
            Some("chmod +x the child binary or point CODEX_SESSION_CHILD_BIN at an executable file")
        }
        AppError::ChildVersionTooOld { .. } => Some(
            "run `codex --version`, upgrade codex to >= 0.134.0, or set \
            CODEX_SESSION_CHILD_BIN to a compatible binary; see docs/upstream-codex.md §F6c",
        ),
        AppError::ChildVersionUnparseable { .. } => Some(
            "run `codex --version` to inspect the child output, or set \
            CODEX_SESSION_CHILD_BIN to a compatible codex >= 0.134.0; \
            see docs/upstream-codex.md §F6c",
        ),
        AppError::ChildRecursion { .. } => {
            Some("unset CODEX_SESSION_CHILD_BIN or point it at the real `codex`")
        }
        AppError::Config(ConfigError::UnknownKey { .. }) => {
            Some("run `codex-session config status` to see the schema")
        }
        AppError::Config(ConfigError::ExplicitConfigMissing(_)) => {
            Some("pass --config PATH to an existing file or remove the override")
        }
        AppError::Config(ConfigError::Unreadable { .. }) => {
            Some("repair the file, its permissions, or the symbolic link that leads to it")
        }
        AppError::Config(ConfigError::ConfigRecipeNotFound { .. }) => {
            Some("run `codex-session config-recipe list` to inspect available config recipes")
        }
        AppError::Auth(AuthError::SymlinkRefused { .. }) => {
            Some("replace ~/.codex/auth.json with a regular file owned by you (mode 0600)")
        }
        AppError::Auth(AuthError::HardlinkRefused { .. }) => {
            Some("remove the extra hard link so ~/.codex/auth.json has nlink == 1")
        }
        AppError::Auth(AuthError::BadOwnership { .. }) => {
            Some("chown the file to your user and `chmod 0600 ~/.codex/auth.json`")
        }
        AppError::Account(crate::services::account::AccountError::NotFound { .. }) => {
            Some("run `codex-session account list` to inspect registered accounts")
        }
        AppError::Account(crate::services::account::AccountError::AlreadyExists { .. }) => {
            Some("choose a different account name or remove the existing account first")
        }
        AppError::Account(crate::services::account::AccountError::NonInteractive { .. }) => {
            Some("use --yes (remove) for non-interactive use, or run interactively")
        }
        AppError::Account(crate::services::account::AccountError::LoginFailed { .. }) => {
            Some("retry interactively or check your network/credentials")
        }
        AppError::Account(crate::services::account::AccountError::NativeAuthMissing) => {
            Some("run `codex login` first to create ~/.codex/auth.json")
        }
        AppError::Account(crate::services::account::AccountError::AutoExhausted { .. }) => {
            Some("run `codex-session account health` for details")
        }
        AppError::Account(crate::services::account::AccountError::AuthMissing { .. }) => {
            Some("run `codex-session account refresh <name>` to re-authenticate")
        }
        AppError::Account(crate::services::account::AccountError::NoAccounts) => {
            Some("run `codex-session account add <name>` to register your first account")
        }
        AppError::Account(crate::services::account::AccountError::NoneSelected) => {
            Some("pass `--account <name>` to pin one, or run `codex-session login`")
        }
        AppError::Account(crate::services::account::AccountError::PingProfileMissing {
            ..
        }) => Some(PING_PROFILE_MISSING_HINT),
        AppError::Config(
            ConfigError::NoXdg
            | ConfigError::NoHomeDir
            | ConfigError::CurrentDir(_)
            | ConfigError::Parse { .. }
            | ConfigError::InvalidRetentionDays { .. }
            | ConfigError::MisplacedRetentionDays { .. }
            | ConfigError::ProjectRetentionDays { .. }
            | ConfigError::NonUtf8Path(_)
            | ConfigError::Io(_)
            | ConfigError::EnvParse { .. }
            | ConfigError::ManifestParse { .. }
            | ConfigError::ManifestSchema { .. }
            | ConfigError::LayerNotFound { .. }
            | ConfigError::ProfileFileNotFound { .. }
            | ConfigError::InvalidProfileFileName { .. }
            | ConfigError::LayerParse { .. }
            | ConfigError::MergeFailed { .. }
            | ConfigError::LegacyProfileSyntax { .. }
            | ConfigError::SessionDirUnresolvable { .. }
            | ConfigError::EnvKeyInvalid { .. },
        )
        | AppError::Auth(AuthError::Io { .. })
        | AppError::Account(
            crate::services::account::AccountError::InvalidName { .. }
            | crate::services::account::AccountError::RegistryIo { .. }
            | crate::services::account::AccountError::NoEligible { .. }
            | crate::services::account::AccountError::ResumeBlocked { .. }
            | crate::services::account::AccountError::ResumeOwnerMissing { .. }
            | crate::services::account::AccountError::ConversationAmbiguous { .. }
            | crate::services::account::AccountError::ConversationOwnersDiffer { .. }
            | crate::services::account::AccountError::ResumeIndexEmpty { .. }
            | crate::services::account::AccountError::ResumeNoRollout { .. }
            | crate::services::account::AccountError::QuotaFetch { .. }
            | crate::services::account::AccountError::QuotaParse { .. }
            | crate::services::account::AccountError::Cooldown { .. },
        )
        | AppError::Usage(_)
        | AppError::ChildExec(_)
        | AppError::ChildExitNonZero(_)
        | AppError::ChildSignaled(_)
        | AppError::CodexUnhandled { .. }
        | AppError::Io(_)
        | AppError::Other(_) => None,
    }
}

fn style_label(label: &str, style: anstyle::Style, use_color: bool) -> String {
    if use_color {
        format!(
            "{}{label}{}",
            crate::ui::style_open(style, use_color),
            crate::ui::style_close(style, use_color)
        )
    } else {
        label.to_owned()
    }
}

fn clap_exit_code(err: &clap::Error) -> u8 {
    use clap::error::ErrorKind;

    match err.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => 0,
        _ => 64,
    }
}

#[cfg(test)]
mod tests {
    use super::AppError;
    use crate::config::ConfigError;

    fn usage_error() -> clap::Error {
        clap::Error::raw(clap::error::ErrorKind::InvalidSubcommand, "bad")
    }

    #[test]
    fn usage_is_sixty_four() {
        assert_eq!(AppError::Usage(usage_error()).exit_code(), 64);
        assert_eq!(AppError::Usage(usage_error()).kind(), "usage");
    }

    #[test]
    fn config_no_xdg_is_seventy_eight() {
        let err = AppError::Config(ConfigError::NoXdg);
        assert_eq!(err.exit_code(), 78);
        assert_eq!(err.kind(), "config-no-xdg");
    }

    #[test]
    fn config_parse_is_seventy_eight() {
        let err = AppError::Config(ConfigError::Parse {
            path: camino::Utf8PathBuf::from("/tmp/config.toml"),
            source: figment::Error::from("bad config"),
        });
        assert_eq!(err.exit_code(), 78);
        assert_eq!(err.kind(), "config-parse");
    }

    #[test]
    fn config_unknown_key_is_seventy_eight() {
        let err = AppError::Config(ConfigError::UnknownKey {
            key: "bogus".to_owned(),
            path: camino::Utf8PathBuf::from("/tmp/config.toml"),
        });
        assert_eq!(err.exit_code(), 78);
        assert_eq!(err.kind(), "config-unknown-key");
    }

    #[test]
    fn config_explicit_missing_is_seventy_eight() {
        let err = AppError::Config(ConfigError::ExplicitConfigMissing(
            camino::Utf8PathBuf::from("/tmp/missing.toml"),
        ));
        assert_eq!(err.exit_code(), 78);
        assert_eq!(err.kind(), "config-explicit-missing");
    }

    #[test]
    fn config_env_parse_is_seventy_eight() {
        let err = AppError::Config(ConfigError::EnvParse {
            key: "CODEX_SESSION_LOG_VERBOSE".to_owned(),
            value: "abc".to_owned(),
            expected: "u8",
        });
        assert_eq!(err.exit_code(), 78);
        assert_eq!(err.kind(), "config-env-parse");
    }

    #[test]
    fn config_legacy_profile_syntax_is_seventy_eight() {
        let err = AppError::Config(ConfigError::LegacyProfileSyntax {
            location: "config layer `base.toml`".to_owned(),
            reason: "legacy profile selector".to_owned(),
        });
        assert_eq!(err.exit_code(), 78);
        assert_eq!(err.kind(), "legacy-profile-syntax");
    }

    #[test]
    fn config_invalid_profile_file_name_is_seventy_eight() {
        let err = AppError::Config(ConfigError::InvalidProfileFileName {
            name: "Deep Profile".to_owned(),
            path: camino::Utf8PathBuf::from("/tmp/profiles/Deep Profile.config.toml"),
        });
        assert_eq!(err.exit_code(), 78);
        assert_eq!(err.kind(), "invalid-profile-file-name");
    }

    #[test]
    fn child_not_found_is_one_twenty_seven() {
        let err = AppError::ChildNotFound {
            tried: std::path::PathBuf::from("codex"),
            path_searched: Some(std::ffi::OsString::from("/usr/bin:/bin")),
        };
        assert_eq!(err.exit_code(), 127);
        assert_eq!(err.kind(), "child-not-found");
    }

    #[test]
    fn child_not_executable_is_one_twenty_six() {
        let err = AppError::ChildNotExecutable {
            path: std::path::PathBuf::from("/tmp/codex"),
        };
        assert_eq!(err.exit_code(), 126);
        assert_eq!(err.kind(), "child-not-executable");
    }

    #[test]
    fn child_version_too_old_is_seventy_eight() {
        let err = AppError::ChildVersionTooOld {
            found: "0.133.0".to_owned(),
            required: "0.134.0",
        };
        assert_eq!(err.exit_code(), 78);
        assert_eq!(err.kind(), "child_version_too_old");
    }

    #[test]
    fn child_version_unparseable_is_seventy_eight() {
        let err = AppError::ChildVersionUnparseable {
            raw: "weird-output".to_owned(),
        };
        assert_eq!(err.exit_code(), 78);
        assert_eq!(err.kind(), "child_version_unparseable");
    }

    #[test]
    fn child_exec_is_seventy_four() {
        let err = AppError::ChildExec(std::io::Error::from(std::io::ErrorKind::Other));
        assert_eq!(err.exit_code(), 74);
        assert_eq!(err.kind(), "child-exec");
    }

    #[test]
    fn child_recursion_is_seventy() {
        let err = AppError::ChildRecursion {
            path: camino::Utf8PathBuf::from("/usr/local/bin/codex-session"),
        };
        assert_eq!(err.exit_code(), 70);
        assert_eq!(err.kind(), "child-recursion");
    }

    #[test]
    fn io_not_found_is_sixty_six() {
        let err = AppError::Io(std::io::Error::from(std::io::ErrorKind::NotFound));
        assert_eq!(err.exit_code(), 66);
        assert_eq!(err.kind(), "io-not-found");
    }

    #[test]
    fn io_permission_denied_is_seventy_seven() {
        let err = AppError::Io(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
        assert_eq!(err.exit_code(), 77);
        assert_eq!(err.kind(), "io-permission-denied");
    }

    #[test]
    fn io_other_is_seventy_four() {
        let err = AppError::Io(std::io::Error::from(std::io::ErrorKind::Other));
        assert_eq!(err.exit_code(), 74);
        assert_eq!(err.kind(), "io-other");
    }

    #[test]
    fn other_is_seventy() {
        let err = AppError::Other(anyhow::anyhow!("boom"));
        assert_eq!(err.exit_code(), 70);
        assert_eq!(err.kind(), "internal");
    }

    #[test]
    fn auth_symlink_refused_is_seventy_five() {
        let err = AppError::Auth(crate::services::auth::AuthError::SymlinkRefused {
            path: camino::Utf8PathBuf::from("/home/u/.codex/auth.json"),
        });
        assert_eq!(err.exit_code(), 75);
        assert_eq!(err.kind(), "auth-symlink-refused");
    }

    #[test]
    fn auth_hardlink_refused_is_seventy_five() {
        let err = AppError::Auth(crate::services::auth::AuthError::HardlinkRefused {
            path: camino::Utf8PathBuf::from("/home/u/.codex/auth.json"),
        });
        assert_eq!(err.exit_code(), 75);
        assert_eq!(err.kind(), "auth-hardlink-refused");
    }

    #[test]
    fn auth_bad_ownership_is_seventy_five() {
        let err = AppError::Auth(crate::services::auth::AuthError::BadOwnership {
            path: camino::Utf8PathBuf::from("/home/u/.codex/auth.json"),
        });
        assert_eq!(err.exit_code(), 75);
        assert_eq!(err.kind(), "auth-bad-ownership");
    }

    #[test]
    fn account_invalid_name_maps_to_usage() {
        let err = AppError::Account(crate::services::account::AccountError::InvalidName {
            value: "BAD".to_owned(),
            reason: "must start with a lowercase ASCII letter or digit".to_owned(),
        });
        assert_eq!(err.exit_code(), 64);
        assert_eq!(err.kind(), "account-invalid-name");
    }

    #[test]
    fn account_not_found_maps_to_config() {
        let err = AppError::Account(crate::services::account::AccountError::NotFound {
            name: crate::services::account::AccountId::from_unchecked("work".to_owned()),
            path: camino::Utf8PathBuf::from("/tmp/accounts/work"),
        });
        assert_eq!(err.exit_code(), 78);
        assert_eq!(err.kind(), "account-not-found");
    }

    #[test]
    fn account_already_exists_maps_to_config() {
        let err = AppError::Account(crate::services::account::AccountError::AlreadyExists {
            name: crate::services::account::AccountId::from_unchecked("work".to_owned()),
            path: camino::Utf8PathBuf::from("/tmp/accounts/work"),
        });
        assert_eq!(err.exit_code(), 78);
        assert_eq!(err.kind(), "account-already-exists");
    }

    #[test]
    fn account_registry_io_maps_to_ioerr() {
        let err = AppError::Account(crate::services::account::AccountError::RegistryIo {
            path: camino::Utf8PathBuf::from("/tmp/accounts"),
            source: std::io::Error::from(std::io::ErrorKind::Other),
        });
        assert_eq!(err.exit_code(), 74);
        assert_eq!(err.kind(), "account-registry-io");
    }

    #[test]
    fn account_no_eligible_maps_to_tempfail() {
        let err = AppError::Account(crate::services::account::AccountError::NoEligible {
            report: Vec::new(),
        });
        assert_eq!(err.exit_code(), 75);
        assert_eq!(err.kind(), "account-no-eligible");
    }

    #[test]
    fn account_resume_owner_missing_maps_to_tempfail() {
        let err = AppError::Account(crate::services::account::AccountError::ResumeOwnerMissing {
            conversation: "thread-1".to_owned(),
            gone: false,
            recent: vec![crate::services::account::error::ThreadCandidate {
                thread_id: "known-1".to_owned(),
                account: "work".to_owned(),
                group_id: "stable".to_owned(),
                created_at: "2026-06-03T00:00:00Z".to_owned(),
            }],
        });
        assert_eq!(err.exit_code(), 75);
        assert_eq!(err.kind(), "account-resume-owner-missing");
        let detail = super::detail(&err);
        assert!(detail.what.contains("no conversation `thread-1`"));
        assert!(detail.why_line.contains("known-1 (work"));
    }

    #[test]
    fn account_conversation_errors_map_to_tempfail_and_list_the_owners() {
        use crate::services::account::AccountError;

        let matches = vec![crate::services::account::error::ConversationMatch {
            thread_id: "thread-1".to_owned(),
            account: crate::services::account::AccountId::from_unchecked("work".to_owned()),
            group_id: "stable".to_owned(),
        }];
        for (err, kind) in [
            (
                AccountError::ConversationAmbiguous {
                    name: "talk".to_owned(),
                    matches: matches.clone(),
                },
                "account-conversation-ambiguous",
            ),
            (
                AccountError::ConversationOwnersDiffer { matches },
                "account-conversation-owners-differ",
            ),
        ] {
            let err = AppError::Account(err);
            assert_eq!(err.exit_code(), 75);
            assert_eq!(err.kind(), kind);
            assert!(
                super::detail(&err)
                    .why_line
                    .contains("thread-1 (account work, group stable)")
            );
            assert!(super::error_hint(&err).is_some());
        }
    }

    #[test]
    fn account_resume_index_empty_maps_to_tempfail() {
        let err = AppError::Account(crate::services::account::AccountError::ResumeIndexEmpty {
            scope: crate::services::account::error::ResumeIndexScope::AllGroups,
        });
        assert_eq!(err.exit_code(), 75);
        assert_eq!(err.kind(), "account-resume-index-empty");
        let detail = super::detail(&err);
        assert!(detail.why_line.contains("any group"));
    }

    #[test]
    fn account_resume_no_rollout_sandbox_mismatch_has_hint() {
        let err = AppError::Account(crate::services::account::AccountError::ResumeNoRollout {
            thread_id: "thread-1".to_owned(),
            owner: crate::services::account::AccountId::from_unchecked("work".to_owned()),
            reason: crate::services::account::error::ResumeNoRolloutReason::SandboxMismatch,
            snippet: "thread/resume failed: no rollout found (code -32600)".to_owned(),
        });
        assert_eq!(err.exit_code(), 75);
        assert_eq!(err.kind(), "account-resume-no-rollout");
        let hint = super::error_hint(&err)
            .map(std::borrow::Cow::into_owned)
            .unwrap_or_default();
        assert!(hint.contains("same `--sandbox`"));
    }

    #[test]
    fn account_resume_no_rollout_missing_has_hint() {
        let err = AppError::Account(crate::services::account::AccountError::ResumeNoRollout {
            thread_id: "thread-1".to_owned(),
            owner: crate::services::account::AccountId::from_unchecked("work".to_owned()),
            reason: crate::services::account::error::ResumeNoRolloutReason::RolloutMissing,
            snippet: "thread/resume failed: no rollout found (code -32600)".to_owned(),
        });
        let hint = super::error_hint(&err)
            .map(std::borrow::Cow::into_owned)
            .unwrap_or_default();
        assert!(hint.contains("absent or deleted"));
    }

    #[test]
    fn account_quota_fetch_maps_to_unavailable() {
        let err = AppError::Account(crate::services::account::AccountError::QuotaFetch {
            detail: "boom".to_owned(),
        });
        assert_eq!(err.exit_code(), 69);
        assert_eq!(err.kind(), "account-quota-fetch");
    }

    #[test]
    fn account_quota_parse_maps_to_dataerr() {
        let err = AppError::Account(crate::services::account::AccountError::QuotaParse {
            detail: "boom".to_owned(),
        });
        assert_eq!(err.exit_code(), 65);
        assert_eq!(err.kind(), "account-quota-parse");
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn render_dedupes_caused_by_when_why_matches_first_source() {
        let err = AppError::ChildExec(std::io::Error::other("exec boom"));
        let mut buf = Vec::new();
        super::render(&mut buf, &err).unwrap();
        let rendered = String::from_utf8(buf).unwrap();
        assert!(
            rendered.contains("why:"),
            "render must include a why line: {rendered}"
        );
        let caused_by_count = rendered.matches("caused by:").count();
        assert_eq!(
            caused_by_count, 0,
            "expected zero caused-by lines after dedupe, got {caused_by_count} in:\n{rendered}"
        );
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn render_dedupes_when_other_message_equals_source_message() {
        let err = AppError::Other(anyhow::anyhow!("boom"));
        let mut buf = Vec::new();
        super::render(&mut buf, &err).unwrap();
        let rendered = String::from_utf8(buf).unwrap();
        assert!(
            !rendered.contains("caused by: boom\n  caused by: boom"),
            "must not emit consecutive duplicate caused-by lines: {rendered}"
        );
    }
}
