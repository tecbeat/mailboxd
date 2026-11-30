//
// Copyright (c) 2026 tecbeat
//
// This file is part of mailboxd, an email archiving project.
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

use serde::{Deserialize, Serialize};

use crate::{
    database::{find_impl, manager::DB_MANAGER, upsert_impl, MemDbModel},
    error::{code::ErrorCode, MailboxdResult},
    raise_error,
    settings::cli::SETTINGS,
    utc_now,
};

const MCP_SETTINGS_KEY: &str = "mcp";

/// The persisted UI toggle for the MCP endpoint.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct McpSettings {
    pub enabled: bool,
    pub updated_at: i64,
}

impl MemDbModel for McpSettings {
    fn collection() -> &'static str {
        "mcp_settings"
    }
    fn key(&self) -> String {
        MCP_SETTINGS_KEY.to_string()
    }
}

/// Effective MCP state as shown in the settings UI.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "web-api", derive(poem_openapi::Object))]
pub struct McpStatus {
    /// Whether `/mcp` currently answers requests.
    pub enabled: bool,
    /// True when `MAILBOXD_MCP_ENABLED` is set; the UI toggle is then read-only.
    pub managed_by_env: bool,
}

/// Request body for changing the MCP toggle.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "web-api", derive(poem_openapi::Object))]
pub struct McpSettingsUpdate {
    pub enabled: bool,
}

impl McpSettings {
    /// The effective state: the environment variable wins over the UI toggle.
    pub fn status() -> MailboxdResult<McpStatus> {
        if let Some(enabled) = SETTINGS.mailboxd_mcp_enabled {
            return Ok(McpStatus {
                enabled,
                managed_by_env: true,
            });
        }
        let stored = find_impl::<McpSettings>(DB_MANAGER.db(), MCP_SETTINGS_KEY)?;
        Ok(McpStatus {
            enabled: stored.map(|s| s.enabled).unwrap_or(false),
            managed_by_env: false,
        })
    }

    pub fn is_enabled() -> bool {
        Self::status().map(|s| s.enabled).unwrap_or(false)
    }

    /// Stores the UI toggle. Refused while the environment variable decides.
    pub fn set_enabled(enabled: bool) -> MailboxdResult<McpStatus> {
        if SETTINGS.mailboxd_mcp_enabled.is_some() {
            return Err(raise_error!(
                "MCP is configured by MAILBOXD_MCP_ENABLED; unset it to use the settings toggle."
                    .into(),
                ErrorCode::Forbidden
            ));
        }
        upsert_impl(
            DB_MANAGER.db(),
            McpSettings {
                enabled,
                updated_at: utc_now!(),
            },
        )?;
        Self::status()
    }
}
