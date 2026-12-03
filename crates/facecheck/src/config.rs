//! Configuration read from the environment (and a `.env` file).

use std::fmt;
use std::path::PathBuf;

use serde::Deserialize;
use sqlx::postgres::PgConnectOptions;

/// Minimum length of the admin API key.
pub const MIN_ADMIN_KEY_LEN: usize = 32;

/// A value that never shows up in logs or debug output.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

/// A configuration problem. Names the offending key.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{0} is required")]
    Missing(&'static str),
    #[error("invalid value for {key}: {message}")]
    Invalid { key: &'static str, message: String },
}

fn invalid(key: &'static str, message: impl Into<String>) -> ConfigError {
    ConfigError::Invalid {
        key,
        message: message.into(),
    }
}

/// Raw string values, exactly as found in the environment. Empty means "not set".
#[derive(Debug, Default, Deserialize)]
struct RawConfig {
    db_name: Option<String>,
    db_user: Option<String>,
    db_password: Option<String>,
    db_host: Option<String>,
    db_port: Option<String>,
    api_port: Option<String>,
    admin_api_key: Option<String>,
    face_engine: Option<String>,
    models_dir: Option<String>,
    threshold: Option<String>,
    review_margin: Option<String>,
    largest_face_only: Option<String>,
    workers: Option<String>,
    max_queue: Option<String>,
    max_queue_mb: Option<String>,
    max_image_mb: Option<String>,
    rate_limit_per_minute: Option<String>,
    store_images: Option<String>,
    storage_dir: Option<String>,
    retention_days: Option<String>,
    log_level: Option<String>,
    docs_enabled: Option<String>,
    pair_parallel: Option<String>,
}

/// Database connection settings. The URL is never built, so the password cannot leak into it.
#[derive(Debug, Clone)]
pub struct DbConfig {
    pub name: String,
    pub user: String,
    pub password: Secret,
    pub host: String,
    pub port: u16,
}

impl DbConfig {
    pub fn connect_options(&self) -> PgConnectOptions {
        PgConnectOptions::new()
            .host(&self.host)
            .port(self.port)
            .username(&self.user)
            .password(self.password.expose())
            .database(&self.name)
    }
}

/// Validated application settings.
#[derive(Debug, Clone)]
pub struct Config {
    pub db: DbConfig,
    pub api_port: u16,
    /// `None` disables the admin API.
    pub admin_api_key: Option<Secret>,
    pub models_dir: PathBuf,
    /// `None` means the model default.
    pub threshold: Option<f64>,
    pub review_margin: f64,
    pub largest_face_only: bool,
    pub workers: usize,
    pub max_queue: usize,
    pub max_queue_mb: usize,
    pub max_image_mb: usize,
    /// 0 disables rate limiting.
    pub rate_limit_per_minute: u32,
    pub store_images: bool,
    pub storage_dir: PathBuf,
    pub retention_days: u32,
    pub log_level: String,
    pub docs_enabled: bool,
    pub pair_parallel: bool,
}

fn text(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

fn required(key: &'static str, value: Option<String>) -> Result<String, ConfigError> {
    text(value).ok_or(ConfigError::Missing(key))
}

fn parse<T: std::str::FromStr>(
    key: &'static str,
    value: Option<String>,
) -> Result<Option<T>, ConfigError> {
    match text(value) {
        None => Ok(None),
        Some(v) => v
            .parse()
            .map(Some)
            .map_err(|_| invalid(key, format!("cannot parse '{v}'"))),
    }
}

fn at_least_one<T: std::str::FromStr + PartialOrd + From<u8>>(
    key: &'static str,
    value: Option<String>,
    default: T,
) -> Result<T, ConfigError> {
    let v = parse::<T>(key, value)?.unwrap_or(default);
    if v < T::from(1) {
        return Err(invalid(key, "must be at least 1"));
    }
    Ok(v)
}

fn flag(key: &'static str, value: Option<String>, default: bool) -> Result<bool, ConfigError> {
    match text(value).map(|v| v.to_ascii_lowercase()).as_deref() {
        None => Ok(default),
        Some("true" | "1" | "yes") => Ok(true),
        Some("false" | "0" | "no") => Ok(false),
        Some(other) => Err(invalid(
            key,
            format!("expected true or false, got '{other}'"),
        )),
    }
}

impl Config {
    /// Loads `.env` (if present) and the process environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        let _ = dotenvy::dotenv();
        Self::from_pairs(std::env::vars())
    }

    /// Builds the configuration from `(KEY, value)` pairs.
    pub fn from_pairs(
        pairs: impl IntoIterator<Item = (String, String)>,
    ) -> Result<Self, ConfigError> {
        let raw: RawConfig =
            envy::from_iter(pairs).map_err(|e| invalid("environment", e.to_string()))?;
        Self::from_raw(raw)
    }

    fn from_raw(raw: RawConfig) -> Result<Self, ConfigError> {
        let db = DbConfig {
            name: required("DB_NAME", raw.db_name)?,
            user: required("DB_USER", raw.db_user)?,
            password: Secret(required("DB_PASSWORD", raw.db_password)?),
            host: required("DB_HOST", raw.db_host)?,
            port: parse("DB_PORT", raw.db_port)?.ok_or(ConfigError::Missing("DB_PORT"))?,
        };
        let api_port = parse("API_PORT", raw.api_port)?.ok_or(ConfigError::Missing("API_PORT"))?;

        let admin_api_key = text(raw.admin_api_key);
        if let Some(key) = &admin_api_key
            && key.chars().count() < MIN_ADMIN_KEY_LEN
        {
            return Err(invalid(
                "ADMIN_API_KEY",
                format!("must be at least {MIN_ADMIN_KEY_LEN} characters"),
            ));
        }

        if let Some(engine) = text(raw.face_engine)
            && engine != "sface"
        {
            return Err(invalid("FACE_ENGINE", "only 'sface' is supported"));
        }

        let threshold = parse::<f64>("THRESHOLD", raw.threshold)?;
        if let Some(t) = threshold
            && !(0.0..=1.0).contains(&t)
        {
            return Err(invalid("THRESHOLD", "must be between 0 and 1"));
        }
        let review_margin = parse::<f64>("REVIEW_MARGIN", raw.review_margin)?.unwrap_or(0.07);
        if !(0.0..=1.0).contains(&review_margin) {
            return Err(invalid("REVIEW_MARGIN", "must be between 0 and 1"));
        }

        let default_workers = std::thread::available_parallelism().map_or(1, |n| n.get());
        let log_level = text(raw.log_level).unwrap_or_else(|| "INFO".into());
        if !matches!(
            log_level.to_ascii_uppercase().as_str(),
            "TRACE" | "DEBUG" | "INFO" | "WARN" | "ERROR"
        ) {
            return Err(invalid(
                "LOG_LEVEL",
                "expected TRACE, DEBUG, INFO, WARN or ERROR",
            ));
        }

        Ok(Self {
            db,
            api_port,
            admin_api_key: admin_api_key.map(Secret),
            models_dir: text(raw.models_dir).map_or_else(|| "models".into(), PathBuf::from),
            threshold,
            review_margin,
            largest_face_only: flag("LARGEST_FACE_ONLY", raw.largest_face_only, false)?,
            workers: at_least_one("WORKERS", raw.workers, default_workers)?,
            max_queue: at_least_one("MAX_QUEUE", raw.max_queue, 200)?,
            max_queue_mb: at_least_one("MAX_QUEUE_MB", raw.max_queue_mb, 256)?,
            max_image_mb: at_least_one("MAX_IMAGE_MB", raw.max_image_mb, 5)?,
            rate_limit_per_minute: parse("RATE_LIMIT_PER_MINUTE", raw.rate_limit_per_minute)?
                .unwrap_or(600),
            store_images: flag("STORE_IMAGES", raw.store_images, false)?,
            storage_dir: text(raw.storage_dir).map_or_else(|| "data/images".into(), PathBuf::from),
            retention_days: at_least_one("RETENTION_DAYS", raw.retention_days, 30)?,
            log_level: log_level.to_ascii_uppercase(),
            docs_enabled: flag("DOCS_ENABLED", raw.docs_enabled, true)?,
            pair_parallel: flag("PAIR_PARALLEL", raw.pair_parallel, false)?,
        })
    }

    /// Largest accepted request body: five images plus a megabyte for the rest.
    pub fn max_body_bytes(&self) -> usize {
        self.max_image_mb * 5 * 1024 * 1024 + 1024 * 1024
    }

    /// Largest accepted single image, in bytes.
    pub fn max_image_bytes(&self) -> usize {
        self.max_image_mb * 1024 * 1024
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Placeholder that is a valid port number but not a real one.
    const MAX_PORT: &str = "65535";

    fn base() -> Vec<(String, String)> {
        [
            ("DB_NAME", "db"),
            ("DB_USER", "user"),
            ("DB_PASSWORD", "pw"),
            ("DB_HOST", "localhost"),
            ("DB_PORT", MAX_PORT),
            ("API_PORT", MAX_PORT),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
    }

    fn with(extra: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut pairs = base();
        pairs.retain(|(k, _)| !extra.iter().any(|(ek, _)| ek == k));
        pairs.extend(
            extra
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
        );
        pairs
    }

    fn error_text(pairs: Vec<(String, String)>) -> String {
        Config::from_pairs(pairs)
            .expect_err("must fail")
            .to_string()
    }

    #[test]
    fn defaults() {
        let c = Config::from_pairs(base()).unwrap();
        assert_eq!(c.max_image_mb, 5);
        assert_eq!(c.max_queue, 200);
        assert_eq!(c.max_queue_mb, 256);
        assert_eq!(c.rate_limit_per_minute, 600);
        assert_eq!(c.retention_days, 30);
        assert_eq!(c.review_margin, 0.07);
        assert_eq!(c.log_level, "INFO");
        assert_eq!(c.models_dir, PathBuf::from("models"));
        assert!(c.threshold.is_none() && c.admin_api_key.is_none());
        assert!(c.docs_enabled && !c.store_images && !c.pair_parallel);
        assert!(c.workers >= 1);
        assert_eq!(c.max_body_bytes(), 26 * 1024 * 1024);
    }

    #[test]
    fn empty_values_mean_unset() {
        let c = Config::from_pairs(with(&[
            ("THRESHOLD", ""),
            ("MAX_QUEUE", " "),
            ("ADMIN_API_KEY", ""),
        ]))
        .unwrap();
        assert!(c.threshold.is_none());
        assert_eq!(c.max_queue, 200);
        assert!(c.admin_api_key.is_none());
    }

    #[test]
    fn required_keys_are_named() {
        for key in [
            "DB_NAME",
            "DB_USER",
            "DB_PASSWORD",
            "DB_HOST",
            "DB_PORT",
            "API_PORT",
        ] {
            let mut pairs = base();
            pairs.retain(|(k, _)| k != key);
            assert_eq!(error_text(pairs), format!("{key} is required"));
        }
    }

    #[test]
    fn invalid_values_name_the_key() {
        assert!(error_text(with(&[("DB_PORT", "abc")])).contains("DB_PORT"));
        assert!(error_text(with(&[("WORKERS", "0")])).contains("WORKERS"));
        assert!(error_text(with(&[("MAX_QUEUE", "-1")])).contains("MAX_QUEUE"));
        assert!(error_text(with(&[("MAX_IMAGE_MB", "0")])).contains("MAX_IMAGE_MB"));
        assert!(error_text(with(&[("THRESHOLD", "2")])).contains("THRESHOLD"));
        assert!(error_text(with(&[("DOCS_ENABLED", "maybe")])).contains("DOCS_ENABLED"));
        assert!(error_text(with(&[("LOG_LEVEL", "loud")])).contains("LOG_LEVEL"));
        assert!(error_text(with(&[("FACE_ENGINE", "other")])).contains("FACE_ENGINE"));
    }

    #[test]
    fn short_admin_key_is_rejected() {
        let err = error_text(with(&[("ADMIN_API_KEY", "too-short")]));
        assert!(err.contains("ADMIN_API_KEY") && err.contains("32"), "{err}");
        let long = "a".repeat(32);
        assert!(Config::from_pairs(with(&[("ADMIN_API_KEY", long.as_str())])).is_ok());
    }

    #[test]
    fn secrets_are_not_printed() {
        let long = "k".repeat(40);
        let c = Config::from_pairs(with(&[
            ("ADMIN_API_KEY", long.as_str()),
            ("DB_PASSWORD", "hunter2"),
        ]))
        .unwrap();
        let shown = format!("{c:?}");
        assert!(
            !shown.contains("hunter2") && !shown.contains(&long),
            "{shown}"
        );
    }
}
