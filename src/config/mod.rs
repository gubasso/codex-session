//! Layered configuration.
//!
//! What this is: the wrapper's layered configuration schema and loader.
//! What this is not: command dispatch or user-facing rendering.

#![allow(clippy::result_large_err)] // Phase 08 keeps full figment provenance on ConfigError.

pub(crate) mod error;

pub(crate) use error::{ConfigError, ManifestYamlError};

use std::num::NonZeroU32;
use std::time::Duration;

use camino::{Utf8Path, Utf8PathBuf};
use clap::ValueEnum;
use figment::{Figment, providers::Format as _};
use serde::{Deserialize, Serialize};

/// How many days a group folder stays after its last activity, when the user
/// sets no `retention_days`.
#[allow(clippy::unwrap_used)] // Evaluated at compile time.
const DEFAULT_RETENTION_DAYS: NonZeroU32 = NonZeroU32::new(30).unwrap();

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[allow(clippy::struct_field_names)]
pub(crate) struct Config {
    pub(crate) log: LogConfig,
    pub(crate) paths: PathsConfig,
    pub(crate) child: ChildConfig,
    #[serde(rename = "config-recipe")]
    pub(crate) config_recipe: ConfigRecipeConfig,
    pub(crate) account: AccountConfig,
    pub(crate) session: SessionConfig,
    #[serde(skip)]
    pub(crate) sources: ConfigSources,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct LogConfig {
    pub(crate) verbose: u8,
    pub(crate) mirror_stderr: bool,
    pub(crate) format: LogFormat,
    pub(crate) stderr_format: Option<LogFormat>,
    /// Directory hint for the rotating log files.
    pub(crate) file: Option<Utf8PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[allow(clippy::struct_field_names)]
pub(crate) struct PathsConfig {
    pub(crate) runtime_dir: Option<Utf8PathBuf>,
    pub(crate) cache_dir: Utf8PathBuf,
    pub(crate) state_dir: Utf8PathBuf,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct ChildConfig {
    pub(crate) bin: Option<Utf8PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct ConfigRecipeConfig {
    pub(crate) default: Option<String>,
    pub(crate) config_dir: Utf8PathBuf,
    pub(crate) recipes_dir: Utf8PathBuf,
    pub(crate) configs_dir: Utf8PathBuf,
    pub(crate) profiles_dir: Utf8PathBuf,
    #[serde(skip)]
    pub(crate) active: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct AccountConfig {
    pub(crate) registry_dir: Option<Utf8PathBuf>,
    pub(crate) quota_ttl_secs: u64,
    pub(crate) weekly_floor: f64,
    pub(crate) five_hour_threshold: f64,
    pub(crate) five_hour_weight: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct SessionConfig {
    /// `None` when the `--config` file does not set the key. The time that the
    /// user chose is then unknown, and no group folder is cleaned up.
    pub(crate) retention_days: Option<NonZeroU32>,
}

impl SessionConfig {
    /// How long a group folder stays after its last activity.
    pub(crate) fn retention(&self) -> Option<Duration> {
        // No overflow: the largest `u32` of days fits in a `u64` of seconds.
        self.retention_days
            .map(|days| Duration::from_secs(u64::from(days.get()) * 24 * 3600))
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub(crate) enum LogFormat {
    #[default]
    Json,
    Pretty,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ConfigSources {
    pub(crate) user: Option<Utf8PathBuf>,
    pub(crate) project: Option<Utf8PathBuf>,
    pub(crate) env_prefix: &'static str,
    pub(crate) cli: String,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CliOverrides {
    pub(crate) config_file: Option<Utf8PathBuf>,
    pub(crate) values: CliValueOverrides,
}

#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct CliValueOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) log: Option<LogOverrides>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) child: Option<ChildOverrides>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) config_recipe: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct LogOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) verbose: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) mirror_stderr: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) stderr_format: Option<LogFormat>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct ChildOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bin: Option<Utf8PathBuf>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct FileConfig {
    log: Option<FileLogConfig>,
    paths: Option<FilePathsConfig>,
    child: Option<FileChildConfig>,
    #[serde(rename = "config-recipe")]
    config_recipe: Option<FileConfigRecipeConfig>,
    account: Option<FileAccountConfig>,
    session: Option<FileSessionConfig>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct FileLogConfig {
    verbose: Option<u8>,
    mirror_stderr: Option<bool>,
    format: Option<LogFormat>,
    stderr_format: Option<LogFormat>,
    file: Option<Utf8PathBuf>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
#[allow(clippy::struct_field_names)]
struct FilePathsConfig {
    runtime_dir: Option<Utf8PathBuf>,
    cache_dir: Option<Utf8PathBuf>,
    state_dir: Option<Utf8PathBuf>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct FileChildConfig {
    bin: Option<Utf8PathBuf>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct FileConfigRecipeConfig {
    default: Option<String>,
    config_dir: Option<Utf8PathBuf>,
    recipes_dir: Option<Utf8PathBuf>,
    configs_dir: Option<Utf8PathBuf>,
    profiles_dir: Option<Utf8PathBuf>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct FileSessionConfig {
    retention_days: Option<NonZeroU32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct FileAccountConfig {
    /// Never valid here. The field gives a clearer message than an unknown key.
    retention_days: Option<serde::de::IgnoredAny>,
    /// Keys of old versions, ignored so that an old file loads. A text, so that
    /// no table with other keys passes below them.
    #[allow(dead_code)]
    default: Option<String>,
    #[allow(dead_code)]
    pinned: Option<String>,
    registry_dir: Option<Utf8PathBuf>,
    quota_ttl_secs: Option<u64>,
    weekly_floor: Option<f64>,
    five_hour_threshold: Option<f64>,
    five_hour_weight: Option<f64>,
}

impl FileConfig {
    fn has_misplaced_retention_days(&self) -> bool {
        self.account
            .as_ref()
            .is_some_and(|account| account.retention_days.is_some())
    }
}

impl CliOverrides {
    pub(crate) fn from_global(global: &crate::cli::GlobalArgs) -> Self {
        let log = LogOverrides {
            verbose: (global.verbose > 0).then_some(global.verbose),
            mirror_stderr: global.log_stderr.then_some(true),
            stderr_format: global.log_format,
        };
        let values = CliValueOverrides {
            log: (log.verbose.is_some()
                || log.mirror_stderr.is_some()
                || log.stderr_format.is_some())
            .then_some(log),
            child: None,
            config_recipe: global.config_recipe.clone(),
        };

        Self {
            config_file: global.config.clone(),
            values,
        }
    }
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            verbose: 0,
            mirror_stderr: false,
            format: LogFormat::Json,
            stderr_format: None,
            file: None,
        }
    }
}

impl Default for PathsConfig {
    fn default() -> Self {
        Self {
            runtime_dir: None,
            cache_dir: Utf8PathBuf::new(),
            state_dir: Utf8PathBuf::new(),
        }
    }
}

impl Default for ConfigRecipeConfig {
    fn default() -> Self {
        Self {
            default: None,
            config_dir: Utf8PathBuf::new(),
            recipes_dir: Utf8PathBuf::new(),
            configs_dir: Utf8PathBuf::new(),
            profiles_dir: Utf8PathBuf::new(),
            active: None,
        }
    }
}

impl Default for AccountConfig {
    fn default() -> Self {
        Self {
            registry_dir: None,
            quota_ttl_secs: 30,
            weekly_floor: 10.0,
            five_hour_threshold: 50.0,
            five_hour_weight: 0.70,
        }
    }
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            retention_days: Some(DEFAULT_RETENTION_DAYS),
        }
    }
}

impl Config {
    fn defaults() -> Result<Self, ConfigError> {
        let Some(project_dirs) = directories::ProjectDirs::from("", "", "codex-session") else {
            return Err(ConfigError::NoXdg);
        };
        let cache_dir = Utf8PathBuf::try_from(project_dirs.cache_dir().to_path_buf())?;
        let config_dir = Utf8PathBuf::try_from(project_dirs.config_dir().to_path_buf())?;
        let state_dir = Utf8PathBuf::try_from(
            project_dirs
                .state_dir()
                .unwrap_or_else(|| project_dirs.data_local_dir())
                .to_path_buf(),
        )?;

        let paths = PathsConfig {
            runtime_dir: std::env::var("XDG_RUNTIME_DIR")
                .ok()
                .map(Utf8PathBuf::from)
                .map(|path| path.join("codex-session")),
            cache_dir,
            state_dir,
        };

        let config_recipe = ConfigRecipeConfig {
            default: None,
            recipes_dir: config_dir.join("config-recipes"),
            configs_dir: config_dir.join("configs"),
            profiles_dir: config_dir.join("profiles"),
            config_dir,
            active: None,
        };

        Ok(Self {
            log: LogConfig::default(),
            paths,
            child: ChildConfig::default(),
            config_recipe,
            account: AccountConfig::default(),
            session: SessionConfig::default(),
            sources: ConfigSources::default(),
        })
    }

    pub(crate) fn load(cli: &CliOverrides) -> Result<Self, ConfigError> {
        let mut config = Self::defaults()?;
        let explicit = cli.config_file.clone();
        let user_file = user_config_path()?;
        let user = (explicit.is_none() && !is_absent(&user_file)).then(|| user_file.clone());
        let project = if explicit.is_none() {
            find_project_config(std::env::current_dir().map_err(ConfigError::CurrentDir)?)?
        } else {
            None
        };

        if let Some(path) = explicit.as_ref() {
            if !path.is_file() {
                return Err(ConfigError::ExplicitConfigMissing(path.clone()));
            }
            // The user file is not read, so its `retention_days` is unknown.
            config.session.retention_days = None;
            apply_file_config(&mut config, read_user_layer(path)?);
        } else {
            if let Some(path) = user.as_ref() {
                apply_file_config(&mut config, read_user_layer(path)?);
            }
            if let Some(path) = project.as_ref() {
                apply_file_config(&mut config, read_project_layer(path, &user_file)?);
            }
        }

        apply_env_layer(&mut config)?;
        config.config_recipe.active = resolve_active_config_recipe(&config, &cli.values);
        apply_cli_overrides(&mut config, &cli.values);

        config.sources = ConfigSources {
            user: explicit.or(user),
            project,
            env_prefix: "CODEX_SESSION_*",
            cli: format!("{:?}", cli.values),
        };
        Ok(config)
    }
}

pub(crate) fn resolve_home_dir() -> Result<Utf8PathBuf, ConfigError> {
    let Some(base_dirs) = directories::BaseDirs::new() else {
        return Err(ConfigError::NoHomeDir);
    };
    Utf8PathBuf::try_from(base_dirs.home_dir().to_path_buf()).map_err(ConfigError::from)
}

fn read_file_layer(path: &Utf8PathBuf) -> Result<FileConfig, ConfigError> {
    make_sure_readable(path)?;
    Figment::from(figment::providers::Toml::file_exact(path.as_std_path()))
        .extract::<FileConfig>()
        .map_err(|source| map_figment_file_error(path, source))
}

/// Read the user file, or the `--config` file that replaces it.
fn read_user_layer(path: &Utf8PathBuf) -> Result<FileConfig, ConfigError> {
    let layer = read_file_layer(path)?;
    if layer.has_misplaced_retention_days() {
        return Err(ConfigError::MisplacedRetentionDays { path: path.clone() });
    }
    Ok(layer)
}

/// Read a project file. It belongs to a repository, and `retention_days`
/// decides over the conversations of every account, so it cannot set the key.
fn read_project_layer(
    path: &Utf8PathBuf,
    user_file: &Utf8PathBuf,
) -> Result<FileConfig, ConfigError> {
    let err = match read_file_layer(path) {
        Ok(layer)
            if !layer.has_misplaced_retention_days()
                && layer
                    .session
                    .as_ref()
                    .is_none_or(|session| session.retention_days.is_none()) =>
        {
            return Ok(layer);
        }
        Ok(_) | Err(ConfigError::InvalidRetentionDays { .. }) => {
            ConfigError::ProjectRetentionDays {
                path: path.clone(),
                user_file: user_file.clone(),
            }
        }
        Err(err) => err,
    };
    Err(err)
}

/// Fail when `path` is not a regular file that opens. If the file vanishes or
/// fails after this test, figment reports the failed read as an error too.
fn make_sure_readable(path: &Utf8PathBuf) -> Result<(), ConfigError> {
    use std::io::{Error, ErrorKind};

    std::fs::metadata(path)
        .and_then(|metadata| {
            // Not opened, because a named pipe blocks until somebody writes.
            if metadata.is_file() {
                std::fs::File::open(path).map(drop)
            } else {
                Err(Error::other("the path is not a regular file"))
            }
        })
        .map_err(|source| ConfigError::Unreadable {
            path: path.clone(),
            source: if source.kind() == ErrorKind::NotFound {
                Error::new(
                    ErrorKind::NotFound,
                    "a symbolic link on this path points to nothing, or the file vanished",
                )
            } else {
                source
            },
        })
}

fn apply_file_config(config: &mut Config, layer: FileConfig) {
    if let Some(log) = layer.log {
        if let Some(verbose) = log.verbose {
            config.log.verbose = verbose;
        }
        if let Some(mirror_stderr) = log.mirror_stderr {
            config.log.mirror_stderr = mirror_stderr;
        }
        if let Some(format) = log.format {
            config.log.format = format;
        }
        if let Some(stderr_format) = log.stderr_format {
            config.log.stderr_format = Some(stderr_format);
        }
        if let Some(file) = log.file {
            config.log.file = Some(file);
        }
    }

    if let Some(paths) = layer.paths {
        if let Some(runtime_dir) = paths.runtime_dir {
            config.paths.runtime_dir = Some(runtime_dir);
        }
        if let Some(cache_dir) = paths.cache_dir {
            config.paths.cache_dir = cache_dir;
        }
        if let Some(state_dir) = paths.state_dir {
            config.paths.state_dir = state_dir;
        }
    }

    if let Some(child) = layer.child
        && let Some(bin) = child.bin
    {
        config.child.bin = Some(bin);
    }

    if let Some(config_recipe) = layer.config_recipe {
        if let Some(default) = config_recipe.default {
            config.config_recipe.default = Some(default);
        }
        // When a layer sets `config_dir`, derive `recipes_dir`, `configs_dir`,
        // and `profiles_dir` from it unless the same layer also overrides them
        // explicitly. This keeps the documented invariant that pointing
        // `config_dir` at a fresh tree re-roots the whole config-recipe lookup.
        if let Some(config_dir) = config_recipe.config_dir {
            if config_recipe.recipes_dir.is_none() {
                config.config_recipe.recipes_dir = config_dir.join("config-recipes");
            }
            if config_recipe.configs_dir.is_none() {
                config.config_recipe.configs_dir = config_dir.join("configs");
            }
            if config_recipe.profiles_dir.is_none() {
                config.config_recipe.profiles_dir = config_dir.join("profiles");
            }
            config.config_recipe.config_dir = config_dir;
        }
        if let Some(recipes_dir) = config_recipe.recipes_dir {
            config.config_recipe.recipes_dir = recipes_dir;
        }
        if let Some(configs_dir) = config_recipe.configs_dir {
            config.config_recipe.configs_dir = configs_dir;
        }
        if let Some(profiles_dir) = config_recipe.profiles_dir {
            config.config_recipe.profiles_dir = profiles_dir;
        }
    }

    if let Some(session) = layer.session
        && session.retention_days.is_some()
    {
        config.session.retention_days = session.retention_days;
    }

    if let Some(account) = layer.account {
        if let Some(dir) = account.registry_dir {
            config.account.registry_dir = Some(dir);
        }
        if let Some(value) = account.quota_ttl_secs {
            config.account.quota_ttl_secs = value;
        }
        if let Some(value) = account.weekly_floor {
            config.account.weekly_floor = value;
        }
        if let Some(value) = account.five_hour_threshold {
            config.account.five_hour_threshold = value;
        }
        if let Some(value) = account.five_hour_weight {
            config.account.five_hour_weight = value;
        }
    }
}

fn apply_env_layer(config: &mut Config) -> Result<(), ConfigError> {
    for (key, value) in std::env::vars_os() {
        let Some(key) = key.to_str() else { continue };
        if !key.starts_with("CODEX_SESSION_") {
            continue;
        }
        let Some(value) = value.to_str() else {
            continue;
        };
        // Keep env parsing manual here instead of delegating to
        // `figment::providers::Env`: the wrapper now owns a `config-recipe`
        // namespace, and we do not want to engage figment's separate
        // config-recipe-key machinery.
        //
        // Accept both flat (`LOG_VERBOSE`) and double-underscore-nested
        // (`LOG__VERBOSE`) leaf names. The flat form matches user intuition
        // and the bash wrapper's historical contract; the nested form
        // matches the canonical figment convention (cli-design
        // `03-config-precedence.md`). Either works.
        let canonical = key["CODEX_SESSION_".len()..].replace("__", "_");
        match canonical.as_str() {
            "CHILD_BIN" => {
                config.child.bin = Some(Utf8PathBuf::from(value));
            }
            "LOG_FILE" => {
                config.log.file = Some(Utf8PathBuf::from(value));
            }
            // `LOG_DIR` is back-compat with the bash wrapper. Both vars now
            // behave as directory hints because the appender owns the basename.
            "LOG_DIR" if std::env::var_os("CODEX_SESSION_LOG_FILE").is_none() => {
                config.log.file = Some(Utf8PathBuf::from(value));
            }
            "LOG_VERBOSE" => {
                config.log.verbose =
                    parse_env_value::<u8>(key, value).map_err(ConfigError::from)?;
            }
            "LOG_MIRROR_STDERR" => {
                config.log.mirror_stderr =
                    parse_env_value::<bool>(key, value).map_err(ConfigError::from)?;
            }
            "LOG_FORMAT" => {
                config.log.format = parse_log_format(key, value)?;
            }
            "LOG_STDERR_FORMAT" => {
                config.log.stderr_format = Some(parse_log_format(key, value)?);
            }
            "PATHS_CACHE_DIR" => {
                config.paths.cache_dir = Utf8PathBuf::from(value);
            }
            "PATHS_STATE_DIR" => {
                config.paths.state_dir = Utf8PathBuf::from(value);
            }
            "PATHS_RUNTIME_DIR" => {
                config.paths.runtime_dir = Some(Utf8PathBuf::from(value));
            }
            "CONFIG_RECIPE" => {
                config.config_recipe.active = Some(value.to_owned());
            }
            "ACCOUNT_REGISTRY_DIR" => {
                config.account.registry_dir = Some(Utf8PathBuf::from(value));
            }
            "ACCOUNT_QUOTA_TTL_SECS" => {
                config.account.quota_ttl_secs =
                    parse_env_value::<u64>(key, value).map_err(ConfigError::from)?;
            }
            "ACCOUNT_WEEKLY_FLOOR" => {
                config.account.weekly_floor =
                    parse_env_value::<f64>(key, value).map_err(ConfigError::from)?;
            }
            "ACCOUNT_FIVE_HOUR_THRESHOLD" => {
                config.account.five_hour_threshold =
                    parse_env_value::<f64>(key, value).map_err(ConfigError::from)?;
            }
            "ACCOUNT_FIVE_HOUR_WEIGHT" => {
                config.account.five_hour_weight =
                    parse_env_value::<f64>(key, value).map_err(ConfigError::from)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn apply_cli_overrides(config: &mut Config, cli: &CliValueOverrides) {
    if let Some(log) = cli.log.as_ref() {
        if let Some(verbose) = log.verbose {
            config.log.verbose = verbose;
        }
        if let Some(mirror_stderr) = log.mirror_stderr {
            config.log.mirror_stderr = mirror_stderr;
        }
        if let Some(stderr_format) = log.stderr_format {
            config.log.stderr_format = Some(stderr_format);
        }
    }

    if let Some(child) = cli.child.as_ref()
        && let Some(bin) = child.bin.as_ref()
    {
        config.child.bin = Some(bin.clone());
    }

    if let Some(config_recipe) = cli.config_recipe.as_ref() {
        config.config_recipe.active = Some(config_recipe.clone());
    }
}

fn user_config_path() -> Result<Utf8PathBuf, ConfigError> {
    let Some(dirs) = directories::ProjectDirs::from("", "", "codex-session") else {
        return Err(ConfigError::NoXdg);
    };
    Ok(Utf8PathBuf::try_from(
        dirs.config_dir().join("config.toml"),
    )?)
}

/// True only when nothing has the name `path`. A symbolic link that points to
/// nothing, as the file itself or as a folder above it, does not count as
/// absent, and neither does a path that cannot be examined.
fn is_absent(path: &Utf8Path) -> bool {
    for ancestor in path.ancestors() {
        match std::fs::symlink_metadata(ancestor) {
            Ok(_) => return ancestor != path && ancestor.is_dir(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
    }
    true
}

fn find_project_config(start: std::path::PathBuf) -> Result<Option<Utf8PathBuf>, ConfigError> {
    let mut here = start;
    loop {
        let candidate = here.join(".codex-session").join("config.toml");
        // Anything with this name counts, so that a link that points to nothing
        // is an error and not a missing file.
        if std::fs::symlink_metadata(&candidate).is_ok() {
            return Utf8PathBuf::try_from(candidate)
                .map(Some)
                .map_err(Into::into);
        }
        if !here.pop() {
            break;
        }
    }
    Ok(None)
}

fn map_figment_file_error(path: &Utf8PathBuf, source: figment::Error) -> ConfigError {
    match &source.kind {
        figment::error::Kind::UnknownField(key, _) => ConfigError::UnknownKey {
            key: key.clone(),
            path: path.clone(),
        },
        _ if concerns_retention_days(&source) => ConfigError::InvalidRetentionDays {
            path: path.clone(),
            source,
        },
        _ => ConfigError::Parse {
            path: path.clone(),
            source,
        },
    }
}

/// True when the value of `retention_days` caused the error.
fn concerns_retention_days(source: &figment::Error) -> bool {
    const KEY: &str = "retention_days";
    if source.path.iter().any(|segment| segment == KEY) {
        return true;
    }
    // A number that TOML itself cannot hold fails in the parser, which gives
    // no key path. Its message quotes the line, as `2 | retention_days = …`.
    let figment::error::Kind::Message(text) = &source.kind else {
        return false;
    };
    text.contains("to fit in target type")
        && text
            .lines()
            .filter_map(|line| line.split_once(" | "))
            .any(|(_, code)| {
                code.split('#')
                    .next()
                    .is_some_and(|code| code.contains(KEY))
            })
}

fn parse_log_format(key: &str, value: &str) -> Result<LogFormat, ConfigError> {
    match value {
        "json" => Ok(LogFormat::Json),
        "pretty" => Ok(LogFormat::Pretty),
        other => Err(ConfigError::EnvParse {
            key: key.to_owned(),
            value: other.to_owned(),
            expected: "json or pretty",
        }),
    }
}

fn parse_env_value<T>(key: &str, value: &str) -> Result<T, crate::config::error::EnvParseError>
where
    T: std::str::FromStr,
{
    value
        .parse::<T>()
        .map_err(|_| crate::config::error::EnvParseError {
            key: key.to_owned(),
            value: value.to_owned(),
            expected: std::any::type_name::<T>(),
        })
}

fn resolve_active_config_recipe(config: &Config, cli: &CliValueOverrides) -> Option<String> {
    if let Some(config_recipe) = cli.config_recipe.as_ref() {
        return Some(config_recipe.clone());
    }

    if let Some(config_recipe) = config.config_recipe.active.as_ref() {
        return Some(config_recipe.clone());
    }

    if let Some(config_recipe) = config.config_recipe.default.as_ref() {
        return Some(config_recipe.clone());
    }

    config
        .config_recipe
        .recipes_dir
        .join("default.yaml")
        .is_file()
        .then(|| "default".to_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::Config;

    #[test]
    fn account_config_round_trips() {
        let value = "\"work\"";
        let parsed: crate::services::account::AccountId = serde_json::from_str(value).unwrap();
        let encoded = serde_json::to_string(&parsed).unwrap();
        assert_eq!(encoded, value);
    }

    #[test]
    fn account_config_defaults_include_quota_thresholds() {
        let account = super::AccountConfig::default();
        assert_eq!(account.quota_ttl_secs, 30);
        assert!((account.weekly_floor - 10.0).abs() < f64::EPSILON);
        assert!((account.five_hour_threshold - 50.0).abs() < f64::EPSILON);
        assert!((account.five_hour_weight - 0.70).abs() < f64::EPSILON);
    }

    /// `profiles_dir` must use the same `snake_case` spelling as its
    /// `config_dir` / `recipes_dir` / `configs_dir` siblings — Figment
    /// parses `FileConfigRecipeConfig` with `deny_unknown_fields`, so a
    /// rename would silently break the documented override style.
    #[test]
    fn profile_dir_override_uses_snake_case_key() {
        use figment::Figment;
        use figment::providers::{Format, Toml};

        let toml = r#"
[config-recipe]
default = "alt"
profiles_dir = "/tmp/alt-profiles"
"#;
        let parsed: super::FileConfig = Figment::from(Toml::string(toml)).extract().unwrap();
        let recipe = parsed.config_recipe.unwrap();
        assert_eq!(
            recipe.profiles_dir.as_deref().map(camino::Utf8Path::as_str),
            Some("/tmp/alt-profiles"),
        );

        // Apply the layer and confirm the runtime field is overridden.
        let mut config = Config::defaults().unwrap();
        let layer = super::FileConfig {
            config_recipe: Some(super::FileConfigRecipeConfig {
                profiles_dir: Some("/tmp/alt-profiles".into()),
                ..super::FileConfigRecipeConfig::default()
            }),
            ..super::FileConfig::default()
        };
        super::apply_file_config(&mut config, layer);
        assert_eq!(
            config.config_recipe.profiles_dir.as_str(),
            "/tmp/alt-profiles"
        );
    }
}
