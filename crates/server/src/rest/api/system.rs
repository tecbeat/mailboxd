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

use crate::common::auth::WrappedContext;
use crate::rest::api::ApiTags;
use crate::rest::ApiResult;
use mailboxd_core::dashboard::DashboardStats;
use mailboxd_core::error::code::ErrorCode;
use mailboxd_core::ext::event_bus::{emit, Event};
use mailboxd_core::raise_error;
use mailboxd_core::settings::cli::SETTINGS;
use mailboxd_core::settings::mcp::{McpSettings, McpSettingsUpdate, McpStatus};
use mailboxd_core::settings::proxy::{Proxy, ProxyTestResult};
use mailboxd_core::settings::SystemConfigurations;
use mailboxd_core::users::permissions::Permission;
use mailboxd_core::version::{fetch_notifications, Notifications};
use poem_openapi::param::Path;
use poem_openapi::payload::{Json, PlainText};
use poem_openapi::OpenApi;

pub struct SystemApi;

#[OpenApi(prefix_path = "/api/v1", tag = "ApiTags::System")]
impl SystemApi {
    /// Retrieves important system notifications for the Mailboxd service.
    ///
    /// This endpoint returns a consolidated view of all critical system notifications including:
    /// - Available version updates
    /// - Whether the default administrator password is still in use (only
    ///   reported to users who may manage users)
    #[oai(
        method = "get",
        path = "/notifications",
        operation_id = "get_notifications"
    )]
    async fn get_notifications(&self, context: WrappedContext) -> ApiResult<Json<Notifications>> {
        let may_manage_users = context.has_permission(None, Permission::USER_MANAGE);
        let notification = fetch_notifications(may_manage_users)
            .await
            .map_err(|e| raise_error!(format!("{:#?}", e), ErrorCode::InternalError))?;
        Ok(Json(notification))
    }

    /// Get overall dashboard statistics.
    ///
    /// Returns various aggregated metrics about the mail system, such as
    /// total email count, total storage size, index usage, top senders,
    /// recent activity histogram, and more.
    #[oai(
        method = "get",
        path = "/dashboard-stats",
        operation_id = "get_dashboard_stats"
    )]
    async fn get_dashboard_stats(
        &self,
        context: WrappedContext,
    ) -> ApiResult<Json<DashboardStats>> {
        let stats = DashboardStats::get(context.0).await?;
        Ok(Json(stats))
    }

    /// Get the full list of proxy configurations.
    #[oai(method = "get", path = "/list-proxy", operation_id = "list_proxy")]
    async fn list_proxy(&self, _context: WrappedContext) -> ApiResult<Json<Vec<Proxy>>> {
        //The proxy list is visible to all users.
        let proxies = Proxy::list_all()
            .map_err(|e| raise_error!(format!("{:#?}", e), ErrorCode::InternalError))?;
        Ok(Json(proxies))
    }

    /// Delete a specific proxy configuration by ID. Requires root permission.
    #[oai(path = "/proxy/:id", method = "delete", operation_id = "remove_proxy")]
    async fn remove_proxy(
        &self,
        /// The ID of the proxy configuration to delete.
        id: Path<u64>,
        context: WrappedContext,
    ) -> ApiResult<()> {
        context.require_permission(None, Permission::ROOT)?;
        let id = id.0;
        Proxy::delete(id)?;
        emit(Event::SettingsChanged {
            key: format!("proxy.remove:{id}"),
            user: context.user.username.clone(),
        });
        Ok(())
    }

    /// Retrieve a specific proxy configuration by ID. Requires root permission.
    #[oai(path = "/proxy/:id", method = "get", operation_id = "get_proxy")]
    async fn get_proxy(
        &self,
        /// The ID of the proxy configuration to retrieve.
        id: Path<u64>,
        context: WrappedContext,
    ) -> ApiResult<Json<Proxy>> {
        context.require_permission(None, Permission::ROOT)?;
        Ok(Json(Proxy::get(id.0)?))
    }

    /// Test whether a proxy can reach a geo lookup service. Requires root permission.
    #[oai(path = "/proxy/:id/test", method = "post", operation_id = "test_proxy")]
    async fn test_proxy(
        &self,
        id: Path<u64>,
        context: WrappedContext,
    ) -> ApiResult<Json<ProxyTestResult>> {
        context.require_permission(None, Permission::ROOT)?;
        Ok(Json(Proxy::test(id.0).await?))
    }

    /// Create a new proxy configuration. Requires root permission.
    #[oai(path = "/proxy", method = "post", operation_id = "create_proxy")]
    async fn create_proxy(&self, url: PlainText<String>, context: WrappedContext) -> ApiResult<()> {
        context.require_permission(None, Permission::ROOT)?;
        let url = url.0;
        let entity = Proxy::new(url.clone());
        entity.save()?;
        emit(Event::SettingsChanged {
            key: "proxy.create".to_string(),
            user: context.user.username.clone(),
        });
        Ok(())
    }

    /// Update the URL of a specific proxy by ID. Requires root permission.
    #[oai(path = "/proxy/:id", method = "post", operation_id = "update_proxy")]
    async fn update_proxy(
        &self,
        id: Path<u64>,
        url: PlainText<String>,
        context: WrappedContext,
    ) -> ApiResult<()> {
        context.require_permission(None, Permission::ROOT)?;
        let id = id.0;
        let url = url.0;
        Proxy::update(id, url.clone())?;
        emit(Event::SettingsChanged {
            key: format!("proxy.update:{id}"),
            user: context.user.username.clone(),
        });
        Ok(())
    }

    /// Get system configurations.
    ///
    /// Returns a read-only snapshot of the server configuration
    /// resolved at startup. Sensitive values are not exposed.
    #[oai(
        method = "get",
        path = "/system-configurations",
        operation_id = "get_system_configurations"
    )]
    async fn get_system_configurations(
        &self,
        context: WrappedContext,
    ) -> ApiResult<Json<SystemConfigurations>> {
        context.require_permission(None, Permission::ROOT)?;
        let config: SystemConfigurations = SystemConfigurations::from(&*SETTINGS);
        Ok(Json(config))
    }

    /// Get the MCP endpoint state. Requires root permission.
    #[oai(
        method = "get",
        path = "/mcp-settings",
        operation_id = "get_mcp_settings"
    )]
    async fn get_mcp_settings(&self, context: WrappedContext) -> ApiResult<Json<McpStatus>> {
        context.require_permission(None, Permission::ROOT)?;
        Ok(Json(McpSettings::status()?))
    }

    /// Turn the MCP endpoint on or off. Requires root permission; refused
    /// while `MAILBOXD_MCP_ENABLED` is set.
    #[oai(
        method = "put",
        path = "/mcp-settings",
        operation_id = "update_mcp_settings"
    )]
    async fn update_mcp_settings(
        &self,
        payload: Json<McpSettingsUpdate>,
        context: WrappedContext,
    ) -> ApiResult<Json<McpStatus>> {
        context.require_permission(None, Permission::ROOT)?;
        let status = McpSettings::set_enabled(payload.0.enabled)?;
        emit(Event::SettingsChanged {
            key: format!("mcp.enabled:{}", status.enabled),
            user: context.user.username.clone(),
        });
        Ok(Json(status))
    }
}
