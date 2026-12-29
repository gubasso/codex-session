//! Config-layer error type.
//!
//! What this is: typed failures produced while resolving layered wrapper
//! configuration.
//! What this is not: top-level exit-code mapping; that lives in `error.rs`.

/// Stable machine-readable config error keys.
///
/// These keys are emitted in structured logs via `AppError::kind()`.
impl ConfigError {
    /// Return the stable machine-readable kind for this config error.
    pub(crate) const fn kind(&self) -> &'static str {
        match self {
            Self::NoXdg => "config-no-xdg",
            Self::NoHomeDir => "config-no-home-dir",
            Self::CurrentDir(_) => "config-current-dir",
            Self::Parse { .. } => "config-parse",
            Self::UnknownKey { .. } => "config-unknown-key",
            Self::ExplicitConfigMissing(_) => "config-explicit-missing",
            Self::InvalidRetentionDays { .. } => "config-invalid-retention-days",
            Self::MisplacedRetentionDays { .. } => "config-misplaced-retention-days",
            Self::ProjectRetentionDays { .. } => "config-project-retention-days",
            Self::Unreadable { .. } => "config-unreadable",
            Self::NonUtf8Path(_) => "config-non-utf8-path",
            Self::Io(_) => "config-io",
            Self::EnvParse { .. } => "config-env-parse",
            Self::ConfigRecipeNotFound { .. } => "config-recipe-not-found",
            Self::ManifestParse { .. } => "manifest-parse",
            Self::ManifestSchema { .. } => "manifest-schema",
            Self::LayerNotFound { .. } => "layer-not-found",
            Self::ProfileFileNotFound { .. } => "profile-file-not-found",
            Self::InvalidProfileFileName { .. } => "invalid-profile-file-name",
            Self::LayerParse { .. } => "layer-parse",
            Self::MergeFailed { .. } => "merge-failed",
            Self::LegacyProfileSyntax { .. } => "legacy-profile-syntax",
            Self::SessionDirUnresolvable { .. } => "session-dir-unresolvable",
            Self::EnvKeyInvalid { .. } => "env-key-invalid",
        }
    }
}

/// Configuration loading failures.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ConfigError {
    /// No usable XDG directories could be resolved.
    #[error("config: missing XDG directories (no HOME?)")]
    NoXdg,

    /// The home directory could not be resolved.
    #[error("config: home directory could not be resolved")]
    NoHomeDir,

    /// The current working directory could not be read while searching for a project config.
    #[error("config: failed to read current working directory")]
    CurrentDir(#[source] std::io::Error),

    /// A TOML or extracted config value was invalid.
    #[error("config: parse error in {path}")]
    Parse {
        /// Source file path when one is known.
        path: camino::Utf8PathBuf,
        /// Underlying figment parse failure with provider provenance.
        #[source]
        source: figment::Error,
    },

    /// A config file contained an unknown key.
    #[error("config: unknown key {key} in {path}")]
    UnknownKey {
        /// Unknown key name.
        key: String,
        /// Source file path.
        path: camino::Utf8PathBuf,
    },

    /// The explicit `--config` file was missing.
    #[error("config: explicit config file does not exist: {0}")]
    ExplicitConfigMissing(camino::Utf8PathBuf),

    /// The value of `retention_days` breaks its rule.
    #[error("config: invalid value of `retention_days` in [session] of {path}")]
    InvalidRetentionDays {
        /// Source file path.
        path: camino::Utf8PathBuf,
        /// What figment found in the place of a valid value.
        #[source]
        source: figment::Error,
    },

    /// `retention_days` stands in `[account]`.
    #[error("config: `retention_days` in [account] of {path}")]
    MisplacedRetentionDays {
        /// Source file path.
        path: camino::Utf8PathBuf,
    },

    /// A project file sets `retention_days`, which only the user can set.
    #[error("config: `retention_days` in the project file {path}")]
    ProjectRetentionDays {
        /// Path of the project file.
        path: camino::Utf8PathBuf,
        /// The user file, where the key belongs.
        user_file: camino::Utf8PathBuf,
    },

    /// A config file exists but cannot be read.
    #[error("config: cannot read the configuration file {path}")]
    Unreadable {
        /// Path of the file.
        path: camino::Utf8PathBuf,
        /// Why the read failed.
        #[source]
        source: std::io::Error,
    },

    /// A required path was not valid UTF-8.
    #[error("config: non-utf8 path")]
    NonUtf8Path(#[from] camino::FromPathBufError),

    /// A supporting I/O operation failed.
    #[error("config: io error")]
    Io(#[from] std::io::Error),

    /// An environment override could not be parsed.
    #[error("config: invalid environment override {key}={value} (expected {expected})")]
    EnvParse {
        key: String,
        value: String,
        expected: &'static str,
    },

    /// A named config-recipe manifest was not found.
    #[error("config: config-recipe `{name}` not found")]
    ConfigRecipeNotFound {
        name: String,
        path: camino::Utf8PathBuf,
    },

    /// A config-recipe manifest could not be parsed as YAML.
    #[error("config: failed to parse config-recipe manifest {path}")]
    ManifestParse {
        path: camino::Utf8PathBuf,
        #[source]
        source: ManifestYamlError,
    },

    /// A config-recipe manifest was syntactically valid YAML but failed schema validation.
    #[error("config: invalid config-recipe manifest {path}")]
    ManifestSchema {
        path: camino::Utf8PathBuf,
        reason: String,
    },

    /// A referenced layer file did not exist.
    #[error("config: config layer `{name}` not found at {path}")]
    LayerNotFound {
        name: String,
        path: camino::Utf8PathBuf,
    },

    /// A manifest-declared profile file did not exist on disk.
    #[error("config: profile file `{name}.config.toml` not found at {path}")]
    ProfileFileNotFound {
        name: String,
        path: camino::Utf8PathBuf,
    },

    /// A profile file under `profiles/` has a stem that fails the
    /// layer-name validation rules. Surfacing this loudly (rather than
    /// silently dropping the file) keeps the directory-scan contract honest:
    /// either every `*.config.toml` is emitted, or the composer fails with a
    /// clear pointer to the offending file.
    #[error(
        "config: profile file at {path} has an invalid name `{name}.config.toml`: \
            file stems must match `[a-z0-9._-]+`"
    )]
    InvalidProfileFileName {
        name: String,
        path: camino::Utf8PathBuf,
    },

    /// A referenced layer file failed TOML parsing.
    #[error("config: failed to parse config layer {path}")]
    LayerParse {
        path: camino::Utf8PathBuf,
        #[source]
        source: toml::de::Error,
    },

    /// Reserved merge failure used by the new composition pipeline.
    #[error("config: composition merge failed")]
    MergeFailed { reason: String },

    /// A layer or emitted output contained the legacy codex profile shape
    /// (top-level `profile = "..."` selector or `[profiles.*]` table). Both
    /// are rejected by codex v0.134+; see `docs/upstream-codex.md` §F6c.
    #[error(
        "config: legacy profile syntax in {location}: {reason}. See docs/upstream-codex.md §F6c."
    )]
    LegacyProfileSyntax { location: String, reason: String },

    /// No secure session directory root could be resolved.
    #[error("config: secure session directory could not be resolved")]
    SessionDirUnresolvable {
        runtime: Option<camino::Utf8PathBuf>,
        state: Option<camino::Utf8PathBuf>,
        reason: String,
    },

    /// An invalid key/value pair appeared in a config-recipe `[env]` table.
    #[error("config: invalid config-recipe env key `{key}`")]
    EnvKeyInvalid { key: String, reason: String },
}

#[derive(Debug)]
pub(crate) struct EnvParseError {
    /// Environment variable key that failed to parse.
    pub(crate) key: String,
    /// Raw environment variable value.
    pub(crate) value: String,
    /// Human-readable expectation for the accepted value shape.
    pub(crate) expected: &'static str,
}

impl From<EnvParseError> for ConfigError {
    fn from(value: EnvParseError) -> Self {
        Self::EnvParse {
            key: value.key,
            value: value.value,
            expected: value.expected,
        }
    }
}

/// The YAML parser's message for a manifest, written for the operator.
///
/// It is the `caused by:` line of a manifest parse error. It names what is
/// wrong and where, and gives no advice about the YAML crate's own API.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct ManifestYamlError(String);

impl ManifestYamlError {
    /// Renders a parser error with the formatter meant for end users.
    pub(crate) fn new(error: &serde_saphyr::Error) -> Self {
        Self(error.render_with_formatter(&serde_saphyr::UserMessageFormatter))
    }
}
