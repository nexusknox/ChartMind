//! Application configuration, read from environment variables.
//!
//! `main` loads a `.env` file into the environment first (via `dotenvy`),
//! then calls [`Config::from_env`]. Every problem is collected and reported
//! together so a misconfigured `.env` can be fixed in one go.

use std::fmt;
use std::path::PathBuf;

use url::Url;

/// Upload size limits accepted for `MAX_UPLOAD_SIZE_MB`.
const MIN_UPLOAD_MB: u64 = 1;
/// Allowed range for `AI_DAILY_LIMIT`.
const AI_LIMIT_RANGE: std::ops::RangeInclusive<u32> = 1..=10_000;
/// Default for `AI_DAILY_LIMIT`.
pub const DEFAULT_AI_DAILY_LIMIT: u32 = 50;
const MAX_UPLOAD_MB: u64 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppEnv {
    Development,
    Production,
}

impl AppEnv {
    pub fn as_str(self) -> &'static str {
        match self {
            AppEnv::Development => "development",
            AppEnv::Production => "production",
        }
    }
}

/// A secret value (such as an API key) that never appears in logs.
///
/// The derived `Debug` would print the contents, so `Debug` is implemented
/// by hand to print a placeholder instead. Reading the value requires an
/// explicit call to [`Secret::expose`], which makes every use easy to find.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub app_env: AppEnv,
    pub host: String,
    pub port: u16,
    /// SQLx connection URL, e.g. `sqlite://chartmind.db`.
    pub database_url: String,
    /// Needed for AI chart analysis. Optional so the rest of the
    /// application (accounts, uploads, later market data) can run without an
    /// OpenAI account; the upload page explains when analysis is unavailable.
    pub openai_api_key: Option<Secret>,
    pub openai_model: String,
    /// Base URL of the OpenAI API, e.g. `https://api.openai.com/v1`. Plain
    /// `http` is only accepted for a local server, such as a test double.
    pub openai_base_url: Url,
    /// Binance public market data REST API. Plain `http` is only accepted
    /// for a local server, such as a test double.
    pub binance_rest_url: Url,
    /// Binance public WebSocket API (raw stream endpoint, ending in `/ws`).
    /// Plain `ws` is only accepted for a local server.
    pub binance_ws_url: Url,
    /// Whether to keep a WebSocket connection to Binance for live candle
    /// updates. When off, market pages use REST data only.
    pub binance_live_updates: bool,
    pub max_upload_size_mb: u64,
    /// OpenAI requests (chart analyses and questions) each user may make in
    /// any 24 hours. Every request is a paid API call.
    pub ai_daily_limit: u32,
    /// Directory where uploaded chart images are stored. It is never served
    /// directly; images are sent by a handler that checks ownership.
    pub upload_dir: PathBuf,
}

/// All configuration problems found, one per line.
#[derive(Debug, thiserror::Error)]
#[error("invalid configuration:\n  - {}", .problems.join("\n  - "))]
pub struct ConfigError {
    pub problems: Vec<String>,
}

impl Config {
    /// Reads configuration from the process environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Builds a config from any key/value lookup.
    ///
    /// Tests pass a closure over a map instead of mutating the real process
    /// environment, which is `unsafe` in Rust 2024 because other threads
    /// may be reading it at the same time.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let mut problems = Vec::new();
        let get = |key: &str| {
            lookup(key)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let mut required = |key: &str| {
            let value = get(key);
            if value.is_none() {
                problems.push(format!("{key} is required (see .env.example)"));
            }
            value
        };

        let host = required("APP_HOST");
        let port_raw = required("APP_PORT");
        let database_url = required("DATABASE_URL");

        let app_env = match get("APP_ENV").as_deref() {
            None | Some("development") => AppEnv::Development,
            Some("production") => AppEnv::Production,
            Some(other) => {
                problems.push(format!(
                    "APP_ENV must be \"development\" or \"production\", got {other:?}"
                ));
                AppEnv::Development
            }
        };

        let port = port_raw.and_then(|raw| match raw.parse::<u16>() {
            Ok(p) if p != 0 => Some(p),
            _ => {
                problems.push(format!(
                    "APP_PORT must be a number between 1 and 65535, got {raw:?}"
                ));
                None
            }
        });

        // A "let chain" (Rust 2024): the condition only runs if the pattern matches.
        if let Some(url) = &database_url
            && !url.starts_with("sqlite:")
        {
            problems.push(format!(
                "DATABASE_URL must be a SQLite URL such as sqlite://chartmind.db, got {url:?}"
            ));
        }

        let binance_rest_url = parse_secure_url(
            &mut problems,
            "BINANCE_REST_URL",
            get("BINANCE_REST_URL"),
            "https://api.binance.com",
            ("https", "http"),
        );
        let binance_ws_url = parse_secure_url(
            &mut problems,
            "BINANCE_WS_URL",
            get("BINANCE_WS_URL"),
            "wss://stream.binance.com:9443/ws",
            ("wss", "ws"),
        );
        let binance_live_updates = match get("BINANCE_LIVE_UPDATES").as_deref() {
            None | Some("true") => true,
            Some("false") => false,
            Some(other) => {
                problems.push(format!(
                    "BINANCE_LIVE_UPDATES must be \"true\" or \"false\", got {other:?}"
                ));
                true
            }
        };

        let openai_base_url = parse_secure_url(
            &mut problems,
            "OPENAI_BASE_URL",
            get("OPENAI_BASE_URL"),
            "https://api.openai.com/v1",
            ("https", "http"),
        );

        let max_upload_size_mb = match get("MAX_UPLOAD_SIZE_MB") {
            None => 10,
            Some(raw) => match raw.parse::<u64>() {
                Ok(mb) if (MIN_UPLOAD_MB..=MAX_UPLOAD_MB).contains(&mb) => mb,
                _ => {
                    problems.push(format!(
                        "MAX_UPLOAD_SIZE_MB must be a whole number from {MIN_UPLOAD_MB} to {MAX_UPLOAD_MB}, got {raw:?}"
                    ));
                    10
                }
            },
        };

        let ai_daily_limit = match get("AI_DAILY_LIMIT") {
            None => DEFAULT_AI_DAILY_LIMIT,
            Some(raw) => match raw.parse::<u32>() {
                Ok(n) if AI_LIMIT_RANGE.contains(&n) => n,
                _ => {
                    problems.push(format!(
                        "AI_DAILY_LIMIT must be a whole number from {} to {}, got {raw:?}",
                        AI_LIMIT_RANGE.start(),
                        AI_LIMIT_RANGE.end()
                    ));
                    DEFAULT_AI_DAILY_LIMIT
                }
            },
        };

        // `match` on a tuple of Options: only when every required value is
        // present (and no problems were found) do we build the Config.
        match (
            host,
            port,
            database_url,
            binance_rest_url,
            binance_ws_url,
            openai_base_url,
        ) {
            (
                Some(host),
                Some(port),
                Some(database_url),
                Some(rest),
                Some(ws),
                Some(openai_url),
            ) if problems.is_empty() => Ok(Config {
                app_env,
                host,
                port,
                database_url,
                openai_api_key: get("OPENAI_API_KEY").map(Secret),
                openai_model: get("OPENAI_MODEL").unwrap_or_else(|| "gpt-4.1-mini".into()),
                openai_base_url: openai_url,
                binance_rest_url: rest,
                binance_ws_url: ws,
                binance_live_updates,
                max_upload_size_mb,
                ai_daily_limit,
                upload_dir: PathBuf::from(get("UPLOAD_DIR").unwrap_or_else(|| "uploads".into())),
            }),
            _ => Err(ConfigError { problems }),
        }
    }

    /// `host:port` for display in logs.
    pub fn listen_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// The upload limit in bytes.
    pub fn max_upload_bytes(&self) -> usize {
        (self.max_upload_size_mb * 1024 * 1024) as usize
    }

    /// Production deployments are expected to run behind HTTPS, so cookies
    /// are marked `Secure` there.
    pub fn is_production(&self) -> bool {
        self.app_env == AppEnv::Production
    }
}

fn parse_url(
    problems: &mut Vec<String>,
    key: &str,
    value: Option<String>,
    default: &str,
    schemes: &[&str],
) -> Option<Url> {
    let raw = value.unwrap_or_else(|| default.to_owned());
    match Url::parse(&raw) {
        Ok(url) if schemes.contains(&url.scheme()) => Some(url),
        _ => {
            problems.push(format!(
                "{key} must be a {} URL, got {raw:?}",
                schemes.join("/")
            ));
            None
        }
    }
}

/// Parses a URL that must use the secure scheme, except that the plain
/// scheme is allowed for a server on this machine (a local test double).
fn parse_secure_url(
    problems: &mut Vec<String>,
    key: &str,
    value: Option<String>,
    default: &str,
    (secure, plain): (&str, &str),
) -> Option<Url> {
    let url = parse_url(problems, key, value, default, &[secure, plain])?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if url.scheme() == plain && !local {
        problems.push(format!(
            "{key} must use {secure} ({plain} is only allowed for localhost), got \"{url}\""
        ));
        return None;
    }
    Some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    const MINIMAL: &[(&str, &str)] = &[
        ("APP_HOST", "127.0.0.1"),
        ("APP_PORT", "3000"),
        ("DATABASE_URL", "sqlite://chartmind.db"),
    ];

    fn config_from(pairs: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let map: HashMap<&str, &str> = pairs.iter().copied().collect();
        Config::from_lookup(|key| map.get(key).map(|v| v.to_string()))
    }

    fn with(extra: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
        let mut pairs = MINIMAL.to_vec();
        pairs.extend_from_slice(extra);
        pairs
    }

    #[test]
    fn minimal_config_uses_defaults() {
        let cfg = config_from(MINIMAL).unwrap();
        assert_eq!(cfg.app_env, AppEnv::Development);
        assert_eq!(cfg.listen_addr(), "127.0.0.1:3000");
        assert_eq!(cfg.openai_model, "gpt-4.1-mini");
        assert!(cfg.openai_api_key.is_none());
        assert_eq!(cfg.binance_rest_url.as_str(), "https://api.binance.com/");
        assert_eq!(cfg.binance_ws_url.scheme(), "wss");
        assert_eq!(cfg.max_upload_size_mb, 10);
        assert_eq!(cfg.ai_daily_limit, DEFAULT_AI_DAILY_LIMIT);
        assert_eq!(cfg.max_upload_bytes(), 10 * 1024 * 1024);
        assert_eq!(cfg.openai_base_url.as_str(), "https://api.openai.com/v1");
        assert_eq!(cfg.upload_dir, PathBuf::from("uploads"));
    }

    #[test]
    fn openai_base_url_allows_http_only_for_localhost() {
        let cfg = config_from(&with(&[("OPENAI_BASE_URL", "http://127.0.0.1:9999/v1")])).unwrap();
        assert_eq!(cfg.openai_base_url.port(), Some(9999));
        let err =
            config_from(&with(&[("OPENAI_BASE_URL", "http://api.openai.com/v1")])).unwrap_err();
        assert!(err.to_string().contains("OPENAI_BASE_URL"), "{err}");
    }

    #[test]
    fn binance_urls_allow_plain_schemes_only_for_localhost() {
        let cfg = config_from(&with(&[
            ("BINANCE_REST_URL", "http://127.0.0.1:9000"),
            ("BINANCE_WS_URL", "ws://localhost:9001/ws"),
            ("BINANCE_LIVE_UPDATES", "false"),
        ]))
        .unwrap();
        assert_eq!(cfg.binance_rest_url.port(), Some(9000));
        assert_eq!(cfg.binance_ws_url.scheme(), "ws");
        assert!(!cfg.binance_live_updates);
        assert!(config_from(MINIMAL).unwrap().binance_live_updates);
    }

    #[test]
    fn example_file_values_are_valid() {
        let cfg = config_from(&with(&[
            ("APP_ENV", "production"),
            ("OPENAI_API_KEY", "sk-test"),
            ("OPENAI_MODEL", "gpt-4.1"),
            ("BINANCE_REST_URL", "https://api.binance.com"),
            ("BINANCE_WS_URL", "wss://stream.binance.com:9443/ws"),
            ("MAX_UPLOAD_SIZE_MB", "25"),
            ("AI_DAILY_LIMIT", "50"),
        ]))
        .unwrap();
        assert_eq!(cfg.app_env, AppEnv::Production);
        assert_eq!(cfg.openai_api_key.unwrap().expose(), "sk-test");
        assert_eq!(cfg.max_upload_size_mb, 25);
    }

    #[test]
    fn reports_all_missing_required_values() {
        let err = config_from(&[]).unwrap_err();
        assert_eq!(err.problems.len(), 3, "{err}");
        let text = err.to_string();
        for key in ["APP_HOST", "APP_PORT", "DATABASE_URL"] {
            assert!(text.contains(key), "missing {key} in: {text}");
        }
    }

    #[test]
    fn blank_values_count_as_missing() {
        let err = config_from(&[
            ("APP_HOST", "  "),
            ("APP_PORT", "3000"),
            ("DATABASE_URL", "sqlite://x.db"),
        ])
        .unwrap_err();
        assert!(err.to_string().contains("APP_HOST is required"));
    }

    #[test]
    fn rejects_invalid_values() {
        let cases: &[(&str, &str)] = &[
            ("APP_ENV", "staging"),
            ("APP_PORT", "0"),
            ("APP_PORT", "http"),
            ("DATABASE_URL", "postgres://localhost/db"),
            ("BINANCE_REST_URL", "not a url"),
            ("BINANCE_REST_URL", "http://api.binance.com"),
            ("BINANCE_WS_URL", "https://stream.binance.com"),
            ("BINANCE_WS_URL", "ws://stream.binance.com:9443/ws"),
            ("BINANCE_LIVE_UPDATES", "yes"),
            ("MAX_UPLOAD_SIZE_MB", "0"),
            ("MAX_UPLOAD_SIZE_MB", "51"),
            ("MAX_UPLOAD_SIZE_MB", "ten"),
            ("AI_DAILY_LIMIT", "0"),
            ("AI_DAILY_LIMIT", "10001"),
            ("AI_DAILY_LIMIT", "lots"),
            ("OPENAI_BASE_URL", "ftp://api.openai.com"),
        ];
        for &(key, value) in cases {
            let mut pairs: Vec<(&str, &str)> =
                MINIMAL.iter().copied().filter(|(k, _)| *k != key).collect();
            pairs.push((key, value));
            let err = config_from(&pairs).expect_err(&format!("{key}={value} should be rejected"));
            assert!(err.to_string().contains(key), "{err}");
        }
    }

    #[test]
    fn api_key_is_redacted_in_debug_output() {
        let cfg = config_from(&with(&[("OPENAI_API_KEY", "sk-super-secret")])).unwrap();
        let debug = format!("{cfg:?}");
        assert!(!debug.contains("sk-super-secret"), "{debug}");
        assert!(debug.contains("[redacted]"));
    }
}
