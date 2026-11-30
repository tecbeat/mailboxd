//
// Copyright (c) 2025-2026 rustmailer.com (https://rustmailer.com)
// Copyright (c) 2026 tecbeat
//
// This file is part of mailboxd, a fork of the Bichon email archiving
// project. Modifications by tecbeat, 2026.
//
// This program is free software: you can redistribute it and/or modify
// it under the terms of the GNU Affero General Public License as published by
// the Free Software Foundation, either version 3 of the License, or
// (at your option) any later version.
//
// This program is distributed in the hope that it will be useful,
// but WITHOUT ANY WARRANTY; without even the implied warranty of
// MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
// GNU Affero General Public License for more details.
//
// You should have received a copy of the GNU Affero General Public License
// along with this program.  If not, see <http://www.gnu.org/licenses/>.

use crate::settings::io::check_dir_read_write;
use clap::{builder::ValueParser, Parser, ValueEnum};
use std::{collections::HashSet, env, fmt, path::PathBuf, sync::LazyLock};

pub static SETTINGS: LazyLock<Settings> = LazyLock::new(Settings::init);

#[derive(Debug, Parser)]
#[clap(
    name = "mailboxd",
    about = "A self-hosted email synchronization and backup tool built in Rust",
    version = crate::mailboxd_version!()
)]
pub struct Settings {
    /// mailboxd log level (default: "info")
    #[clap(
        long,
        default_value = "info",
        env,
        help = "Set the log level for mailboxd"
    )]
    pub mailboxd_log_level: String,

    /// mailboxd HTTP port (default: 15630)
    #[clap(
        long,
        default_value = "15630",
        env,
        help = "Set the HTTP port for mailboxd"
    )]
    pub mailboxd_http_port: i32,

    /// The IP address that the node binds to, in IPv4 or IPv6 format (e.g., 192.168.1.1 or ::1).
    #[clap(
        long,
        env,
        default_value = "0.0.0.0",
        help = "The IP address that the node binds to, in IPv4 or IPv6 format (e.g., 192.168.1.1 or ::1).",
        value_parser = ValueParser::new(|s: &str| {
            // Ensure the input is a valid IPv4 or IPv6 address
            if s.parse::<std::net::Ipv4Addr>().is_err() && s.parse::<std::net::Ipv6Addr>().is_err() {
                return Err("The bind IP address must be a valid IPv4 or IPv6 address.".to_string());
            }

            // If the address is valid, return it
            Ok(s.to_string())
        })
    )]
    pub mailboxd_bind_ip: Option<String>,

    /// mailboxd public URL (default: "http://localhost:15630")
    #[clap(
        long,
        default_value = "http://localhost:15630",
        env,
        help = "Set the public URL for mailboxd"
    )]
    pub mailboxd_public_url: String,

    /// mailboxd base URL path (default: "/")
    #[clap(
        long,
        default_value = "/",
        env,
        help = "Set the base UI path for mailboxd (e.g., '/mailboxd' or '/mailboxd/'). Must start with /",
        value_parser = validate_base_url
    )]
    pub mailboxd_base_url: String,

    /// CORS allowed origins (default: "*")
    #[clap(
        long,
        env,
        help = "Set the allowed CORS origins (comma-separated list, e.g., \"https://example.com, https://another.com\")",
        value_parser = ValueParser::new(|s: &str| -> Result<HashSet<String>, String> {
            let set: HashSet<String> = s.split(',')
                .map(|origin| origin.trim().to_string())
                .filter(|origin| !origin.is_empty())
                .collect();
            Ok(set)
        })
    )]
    pub mailboxd_cors_origins: Option<HashSet<String>>,

    /// CORS max age in seconds (default: 86400)
    #[clap(
        long,
        default_value = "86400",
        env,
        help = "Set the CORS max age in seconds"
    )]
    pub mailboxd_cors_max_age: i32,

    /// Enable ANSI logs (default: false)
    #[clap(long, default_value = "true", env, help = "Enable ANSI formatted logs")]
    pub mailboxd_ansi_logs: bool,

    /// Enable log file output (default: false)
    /// If false, logs will be printed to stdout
    #[clap(
        long,
        default_value = "false",
        env,
        help = "Enable log file output (otherwise logs go to stdout)"
    )]
    pub mailboxd_log_to_file: bool,

    /// Enable JSON logs (default: false)
    #[clap(
        long,
        default_value = "false",
        env,
        help = "Enable JSON formatted logs"
    )]
    pub mailboxd_json_logs: bool,

    /// Serve Prometheus metrics at `<base url>/metrics` (default: false)
    #[clap(
        long,
        default_value = "false",
        env,
        help = "Enable the Prometheus metrics endpoint at <base url>/metrics"
    )]
    pub mailboxd_metrics_enabled: bool,

    #[clap(
        long,
        env,
        help = "Password required to scrape /metrics (Bearer token or Basic auth with any username). Alternatively, use --mailboxd-metrics-password-file. If both are set, this parameter takes precedence over the file. Unset leaves the endpoint open."
    )]
    pub mailboxd_metrics_password: Option<String>,

    #[clap(
        long,
        env,
        help = "The file containing the metrics password. An alternative to --mailboxd-metrics-password."
    )]
    pub mailboxd_metrics_password_file: Option<String>,

    /// Interval for refreshing the cached storage, index and account gauges
    #[clap(
        long,
        default_value = "60",
        env,
        value_parser = clap::value_parser!(u64).range(1..),
        help = "Seconds between refreshes of the cached metrics (storage, index and per-account counts)"
    )]
    pub mailboxd_metrics_refresh_seconds: u64,

    /// Maximum number of log files (default: 5)
    #[clap(
        long,
        default_value = "5",
        env,
        help = "Set the maximum number of server log files"
    )]
    pub mailboxd_max_server_log_files: usize,

    /// mailboxd encryption password
    #[clap(
        long,
        env,
        default_value = "change-this-default-password-now",
        help = "Set the encryption password for mailboxd. Alternatively, you can use --mailboxd-encrypt-password-file. If both are set, this parameter takes precedence over the file."
    )]
    pub mailboxd_encrypt_password: Option<String>,

    #[clap(
        long,
        env,
        help = "The file containing the encryption password. An alternative to --mailboxd-encrypt-password."
    )]
    pub mailboxd_encrypt_password_file: Option<String>,

    /// WebUI token expiration time in seconds (default: 7 days)
    #[clap(
        long,
        default_value = "168",
        env,
        help = "Set the WebUI token expiration time in hours"
    )]
    pub mailboxd_webui_token_expiration_hours: u32,

    #[clap(
        long,
        env,
        help = "Set the file path for mailboxd database",
        value_parser = ValueParser::new(|s: &str| {
            let path = PathBuf::from(s);

            if !path.is_absolute() {
                return Err("'mailboxd_root_dir' must be an absolute directory path".to_string());
            }

            check_dir_read_write(&path)?;
            Ok(s.to_string())
        })
    )]
    pub mailboxd_root_dir: String,
    #[clap(
        long,
        env,
        help = "Set the file path for email index directory",
        value_parser = ValueParser::new(|s: &str| {
            let path = PathBuf::from(s);

            if !path.is_absolute() {
                return Err("'mailboxd_index_dir' must be an absolute directory path".to_string());
            }

            check_dir_read_write(&path)?;
            Ok(s.to_string())
        })
    )]
    pub mailboxd_index_dir: Option<String>,
    #[clap(
        long,
        env,
        help = "Set the file path for email data directory",
        value_parser = ValueParser::new(|s: &str| {
            let path = PathBuf::from(s);

            if !path.is_absolute() {
                return Err("'mailboxd_data_dir' must be an absolute directory path".to_string());
            }

            check_dir_read_write(&path)?;
            Ok(s.to_string())
        })
    )]
    pub mailboxd_data_dir: Option<String>,
    /// Enables or disables HTTPS for REST API endpoints.
    ///
    /// When set to `true`, the REST API will use HTTPS with a valid SSL/TLS certificate for secure communication.
    /// If no valid certificate is configured or HTTPS cannot be established, the service will fail to start.
    /// When set to `false`, the REST API will use plain HTTP without encryption.
    #[clap(
        long,
        default_value = "false",
        env,
        help = "Enables or disables HTTPS for REST API endpoints."
    )]
    pub mailboxd_enable_rest_https: bool,

    #[clap(
        long,
        default_value = "true",
        env,
        help = "Enable compression for the open api server"
    )]
    pub mailboxd_http_compression_enabled: bool,

    #[clap(
        long,
        env,
        help = "Maximum number of concurrent email sync tasks (default: number of CPU cores x 2)",
        value_parser = clap::value_parser!(u16).range(1..)
    )]
    pub mailboxd_sync_concurrency: Option<u16>,

    #[clap(
        long,
        env,
        default_value = "90",
        help = "IMAP socket read timeout in seconds (0 disables the timeout). Servers that throttle or burst slowly (e.g. Zoho) can pause for 30-60s between responses; keep this above the longest expected server silence so throttling surfaces as progress delay, not a failed sync."
    )]
    pub mailboxd_imap_timeout_seconds: u64,

    #[clap(
        long,
        env,
        default_value = "false",
        help = "Enable the embedded SMTP server for real-time email receiving"
    )]
    pub mailboxd_enable_smtp: bool,

    #[clap(
        long,
        env,
        help = "Turn the MCP (Model Context Protocol) endpoint at <base_url>/mcp for AI clients on (true) or off (false). When set, it overrides the toggle in the web UI settings; when unset, the UI toggle decides (default off). Requests need an API token of a user with the mcp:access permission."
    )]
    pub mailboxd_mcp_enabled: Option<bool>,

    #[clap(
        long,
        env,
        help = "Path to the SMTP TLS private key file (e.g., key.pem)",
        value_parser = ValueParser::new(|s: &str| {
            let path = PathBuf::from(s);
            if !path.is_absolute() {
                return Err("'mailboxd_smtp_tls_key_path' must be an absolute path".to_string());
            }
            if !path.exists() {
                return Err(format!("SMTP TLS key file not found: {}", s));
            }
            Ok(s.to_string())
        })
    )]
    pub mailboxd_tls_key_path: Option<String>,

    #[clap(
        long,
        env,
        help = "Path to the SMTP TLS certificate chain file (e.g., cert.pem)",
        value_parser = ValueParser::new(|s: &str| {
            let path = PathBuf::from(s);
            if !path.is_absolute() {
                return Err("'mailboxd_smtp_tls_cert_path' must be an absolute path".to_string());
            }
            if !path.exists() {
                return Err(format!("SMTP TLS certificate file not found: {}", s));
            }
            Ok(s.to_string())
        })
    )]
    pub mailboxd_tls_cert_path: Option<String>,

    #[clap(
        long,
        default_value = "2525",
        env,
        help = "Set the SMTP port for Mailboxd (e.g., 25 or 2525). Note: Port 25 may require root privileges.",
        value_parser = clap::value_parser!(u16).range(1..)
    )]
    pub mailboxd_smtp_port: u16,

    #[clap(
        long,
        env,
        default_value = "starttls",
        help = "Set the encryption mode for SMTP: 'none', 'starttls', or 'tls'"
    )]
    pub mailboxd_smtp_encryption: EncryptionMode,

    #[clap(
        long,
        env,
        default_value = "true",
        help = "Enable SMTP authentication requirement"
    )]
    pub mailboxd_smtp_auth_required: bool,

    /// Enable the built-in IMAP server for read-only email access via standard
    /// email clients (Thunderbird, Outlook, Apple Mail, etc.).
    #[clap(
        long,
        default_value = "false",
        env,
        help = "Enable the embedded IMAP server"
    )]
    pub mailboxd_enable_imap: bool,

    #[clap(
        long,
        default_value = "10143",
        env,
        help = "Set the IMAP port (STARTTLS or plaintext)",
        value_parser = clap::value_parser!(u16).range(1..)
    )]
    pub mailboxd_imap_port: u16,

    #[clap(
        long,
        default_value = "10993",
        env,
        help = "Set the IMAPS port (implicit TLS)",
        value_parser = clap::value_parser!(u16).range(1..)
    )]
    pub mailboxd_imaps_port: u16,

    #[clap(
        long,
        env,
        default_value = "none",
        help = "Set the encryption mode for IMAP: 'none', 'starttls', or 'tls'"
    )]
    pub mailboxd_imap_encryption: EncryptionMode,

    /// Enable OIDC-based Single Sign-On.
    #[clap(long, default_value = "false", env, help = "Enable OpenID Connect SSO")]
    pub mailboxd_oidc_enabled: bool,

    /// OIDC issuer URL (e.g. https://keycloak.example.com/realms/myorg).
    #[clap(long, env, help = "OpenID Connect issuer URL")]
    pub mailboxd_oidc_issuer_url: Option<String>,

    /// OIDC client ID registered with the IdP.
    #[clap(long, env, help = "OpenID Connect client ID")]
    pub mailboxd_oidc_client_id: Option<String>,

    /// OIDC client secret registered with the IdP.
    #[clap(long, env, help = "OpenID Connect client secret")]
    pub mailboxd_oidc_client_secret: Option<String>,

    /// OIDC redirect URI (must match what's registered with the IdP).
    #[clap(long, env, help = "OpenID Connect redirect URI")]
    pub mailboxd_oidc_redirect_uri: Option<String>,

    /// Role ID assigned to auto-provisioned OIDC users. Defaults to the built-in
    /// Member role. Set to another built-in or custom role ID to change behaviour.
    #[clap(
        long,
        env,
        default_value_t = 100_200_000_000_000_u64,
        help = "Global role ID assigned to auto-provisioned OIDC users (default: Member role)"
    )]
    pub mailboxd_oidc_default_role_id: u64,

    /// When enabled and OIDC is configured, the sign-in page automatically
    /// redirects the browser to the OIDC provider instead of showing the
    /// username/password form. Users can still reach the local login by
    /// visiting `/sign-in?local=1`.
    #[clap(
        long,
        default_value = "false",
        env,
        help = "Automatically redirect the sign-in page to the OIDC provider"
    )]
    pub mailboxd_oidc_auto_redirect: bool,

    /// When disabled, `/api/login` rejects every username/password sign-in,
    /// including the default administrator, and WebUI sessions of users
    /// without an SSO identity are revoked at startup. Requires OIDC to be
    /// fully configured.
    #[clap(
        long,
        default_value = "true",
        env,
        help = "Allow sign-in with username and password (disable to allow OIDC only)"
    )]
    pub mailboxd_local_login_enabled: bool,

    /// Maximum HTTP request body size in MB for file uploads (default: 1100 MB).
    /// Requests exceeding this limit are rejected at the framework level before
    /// the application reads the body, preventing memory exhaustion attacks.
    #[clap(
        long,
        default_value = "1100",
        env,
        help = "Maximum HTTP request body size in MB for file uploads"
    )]
    pub mailboxd_upload_body_limit_mb: u64,

    /// Maximum per-file size in MB for MBOX uploads via the web UI (default: 1024 MB = 1 GB).
    /// Individual EML files are always capped at 100 MB regardless of this setting.
    #[clap(
        long,
        default_value = "1024",
        env,
        help = "Maximum per-file size in MB for MBOX uploads via the web UI"
    )]
    pub mailboxd_web_mbox_upload_limit_mb: u64,

    /// Maximum per-file size in MB for PST uploads via the web UI (default: 2048 MB = 2 GB).
    #[clap(
        long,
        default_value = "2048",
        env,
        help = "Maximum per-file size in MB for PST uploads via the web UI"
    )]
    pub mailboxd_web_pst_upload_limit_mb: u64,

    /// Number of days to keep audit-log entries before they are pruned.
    /// A value of 0 disables cleanup and keeps entries indefinitely.
    #[clap(
        long,
        default_value = "90",
        env,
        help = "Audit-log retention period in days (0 keeps entries indefinitely)"
    )]
    pub mailboxd_audit_retention_days: u64,

    /// Directory where scheduled backup archives are written. Should map to a
    /// mounted volume so archives can be retrieved from outside the container.
    /// When unset, scheduled backups are disabled; manual create/download and
    /// upload/restore via the web UI continue to work.
    #[clap(
        long,
        env,
        help = "Directory for scheduled backup archives (maps to a mounted volume); unset disables scheduled backups"
    )]
    pub mailboxd_backup_dir: Option<String>,

    /// Cron expression controlling when scheduled backups run, in server local
    /// time. Uses the `cron` field order `sec min hour day-of-month month
    /// day-of-week [year]`. When empty, scheduled backups are disabled.
    #[clap(
        long,
        default_value = "",
        env,
        help = "Cron expression for scheduled backups (empty disables scheduling)"
    )]
    pub mailboxd_backup_schedule: String,

    /// Number of scheduled backup archives to keep. After each scheduled run,
    /// older archives beyond this count are pruned. A value of 0 keeps all.
    #[clap(
        long,
        default_value = "7",
        env,
        help = "Number of scheduled backup archives to keep (0 keeps all)"
    )]
    pub mailboxd_backup_retention: u64,
}

impl Settings {
    pub fn init() -> Self {
        // `cargo test` passes test-filter names and flags (e.g. --nocapture)
        // as extra positional arguments.  Try the full argv first; if clap
        // rejects it, fall back to parsing with only the binary name so that
        // the settings come entirely from environment variables.
        let args: Vec<String> = std::env::args().collect();
        let s = Self::try_parse_from(&args)
            .unwrap_or_else(|_| Self::parse_from(std::iter::once(args[0].clone())));
        if s.mailboxd_encrypt_password.is_none() && s.mailboxd_encrypt_password_file.is_none() {
            panic!(
                "One of --mailboxd_encrypt_password or --mailboxd_encrypt_password_file has to be set"
            );
        }
        s
    }

    /// Whether OIDC is enabled and every setting the sign-in flow needs is set.
    pub fn oidc_configured(&self) -> bool {
        self.mailboxd_oidc_enabled
            && self.mailboxd_oidc_issuer_url.is_some()
            && self.mailboxd_oidc_client_id.is_some()
            && self.mailboxd_oidc_client_secret.is_some()
            && self.mailboxd_oidc_redirect_uri.is_some()
    }

    /// Rejects a configuration that leaves no way to sign in to the Web UI.
    pub fn check_login_methods(&self) -> Result<(), String> {
        if self.mailboxd_local_login_enabled || self.oidc_configured() {
            return Ok(());
        }
        Err(String::from(
            "MAILBOXD_LOCAL_LOGIN_ENABLED=false requires OIDC single sign-on: set \
             MAILBOXD_OIDC_ENABLED=true, MAILBOXD_OIDC_ISSUER_URL, MAILBOXD_OIDC_CLIENT_ID, \
             MAILBOXD_OIDC_CLIENT_SECRET and MAILBOXD_OIDC_REDIRECT_URI, or enable local login again",
        ))
    }
}

fn validate_base_url(s: &str) -> Result<String, String> {
    if s == "/" {
        return Ok(s.to_string());
    }
    if !s.starts_with('/') {
        return Err(String::from(
            "Base URL must start with '/' (e.g., '/mailboxd')",
        ));
    }
    Ok(s.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
pub enum CompressionAlgorithm {
    #[clap(name = "none")]
    None,
    #[clap(name = "gzip")]
    Gzip,
    #[clap(name = "brotli")]
    Brotli,
    #[clap(name = "zstd")]
    Zstd,
    #[clap(name = "deflate")]
    Deflate,
}

impl fmt::Display for CompressionAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompressionAlgorithm::None => write!(f, "none"),
            CompressionAlgorithm::Gzip => write!(f, "gzip"),
            CompressionAlgorithm::Brotli => write!(f, "brotli"),
            CompressionAlgorithm::Zstd => write!(f, "zstd"),
            CompressionAlgorithm::Deflate => write!(f, "deflate"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, ValueEnum)]
pub enum EncryptionMode {
    #[clap(name = "none")]
    None,
    #[clap(name = "starttls")]
    Starttls,
    #[clap(name = "tls")]
    Tls,
}

impl fmt::Display for EncryptionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EncryptionMode::None => write!(f, "none"),
            EncryptionMode::Starttls => write!(f, "starttls"),
            EncryptionMode::Tls => write!(f, "tls"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(local_login: bool, oidc: bool) -> Settings {
        let mut s = Settings::try_parse_from([
            "mailboxd",
            "--mailboxd-root-dir",
            SETTINGS.mailboxd_root_dir.as_str(),
        ])
        .expect("settings parse");
        s.mailboxd_local_login_enabled = local_login;
        s.mailboxd_oidc_enabled = oidc;
        s.mailboxd_oidc_issuer_url = oidc.then(|| "https://idp.example.test".into());
        s.mailboxd_oidc_client_id = oidc.then(|| "mailboxd".into());
        s.mailboxd_oidc_client_secret = oidc.then(|| "secret".into());
        s.mailboxd_oidc_redirect_uri =
            oidc.then(|| "https://mailboxd.example.test/api/auth/oidc/callback".into());
        s
    }

    #[test]
    fn local_login_is_enabled_by_default() {
        let s = Settings::try_parse_from([
            "mailboxd",
            "--mailboxd-root-dir",
            SETTINGS.mailboxd_root_dir.as_str(),
        ])
        .unwrap();
        if env::var_os("MAILBOXD_LOCAL_LOGIN_ENABLED").is_none() {
            assert!(s.mailboxd_local_login_enabled);
        }
    }

    #[test]
    fn local_login_alone_is_a_valid_login_configuration() {
        assert!(settings(true, false).check_login_methods().is_ok());
    }

    #[test]
    fn oidc_alone_is_a_valid_login_configuration() {
        assert!(settings(false, true).check_login_methods().is_ok());
    }

    #[test]
    fn disabling_local_login_without_oidc_is_rejected() {
        let error = settings(false, false).check_login_methods().unwrap_err();
        assert!(error.contains("MAILBOXD_LOCAL_LOGIN_ENABLED=false requires OIDC"));
    }

    #[test]
    fn disabling_local_login_with_incomplete_oidc_is_rejected() {
        let mut s = settings(false, true);
        s.mailboxd_oidc_client_secret = None;
        assert!(!s.oidc_configured());
        assert!(s.check_login_methods().is_err());
    }
}
