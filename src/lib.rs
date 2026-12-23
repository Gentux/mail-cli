use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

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
            Some(path) if path.exists() => {
                let cfg = Self::read_file(&path)?;
                if cfg.token.as_deref().is_some_and(|t| !t.is_empty())
                    && let Some(warning) = Self::permission_warning(&path)
                {
                    eprintln!("warning: {warning}");
                }
                cfg
            }
            _ => FileConfig::default(),
        };

        let env_url = std::env::var("MAIL_CLI_URL").ok();
        let env_token = std::env::var("MAIL_CLI_TOKEN").ok();

        Self::from_sources(env_url, env_token, file_cfg)
    }

    #[cfg(unix)]
    fn permission_warning(path: &Path) -> Option<String> {
        use std::os::unix::fs::PermissionsExt;

        let mode = fs::metadata(path).ok()?.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            Some(format!(
                "{} has overly permissive mode {mode:04o}; run `chmod 600 {}` to protect your token",
                path.display(),
                path.display()
            ))
        } else {
            None
        }
    }

    #[cfg(not(unix))]
    fn permission_warning(_path: &Path) -> Option<String> {
        None
    }

    pub fn config_path() -> Option<PathBuf> {
        let xdg = std::env::var("XDG_CONFIG_HOME").ok();
        let home = std::env::var("HOME").ok();
        Self::config_path_from(xdg.as_deref(), home.as_deref())
    }

    fn config_path_from(xdg: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
        if let Some(xdg) = xdg.filter(|s| !s.is_empty()) {
            return Some(PathBuf::from(xdg).join("mail-cli").join("config.toml"));
        }
        home.filter(|h| !h.is_empty()).map(|h| {
            PathBuf::from(h)
                .join(".config")
                .join("mail-cli")
                .join("config.toml")
        })
    }

    fn read_file(path: &Path) -> Result<FileConfig> {
        let raw = fs::read_to_string(path)
            .map_err(|err| Error::Config(format!("failed to read {}: {err}", path.display())))?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_overrides_file_config_field_by_field() {
        let file = FileConfig {
            url: Some("https://file.example/jmap/session".into()),
            token: Some("file-token".into()),
            default_limit: Some(50),
        };

        let cfg = Config::from_sources(Some("https://env.example/jmap/session".into()), None, file)
            .expect("config");

        assert_eq!(cfg.url, "https://env.example/jmap/session");
        assert_eq!(cfg.token, "file-token");
        assert_eq!(cfg.default_limit, 50);
    }

    #[test]
    fn empty_env_vars_fall_back_to_file_config() {
        let file = FileConfig {
            url: Some("https://file.example/jmap/session".into()),
            token: Some("file-token".into()),
            default_limit: None,
        };

        let cfg =
            Config::from_sources(Some(String::new()), Some(String::new()), file).expect("config");

        assert_eq!(cfg.url, "https://file.example/jmap/session");
        assert_eq!(cfg.token, "file-token");
        assert_eq!(cfg.default_limit, DEFAULT_LIMIT);
    }

    #[test]
    fn missing_url_or_token_returns_config_error() {
        let no_url = Config::from_sources(None, Some("tok".into()), FileConfig::default())
            .expect_err("missing url");
        assert_eq!(no_url.exit_code(), 3);

        let no_token = Config::from_sources(
            Some("https://example.test/jmap/session".into()),
            None,
            FileConfig::default(),
        )
        .expect_err("missing token");
        assert_eq!(no_token.exit_code(), 3);
    }

    #[test]
    fn zero_default_limit_is_rejected() {
        let file = FileConfig {
            url: Some("https://file.example/jmap/session".into()),
            token: Some("file-token".into()),
            default_limit: Some(0),
        };

        let err = Config::from_sources(None, None, file).expect_err("zero limit");
        assert_eq!(err.exit_code(), 3);
    }

    #[test]
    fn debug_redacts_token() {
        let cfg = Config {
            url: "https://example.test/jmap/session".into(),
            token: "super-secret-value".into(),
            default_limit: DEFAULT_LIMIT,
        };

        let rendered = format!("{cfg:?}");
        assert!(rendered.contains("<redacted>"));
        assert!(!rendered.contains("super-secret-value"));
    }

    #[test]
    fn config_path_prefers_xdg_over_home() {
        assert_eq!(
            Config::config_path_from(Some("/custom/xdg"), Some("/home/user")),
            Some(PathBuf::from("/custom/xdg/mail-cli/config.toml"))
        );
        assert_eq!(
            Config::config_path_from(Some(""), Some("/home/user")),
            Some(PathBuf::from("/home/user/.config/mail-cli/config.toml"))
        );
        assert_eq!(
            Config::config_path_from(None, Some("/home/user")),
            Some(PathBuf::from("/home/user/.config/mail-cli/config.toml"))
        );
        assert_eq!(Config::config_path_from(None, None), None);
    }

    #[test]
    fn invalid_toml_error_does_not_leak_file_contents() {
        let path = std::env::temp_dir().join(format!(
            "mail-cli-invalid-config-{}.toml",
            std::process::id()
        ));
        fs::write(&path, "token = \"super-secret-token\"\nnot valid toml = [").expect("write");

        let err = Config::read_file(&path).expect_err("expected parse error");
        let _ = fs::remove_file(&path);

        assert_eq!(err.exit_code(), 3);
        assert!(!err.to_string().contains("super-secret-token"));
    }

    #[cfg(unix)]
    #[test]
    fn permission_warning_flags_group_or_world_accessible_config() {
        use std::os::unix::fs::PermissionsExt;

        let path =
            std::env::temp_dir().join(format!("mail-cli-perms-config-{}.toml", std::process::id()));
        fs::write(&path, "token = \"tok\"\n").expect("write");

        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod 644");
        let warning = Config::permission_warning(&path);
        assert!(warning.is_some());
        assert!(warning.unwrap().contains("chmod 600"));

        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod 600");
        assert!(Config::permission_warning(&path).is_none());

        let _ = fs::remove_file(&path);
    }
}
