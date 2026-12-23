use std::fmt;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub mod backends;

pub const DEFAULT_LIMIT: usize = 20;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("{0}")]
    Api(String),

    #[error("{0}")]
    Usage(String),

    #[error("{0}")]
    Config(String),

    #[error("{0}")]
    Auth(String),

    #[error("{0}")]
    NotFound(String),
}

impl Error {
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Api(_) => 1,
            Self::Usage(_) => 2,
            Self::Config(_) | Self::Auth(_) => 3,
            Self::NotFound(_) => 4,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    pub url: String,
    pub token: String,
    pub default_limit: usize,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("url", &self.url)
            .field("token", &"<redacted>")
            .field("default_limit", &self.default_limit)
            .finish()
    }
}

#[derive(Debug, Default, Deserialize)]
struct FileConfig {
    url: Option<String>,
    token: Option<String>,
    default_limit: Option<usize>,
}

impl Config {
    pub fn load() -> Result<Self> {
        let file_cfg = match Self::config_path() {
            Some(path) if path.exists() => Self::read_file(&path)?,
            _ => FileConfig::default(),
        };

        let env_url = std::env::var("MAIL_CLI_URL").ok();
        let env_token = std::env::var("MAIL_CLI_TOKEN").ok();

        Self::from_sources(env_url, env_token, file_cfg)
    }

    pub fn config_path() -> Option<PathBuf> {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("mail-cli").join("config.toml"));
        }
        std::env::var("HOME")
            .ok()
            .filter(|h| !h.is_empty())
            .map(|h| {
                PathBuf::from(h)
                    .join(".config")
                    .join("mail-cli")
                    .join("config.toml")
            })
    }

    fn read_file(path: &PathBuf) -> Result<FileConfig> {
        let raw = fs::read_to_string(path).map_err(|err| {
            Error::Config(format!("failed to read {}: {err}", path.display()))
        })?;
        toml::from_str(&raw).map_err(|_| {
            // Avoid echoing TOML contents, which may contain secrets.
            Error::Config(format!("failed to parse {}", path.display()))
        })
    }

    fn from_sources(
        env_url: Option<String>,
        env_token: Option<String>,
        file_cfg: FileConfig,
    ) -> Result<Self> {
        let url = env_url
            .filter(|s| !s.is_empty())
            .or_else(|| file_cfg.url.filter(|s| !s.is_empty()))
            .ok_or_else(|| {
                Error::Config(
                    "missing server URL: set MAIL_CLI_URL or configure `url` in config.toml"
                        .to_string(),
                )
            })?;

        let token = env_token
            .filter(|s| !s.is_empty())
            .or_else(|| file_cfg.token.filter(|s| !s.is_empty()))
            .ok_or_else(|| {
                Error::Config(
                    "missing bearer token: set MAIL_CLI_TOKEN or configure `token` in config.toml"
                        .to_string(),
                )
            })?;

        let default_limit = file_cfg.default_limit.unwrap_or(DEFAULT_LIMIT);
        if default_limit == 0 {
            return Err(Error::Config(
                "`default_limit` in config.toml must be greater than 0".to_string(),
            ));
        }

        Ok(Self {
            url,
            token,
            default_limit,
        })
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mailbox {
    pub id: String,
    pub name: String,
    pub role: Option<String>,
    pub unread: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct EmailAddress {
    pub name: Option<String>,
    pub email: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MailSummary {
    pub id: String,
    pub thread_id: String,
    pub mailbox_ids: Vec<String>,
    pub subject: String,
    pub from: Vec<EmailAddress>,
    pub received_at: String,
    pub keywords: Vec<String>,
    pub preview: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mail {
    pub id: String,
    pub thread_id: String,
    pub mailbox_ids: Vec<String>,
    pub subject: String,
    pub from: Vec<EmailAddress>,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub received_at: String,
    pub keywords: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_html: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReadMode {
    #[default]
    Text,
    Html,
    Raw,
}

#[derive(Debug, Clone)]
pub struct SearchQuery {
    pub text: Option<String>,
    pub sender: Option<String>,
    pub subject: Option<String>,
    pub mailbox: Option<String>,
    pub unread: bool,
    pub limit: usize,
}

#[derive(Debug, Clone)]
pub struct FlagAction {
    pub flag: String,
    pub remove: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlagFailure {
    pub id: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlagResult {
    pub updated: Vec<String>,
    pub failed: Vec<FlagFailure>,
}

pub trait MailBackend {
    fn mailboxes(&self) -> Result<Vec<Mailbox>>;

    fn list(&self, mailbox: Option<&str>, limit: usize, unread: bool) -> Result<Vec<MailSummary>>;

    fn read(&self, id: &str, mode: ReadMode) -> Result<Mail>;

    fn search(&self, query: &SearchQuery) -> Result<Vec<MailSummary>>;

    fn flag(&self, action: &FlagAction, ids: &[String]) -> Result<FlagResult>;
}
