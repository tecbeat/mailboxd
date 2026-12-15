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

//! MCP tools: read-only archive access plus tagging. Every call checks
//! the caller's permissions per account, like the REST API, and returns
//! compact JSON: empty fields are left out, top-level lists always stay.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use mailboxd_core::{
    account::migration::AccountModel,
    archive::imap::mailbox::MailBox,
    common::auth::ClientContext,
    error::{code::ErrorCode, MailboxdError, MailboxdResult},
    ext::event_bus::{emit, Event},
    message::{
        readable::{read_email, readable_snippet},
        search::{
            search_attachment_impl, search_messages_impl, AttachmentSearchFilter,
            AttachmentSearchRequest, EmailSearchFilter, EmailSearchRequest, SortBy,
        },
        tags::{TagAction, TagsRequest},
    },
    store::tantivy::{attachment::ATTACHMENT_MANAGER, envelope::ENVELOPE_MANAGER, validate_facet},
    users::permissions::Permission,
    utils::mail_text::{snippet, strip_invisible},
};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Map, Value};

/// Upper bound for one tool result, in bytes of JSON.
const MAX_RESULT_BYTES: usize = 48 * 1024;
/// Characters of email text per `read_email` call.
const TEXT_WINDOW_CHARS: usize = 32_000;
/// Characters of one message's text in `get_thread`.
const THREAD_TEXT_CHARS: usize = 4_000;
const SNIPPET_CHARS: usize = 250;
const MAX_TAGGED_EMAILS: usize = 100;

const UNKNOWN_ACCOUNT: &str = "call list_accounts for the accounts you can read";

struct Tool {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    schema: fn() -> Value,
    /// The shape of `structuredContent`. Fields that may be empty are
    /// left out of results, so only always-present ones are required.
    output: fn() -> Value,
    writes: bool,
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "list_accounts",
        title: "List accounts",
        description: "Mail accounts you can read, with their ids.",
        schema: || object(json!({}), &[]),
        output: || record(json!({ "accounts": list(record(json!({ "id": int(), "email": string(), "name": string() }), &["id"])) }), &["accounts"]),
        writes: false,
    },
    Tool {
        name: "list_mailboxes",
        title: "List mailboxes",
        description: "Folders of one account, with message counts.",
        schema: || object(json!({ "account_id": id_schema("Account id from list_accounts") }), &["account_id"]),
        output: || record(json!({ "mailboxes": list(record(json!({ "id": int(), "name": string(), "messages": int() }), &["id"])) }), &["mailboxes"]),
        writes: false,
    },
    Tool {
        name: "list_tags",
        title: "List tags",
        description: "Tags in use, with email counts.",
        schema: || object(json!({ "account_id": id_schema("Limit to one account") }), &[]),
        output: || record(json!({ "tags": list(record(json!({ "tag": string(), "count": int() }), &["tag", "count"])) }), &["tags"]),
        writes: false,
    },
    Tool {
        name: "search_emails",
        title: "Search emails",
        description: "Full-text search. Returns id, date, sender, subject and a short snippet per email; open one with read_email.",
        schema: || {
            object(
                json!({
                    "query": text_schema("Words to find in subject, body, addresses and attachment names"),
                    "from": text_schema("Sender address or name"),
                    "to": text_schema("Recipient address (to, cc or bcc)"),
                    "subject": text_schema("Words in the subject"),
                    "account_id": id_schema("Limit to one account"),
                    "mailbox_id": id_schema("Limit to one mailbox from list_mailboxes"),
                    "tag": text_schema("Only emails with this tag, e.g. /work"),
                    "has_attachment": { "type": "boolean" },
                    "since": date_schema("On or after this date"),
                    "before": date_schema("Before this date"),
                    "sort": { "type": "string", "enum": ["newest", "oldest", "relevance"], "default": "newest" },
                    "offset": offset_schema(),
                    "limit": limit_schema(20, 50),
                }),
                &[],
            )
        },
        output: || page("items", record(json!({ "id": string(), "account_id": int(), "thread_id": string(), "date": date_time(), "from": string(), "subject": string(), "snippet": string(), "tags": list(string()), "attachments": int() }), &["id", "account_id"])),
        writes: false,
    },
    Tool {
        name: "read_email",
        title: "Read email",
        description: "One email as plain text, signature removed, quoted history in `quoted`. format=full adds the original HTML (remote images removed, hidden elements kept) and raw headers; use it only when the user asks for them.",
        schema: || {
            object(
                json!({
                    "account_id": id_schema("account_id from search_emails"),
                    "email_id": text_schema("id from search_emails"),
                    "format": { "type": "string", "enum": ["text", "full"], "default": "text" },
                    "offset": { "type": "integer", "minimum": 0, "description": "Character offset into the text, from next_offset" },
                }),
                &["account_id", "email_id"],
            )
        },
        output: read_output,
        writes: false,
    },
    Tool {
        name: "get_thread",
        title: "Get thread",
        description: "All emails of a conversation, oldest first, each with only its own text.",
        schema: || {
            object(
                json!({
                    "account_id": id_schema("account_id from search_emails"),
                    "thread_id": text_schema("thread_id from search_emails or read_email"),
                    "offset": offset_schema(),
                    "limit": limit_schema(20, 50),
                }),
                &["account_id", "thread_id"],
            )
        },
        output: || page("messages", record(json!({ "id": string(), "date": date_time(), "from": string(), "to": list(string()), "subject": string(), "text": string(), "attachments": int() }), &["id"])),
        writes: false,
    },
    Tool {
        name: "search_attachments",
        title: "Search attachments",
        description: "Find attachments by name, type or sender. Metadata only; no file content.",
        schema: || {
            object(
                json!({
                    "query": text_schema("Words in the attachment text, name or email subject"),
                    "name": text_schema("Words in the file name"),
                    "from": text_schema("Sender address or name"),
                    "extension": text_schema("File extension, e.g. pdf"),
                    "content_type": text_schema("MIME type, e.g. application/pdf"),
                    "account_id": id_schema("Limit to one account"),
                    "since": date_schema("On or after this date"),
                    "before": date_schema("Before this date"),
                    "offset": offset_schema(),
                    "limit": limit_schema(20, 100),
                }),
                &[],
            )
        },
        output: || page("items", record(json!({ "id": string(), "email_id": string(), "account_id": int(), "name": string(), "type": string(), "size": int(), "date": date_time(), "from": string(), "subject": string() }), &["id", "email_id", "account_id"])),
        writes: false,
    },
    Tool {
        name: "sender_stats",
        title: "Sender statistics",
        description: "Senders with the most emails, optionally in a date range.",
        schema: || {
            object(
                json!({
                    "account_id": id_schema("Limit to one account"),
                    "since": date_schema("On or after this date"),
                    "before": date_schema("Before this date"),
                    "limit": limit_schema(20, 100),
                }),
                &[],
            )
        },
        output: || record(json!({ "senders": list(record(json!({ "sender": string(), "count": int() }), &["count"])) }), &["senders"]),
        writes: false,
    },
    Tool {
        name: "archive_stats",
        title: "Archive statistics",
        description: "Email and attachment counts, total size, emails per account and per day (last 30 days).",
        schema: || object(json!({ "account_id": id_schema("Limit to one account") }), &[]),
        output: archive_stats_output,
        writes: false,
    },
    Tool {
        name: "add_tags",
        title: "Add tags",
        description: "Adds tags to emails. Needs data:manage on the account.",
        schema: tag_schema,
        output: tag_output,
        writes: true,
    },
    Tool {
        name: "remove_tags",
        title: "Remove tags",
        description: "Removes tags from emails. Needs data:manage on the account.",
        schema: tag_schema,
        output: tag_output,
        writes: true,
    },
];

fn object(properties: Value, required: &[&str]) -> Value {
    let mut schema = json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false,
    });
    if !required.is_empty() {
        schema["required"] = json!(required);
    }
    schema
}

fn id_schema(description: &str) -> Value {
    json!({ "type": "integer", "minimum": 0, "description": description })
}

fn text_schema(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn date_schema(description: &str) -> Value {
    json!({ "type": "string", "description": format!("{description}: YYYY-MM-DD or RFC 3339") })
}

fn offset_schema() -> Value {
    json!({ "type": "integer", "minimum": 0, "maximum": MAX_OFFSET, "default": 0, "description": "From next_offset of the previous call" })
}

fn limit_schema(default: u64, max: u64) -> Value {
    json!({ "type": "integer", "minimum": 1, "maximum": max, "default": default })
}

fn tag_schema() -> Value {
    object(
        json!({
            "account_id": id_schema("account_id of the emails"),
            "email_ids": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": MAX_TAGGED_EMAILS },
            "tags": { "type": "array", "items": { "type": "string" }, "minItems": 1, "maxItems": 20, "description": "Tags such as work or /projects/acme" },
        }),
        &["account_id", "email_ids", "tags"],
    )
}

/// An object in an output schema. Unlike input schemas it allows more
/// properties, so a newer server does not break a client.
fn record(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required })
}

fn list(items: Value) -> Value {
    json!({ "type": "array", "items": items })
}

fn string() -> Value {
    json!({ "type": "string" })
}

fn int() -> Value {
    json!({ "type": "integer", "minimum": 0 })
}

fn date_time() -> Value {
    json!({ "type": "string", "format": "date-time" })
}

/// The result of [`paged`].
fn page(key: &str, item: Value) -> Value {
    let mut properties = json!({
        "total": int(),
        "next_offset": { "type": "integer", "minimum": 0, "description": "Pass as offset to get the next page" },
        "note": string(),
    });
    properties[key] = list(item);
    record(properties, &["total", key])
}

/// One sender in `from`, any number of recipients in `to` and `cc`.
fn read_output() -> Value {
    record(
        json!({
            "id": string(),
            "account_id": int(),
            "thread_id": string(),
            "mailbox": string(),
            "date": date_time(),
            "from": string(),
            "to": list(string()),
            "cc": list(string()),
            "subject": string(),
            "tags": list(string()),
            "text": string(),
            "signature_removed": { "type": "boolean" },
            "quoted": string(),
            "attachments": list(record(json!({ "id": string(), "name": string(), "type": string(), "size": int() }), &["id"])),
            "next_offset": { "type": "integer", "minimum": 0, "description": "Pass as offset to read on" },
            "note": string(),
            "headers": string(),
            "html": string(),
        }),
        &["id", "account_id", "to", "cc", "tags", "attachments"],
    )
}

fn archive_stats_output() -> Value {
    record(
        json!({
            "accounts": int(),
            "emails": int(),
            "attachments": int(),
            "total_size_bytes": int(),
            "emails_with_attachments": int(),
            "top_accounts": list(record(json!({ "account_id": int(), "email": string(), "emails": int() }), &["emails"])),
            "last_30_days": list(record(json!({ "date": { "type": "string", "format": "date" }, "count": int() }), &["count"])),
        }),
        &[
            "accounts",
            "emails",
            "attachments",
            "total_size_bytes",
            "emails_with_attachments",
            "top_accounts",
            "last_30_days",
        ],
    )
}

fn tag_output() -> Value {
    record(
        json!({ "updated": int(), "tags": list(string()) }),
        &["updated", "tags"],
    )
}

pub fn definitions() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "title": tool.title,
                "description": tool.description,
                "inputSchema": (tool.schema)(),
                "outputSchema": (tool.output)(),
                "annotations": {
                    "title": tool.title,
                    "readOnlyHint": !tool.writes,
                    "destructiveHint": tool.writes,
                    "idempotentHint": true,
                    "openWorldHint": false,
                },
            })
        })
        .collect()
}

pub fn exists(name: &str) -> bool {
    TOOLS.iter().any(|tool| tool.name == name)
}

/// A failure the model can act on; becomes an `isError` tool result.
#[derive(Debug)]
struct ToolError(String);

impl ToolError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

type ToolResult = Result<Value, ToolError>;

/// Maps core errors to messages that are safe to show and say what to do.
fn core_error(error: MailboxdError, not_found_hint: &str) -> ToolError {
    match error.code() {
        ErrorCode::ResourceNotFound => ToolError::new(format!("Not found; {not_found_hint}")),
        ErrorCode::InvalidParameter => ToolError::new(error.to_string()),
        ErrorCode::PermissionDenied | ErrorCode::Forbidden => {
            ToolError::new(format!("Access denied; {UNKNOWN_ACCOUNT}"))
        }
        _ => {
            tracing::warn!(error = %error, "MCP tool failed");
            ToolError::new("Internal error; try again later")
        }
    }
}

trait OrToolError<T> {
    fn or_tool(self, not_found_hint: &str) -> Result<T, ToolError>;
}

impl<T> OrToolError<T> for MailboxdResult<T> {
    fn or_tool(self, not_found_hint: &str) -> Result<T, ToolError> {
        self.map_err(|e| core_error(e, not_found_hint))
    }
}

/// Tool calls one user may run at the same time. A search rebuilds every
/// hit from the blob store, so the request burst alone is not a bound.
const MAX_RUNNING_PER_USER: usize = 4;

fn running_slot(user_id: u64) -> Option<OwnedSemaphorePermit> {
    static RUNNING: LazyLock<Mutex<HashMap<u64, Arc<Semaphore>>>> = LazyLock::new(Default::default);
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    // Forget users with nothing running, so the map stays small.
    running.retain(|_, s| s.available_permits() < MAX_RUNNING_PER_USER);
    running
        .entry(user_id)
        .or_insert_with(|| Arc::new(Semaphore::new(MAX_RUNNING_PER_USER)))
        .clone()
        .try_acquire_owned()
        .ok()
}

pub async fn call(name: &str, arguments: Value, context: &ClientContext) -> Value {
    let target = audit_target(&arguments);
    let Some(_slot) = running_slot(context.user.id) else {
        return tool_error(format!(
            "{MAX_RUNNING_PER_USER} tool calls are already running for this user; wait for them to finish"
        ));
    };
    let outcome = match name {
        "add_tags" => tag(arguments, context, TagAction::Add).await,
        "remove_tags" => tag(arguments, context, TagAction::Remove).await,
        _ => {
            let name = name.to_string();
            let context = context.clone();
            tokio::task::spawn_blocking(move || call_read_only(&name, arguments, &context))
                .await
                .unwrap_or_else(|_| Err(ToolError::new("Internal error; try again later")))
        }
    };
    emit(Event::McpToolCalled {
        tool: name.to_string(),
        target,
        user: context.user.username.clone(),
        ip: context.ip_addr,
        success: outcome.is_ok(),
    });
    match outcome {
        Ok(value) => {
            let value = prune_result(value);
            json!({
                "content": [{ "type": "text", "text": value.to_string() }],
                "structuredContent": value,
                "isError": false,
            })
        }
        Err(ToolError(message)) => tool_error(message),
    }
}

fn tool_error(message: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": message }],
        "isError": true,
    })
}

fn call_read_only(name: &str, arguments: Value, context: &ClientContext) -> ToolResult {
    match name {
        "list_accounts" => list_accounts(parse(arguments)?, context),
        "list_mailboxes" => list_mailboxes(parse(arguments)?, context),
        "list_tags" => list_tags(parse(arguments)?, context),
        "search_emails" => search_emails(parse(arguments)?, context),
        "read_email" => read(parse(arguments)?, context),
        "get_thread" => get_thread(parse(arguments)?, context),
        "search_attachments" => search_attachments(parse(arguments)?, context),
        "sender_stats" => sender_stats(parse(arguments)?, context),
        "archive_stats" => archive_stats(parse(arguments)?, context),
        _ => Err(ToolError::new(format!(
            "Unknown tool: {name}; call tools/list"
        ))),
    }
}

/// Ids only, never content: which account, email or thread was touched.
fn audit_target(arguments: &Value) -> Option<String> {
    let account = arguments.get("account_id").and_then(Value::as_u64)?;
    let item = ["email_id", "thread_id"]
        .iter()
        .find_map(|key| arguments.get(*key).and_then(Value::as_str));
    Some(match item {
        Some(item) => format!("{account}/{}", item.chars().take(128).collect::<String>()),
        None => account.to_string(),
    })
}

fn parse<T: DeserializeOwned>(arguments: Value) -> Result<T, ToolError> {
    serde_json::from_value(arguments).map_err(|e| {
        ToolError::new(format!(
            "Invalid arguments: {e}; see the tool's inputSchema"
        ))
    })
}

// ── Scoping ────────────────────────────────────────────────────────────────

fn readable_accounts(context: &ClientContext) -> Result<Vec<AccountModel>, ToolError> {
    Ok(AccountModel::list_all()
        .or_tool(UNKNOWN_ACCOUNT)?
        .into_iter()
        .filter(|account| context.has_permission(Some(account.id), Permission::DATA_READ))
        .collect())
}

/// The accounts a call covers: the one asked for, or all readable ones.
fn scope(context: &ClientContext, account_id: Option<u64>) -> Result<HashSet<u64>, ToolError> {
    match account_id {
        Some(id) => {
            require_read(context, id)?;
            Ok(HashSet::from([id]))
        }
        None => Ok(readable_accounts(context)?
            .into_iter()
            .map(|a| a.id)
            .collect()),
    }
}

/// Unknown and unreadable accounts get the same answer.
fn require_read(context: &ClientContext, account_id: u64) -> Result<(), ToolError> {
    let exists = AccountModel::check_account_exists(account_id).is_ok();
    if exists && context.has_permission(Some(account_id), Permission::DATA_READ) {
        Ok(())
    } else {
        Err(ToolError::new(format!(
            "Unknown account_id {account_id}; {UNKNOWN_ACCOUNT}"
        )))
    }
}

// ── Formatting ─────────────────────────────────────────────────────────────

fn iso(ms: i64) -> Option<String> {
    (ms > 0)
        .then(|| DateTime::<Utc>::from_timestamp_millis(ms))
        .flatten()
        .map(|d| d.to_rfc3339_opts(SecondsFormat::Secs, true))
}

/// Accepts `YYYY-MM-DD` (start of that day, UTC) or RFC 3339.
fn parse_date(field: &str, value: Option<&str>) -> Result<Option<i64>, ToolError> {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if let Ok(date) = NaiveDate::parse_from_str(value, "%Y-%m-%d") {
        let start = date.and_hms_opt(0, 0, 0).expect("midnight exists");
        return Ok(Some(start.and_utc().timestamp_millis()));
    }
    DateTime::parse_from_rfc3339(value)
        .map(|d| Some(d.timestamp_millis()))
        .map_err(|_| {
            ToolError::new(format!(
                "Invalid {field} '{value}'; use YYYY-MM-DD or RFC 3339 like 2024-01-31T12:00:00Z"
            ))
        })
}

/// `since` is inclusive, `before` exclusive; the index ranges are inclusive.
fn date_range(
    since: Option<&str>,
    before: Option<&str>,
) -> Result<(Option<i64>, Option<i64>), ToolError> {
    Ok((
        parse_date("since", since)?,
        parse_date("before", before)?.map(|ms| ms - 1),
    ))
}

fn clean(text: &str) -> String {
    strip_invisible(text).trim().to_string()
}

fn clean_all(values: &[String]) -> Vec<String> {
    values.iter().map(|v| clean(v)).collect()
}

/// Removes nulls, empty strings, arrays and objects.
fn prune(value: Value) -> Option<Value> {
    match value {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::Array(items) => {
            let items: Vec<Value> = items.into_iter().filter_map(prune).collect();
            (!items.is_empty()).then_some(Value::Array(items))
        }
        Value::Object(map) => {
            let map: Map<String, Value> = map
                .into_iter()
                .filter_map(|(k, v)| prune(v).map(|v| (k, v)))
                .collect();
            (!map.is_empty()).then_some(Value::Object(map))
        }
        other => Some(other),
    }
}

/// [`prune`] for a whole result, except that its top-level lists stay even
/// when empty: an empty answer has the same shape as a full one.
fn prune_result(value: Value) -> Value {
    let Value::Object(map) = value else {
        return prune(value).unwrap_or_else(|| json!({}));
    };
    Value::Object(
        map.into_iter()
            .filter_map(|(key, value)| match value {
                Value::Array(items) => Some((
                    key,
                    Value::Array(items.into_iter().filter_map(prune).collect()),
                )),
                value => prune(value).map(|value| (key, value)),
            })
            .collect(),
    )
}

/// Cuts `text` to `max` characters, marking the cut.
fn cap_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str(" […]");
    out
}

/// A page of results that fits [`MAX_RESULT_BYTES`]: items are added
/// until the budget is spent; the rest is reachable through `next_offset`.
fn paged(key: &str, items: Vec<Value>, total: u64, offset: u64) -> Value {
    let mut used = 0;
    let mut kept = Vec::new();
    let available = items.len();
    for item in items {
        let size = item.to_string().len() + 1;
        if used + size > MAX_RESULT_BYTES && !kept.is_empty() {
            break;
        }
        used += size;
        kept.push(item);
    }
    let next = offset + kept.len() as u64;
    let mut result = json!({ "total": total, key: kept });
    if next < total {
        result["next_offset"] = json!(next);
        if kept.len() < available {
            result["note"] = json!(format!(
                "Truncated to fit the response size; call again with offset {next}"
            ));
        }
    }
    result
}

/// Fetches `limit` items from `offset` on top of a page-based search.
fn window<T>(
    offset: u64,
    limit: u64,
    fetch: impl Fn(u64, u64) -> MailboxdResult<(u64, Vec<T>)>,
) -> MailboxdResult<(u64, Vec<T>)> {
    let page = offset / limit + 1;
    let skip = (offset % limit) as usize;
    let (total, mut items) = fetch(page, limit)?;
    if skip > 0 && (page * limit) < total {
        items.extend(fetch(page + 1, limit)?.1);
    }
    Ok((
        total,
        items.into_iter().skip(skip).take(limit as usize).collect(),
    ))
}

/// Deeper pages cost the index more than they help a client.
const MAX_OFFSET: u64 = 10_000;

fn offset_of(offset: Option<u64>) -> Result<u64, ToolError> {
    match offset.unwrap_or(0) {
        offset if offset <= MAX_OFFSET => Ok(offset),
        _ => Err(ToolError::new(format!(
            "offset must be at most {MAX_OFFSET}; narrow the search with filters instead"
        ))),
    }
}

fn limit_of(limit: Option<u64>, default: u64, max: u64) -> u64 {
    limit.unwrap_or(default).clamp(1, max)
}

/// Tags are facet paths; a bare word becomes a top-level tag.
fn normalise_tag(tag: &str) -> Result<String, ToolError> {
    let tag = tag.trim();
    let tag = if tag.starts_with('/') {
        tag.to_string()
    } else {
        format!("/{tag}")
    };
    if tag.len() < 2 {
        return Err(ToolError::new("Tags must not be empty"));
    }
    validate_facet(&tag)
        .map_err(|_| ToolError::new(format!("Invalid tag '{tag}'; use words separated by /")))?;
    Ok(tag)
}

// ── Tools ──────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

fn list_accounts(_: NoArgs, context: &ClientContext) -> ToolResult {
    let accounts: Vec<Value> = readable_accounts(context)?
        .into_iter()
        .map(|a| json!({ "id": a.id, "email": a.email, "name": a.account_name }))
        .collect();
    Ok(json!({ "accounts": accounts }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountArg {
    account_id: u64,
}

fn list_mailboxes(args: AccountArg, context: &ClientContext) -> ToolResult {
    require_read(context, args.account_id)?;
    let mailboxes: Vec<Value> = MailBox::list_all(args.account_id)
        .or_tool(UNKNOWN_ACCOUNT)?
        .into_iter()
        .map(|m| json!({ "id": m.id, "name": m.name, "messages": m.exists }))
        .collect();
    Ok(json!({ "mailboxes": mailboxes }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionalAccount {
    account_id: Option<u64>,
}

fn list_tags(args: OptionalAccount, context: &ClientContext) -> ToolResult {
    let accounts = scope(context, args.account_id)?;
    if accounts.is_empty() {
        return Ok(json!({ "tags": [] }));
    }
    let tags: Vec<Value> = ENVELOPE_MANAGER
        .get_all_tags(Some(accounts))
        .or_tool(UNKNOWN_ACCOUNT)?
        .into_iter()
        .map(|t| json!({ "tag": t.tag, "count": t.count }))
        .collect();
    Ok(json!({ "tags": tags }))
}

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Sort {
    #[default]
    Newest,
    Oldest,
    Relevance,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchEmailsArgs {
    query: Option<String>,
    from: Option<String>,
    to: Option<String>,
    subject: Option<String>,
    account_id: Option<u64>,
    mailbox_id: Option<u64>,
    tag: Option<String>,
    has_attachment: Option<bool>,
    since: Option<String>,
    before: Option<String>,
    #[serde(default)]
    sort: Sort,
    offset: Option<u64>,
    limit: Option<u64>,
}

fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn search_emails(args: SearchEmailsArgs, context: &ClientContext) -> ToolResult {
    let accounts = scope(context, args.account_id)?;
    let (since, before) = date_range(args.since.as_deref(), args.before.as_deref())?;
    let tags = non_empty(args.tag)
        .map(|t| normalise_tag(&t).map(|t| HashSet::from([t])))
        .transpose()?;
    let offset = offset_of(args.offset)?;
    let limit = limit_of(args.limit, 20, 50);
    if accounts.is_empty() {
        return Ok(paged("items", Vec::new(), 0, offset));
    }
    let filter = EmailSearchFilter {
        text: non_empty(args.query),
        from: non_empty(args.from),
        any_recipient: non_empty(args.to),
        subject: non_empty(args.subject),
        mailbox_ids: args.mailbox_id.map(|id| HashSet::from([id])),
        tags,
        has_attachment: args.has_attachment,
        since,
        before,
        ..Default::default()
    };
    let (sort_by, desc) = match args.sort {
        Sort::Newest => (SortBy::DATE, true),
        Sort::Oldest => (SortBy::DATE, false),
        Sort::Relevance => (SortBy::Relevance, true),
    };
    let (total, envelopes) = window(offset, limit, |page, page_size| {
        search_messages_impl(
            Some(accounts.clone()),
            EmailSearchRequest {
                filter: filter.clone(),
                page,
                page_size,
                sort_by: Some(sort_by.clone()),
                desc: Some(desc),
            },
        )
        .map(|p| (p.total_items, p.items))
    })
    .or_tool(UNKNOWN_ACCOUNT)?;
    let items = envelopes
        .into_iter()
        .map(|e| {
            let preview = readable_snippet(e.account_id, e.id.clone(), SNIPPET_CHARS)
                .unwrap_or_else(|_| snippet(&strip_invisible(&e.preview), SNIPPET_CHARS));
            json!({
                "id": e.id,
                "account_id": e.account_id,
                "thread_id": e.thread_id,
                "date": iso(e.date),
                "from": clean(&e.from),
                "subject": clean(&e.subject),
                "snippet": preview,
                "tags": e.tags,
                "attachments": (e.regular_attachment_count > 0).then_some(e.regular_attachment_count),
            })
        })
        .collect();
    Ok(paged("items", items, total, offset))
}

#[derive(Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Format {
    #[default]
    Text,
    Full,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadEmailArgs {
    account_id: u64,
    email_id: String,
    #[serde(default)]
    format: Format,
    offset: Option<usize>,
}

const UNKNOWN_EMAIL: &str = "use an id and account_id from search_emails";

fn read(args: ReadEmailArgs, context: &ClientContext) -> ToolResult {
    require_read(context, args.account_id)?;
    let email = read_email(args.account_id, args.email_id.trim().to_string()).or_tool(&format!(
        "unknown email_id in account {}; {UNKNOWN_EMAIL}",
        args.account_id
    ))?;
    let e = &email.envelope;
    let offset = args.offset.unwrap_or(0);
    let body_chars = email.text.body.chars().count();
    let text: String = email
        .text
        .body
        .chars()
        .skip(offset)
        .take(TEXT_WINDOW_CHARS)
        .collect();
    let end = offset + text.chars().count();
    let mut result = json!({
        "id": e.id,
        "account_id": e.account_id,
        "thread_id": e.thread_id,
        "mailbox": e.mailbox_name,
        "date": iso(e.date),
        "from": clean(&e.from),
        "to": clean_all(&e.to),
        "cc": clean_all(&e.cc),
        "subject": clean(&e.subject),
        "tags": e.tags.clone().unwrap_or_default(),
        "text": text,
        "signature_removed": email.text.signature_removed.then_some(true),
        "attachments": email.attachments.iter().map(|a| json!({
            "id": a.content_hash,
            "name": a.filename.as_deref().map(clean),
            "type": a.file_type,
            "size": a.size,
        })).collect::<Vec<_>>(),
    });
    if end < body_chars {
        result["next_offset"] = json!(end);
        result["note"] = json!(format!(
            "Text truncated at {TEXT_WINDOW_CHARS} characters; call again with offset {end}"
        ));
    } else if let Some(quoted) = &email.text.quoted {
        let room = TEXT_WINDOW_CHARS
            .saturating_sub(text.chars().count())
            .max(2_000);
        result["quoted"] = json!(cap_chars(quoted, room));
    }
    if args.format == Format::Full {
        result["headers"] = json!(strip_invisible(&email.raw_headers));
        if let Some(html) = &email.html {
            result["html"] = json!(cap_chars(&strip_invisible(html), TEXT_WINDOW_CHARS));
        }
    }
    Ok(result)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThreadArgs {
    account_id: u64,
    thread_id: String,
    offset: Option<u64>,
    limit: Option<u64>,
}

fn get_thread(args: ThreadArgs, context: &ClientContext) -> ToolResult {
    require_read(context, args.account_id)?;
    let offset = offset_of(args.offset)?;
    let limit = limit_of(args.limit, 20, 50);
    let thread_id = args.thread_id.trim().to_string();
    let (total, envelopes) = window(offset, limit, |page, page_size| {
        ENVELOPE_MANAGER
            .list_thread_envelopes(args.account_id, &thread_id, page, page_size, false)
            .map(|p| (p.total_items, p.items))
    })
    .or_tool(UNKNOWN_EMAIL)?;
    if total == 0 {
        return Err(ToolError::new(format!(
            "Unknown thread_id in account {}; use a thread_id from search_emails",
            args.account_id
        )));
    }
    let messages = envelopes
        .into_iter()
        .map(|e| {
            let text = read_email(e.account_id, e.id.clone())
                .map(|email| cap_chars(&email.text.body, THREAD_TEXT_CHARS))
                .unwrap_or_default();
            json!({
                "id": e.id,
                "date": iso(e.date),
                "from": clean(&e.from),
                "to": clean_all(&e.to),
                "subject": clean(&e.subject),
                "text": text,
                "attachments": (e.regular_attachment_count > 0).then_some(e.regular_attachment_count),
            })
        })
        .collect();
    Ok(paged("messages", messages, total, offset))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchAttachmentsArgs {
    query: Option<String>,
    name: Option<String>,
    from: Option<String>,
    extension: Option<String>,
    content_type: Option<String>,
    account_id: Option<u64>,
    since: Option<String>,
    before: Option<String>,
    offset: Option<u64>,
    limit: Option<u64>,
}

fn search_attachments(args: SearchAttachmentsArgs, context: &ClientContext) -> ToolResult {
    let accounts = scope(context, args.account_id)?;
    let (since, before) = date_range(args.since.as_deref(), args.before.as_deref())?;
    let offset = offset_of(args.offset)?;
    let limit = limit_of(args.limit, 20, 100);
    if accounts.is_empty() {
        return Ok(paged("items", Vec::new(), 0, offset));
    }
    let filter = AttachmentSearchFilter {
        text: non_empty(args.query),
        attachment_name: non_empty(args.name),
        from: non_empty(args.from),
        attachment_extension: non_empty(args.extension)
            .map(|e| e.trim_start_matches('.').to_lowercase()),
        attachment_content_type: non_empty(args.content_type),
        since,
        before,
        ..Default::default()
    };
    let (total, attachments) = window(offset, limit, |page, page_size| {
        search_attachment_impl(
            Some(accounts.clone()),
            AttachmentSearchRequest::new(filter.clone(), page, page_size, None, Some(true)),
        )
        .map(|p| (p.total_items, p.items))
    })
    .or_tool(UNKNOWN_ACCOUNT)?;
    let items = attachments
        .into_iter()
        .map(|a| {
            json!({
                "id": a.content_hash,
                "email_id": a.envelope_id,
                "account_id": a.account_id,
                "name": a.name.as_deref().map(clean),
                "type": a.content_type,
                "size": a.size,
                "date": iso(a.date),
                "from": clean(&a.from),
                "subject": clean(&a.subject),
            })
        })
        .collect();
    Ok(paged("items", items, total, offset))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SenderStatsArgs {
    account_id: Option<u64>,
    since: Option<String>,
    before: Option<String>,
    limit: Option<u64>,
}

fn sender_stats(args: SenderStatsArgs, context: &ClientContext) -> ToolResult {
    let accounts = scope(context, args.account_id)?;
    let (since, before) = date_range(args.since.as_deref(), args.before.as_deref())?;
    let limit = limit_of(args.limit, 20, 100) as usize;
    let senders: Vec<Value> = ENVELOPE_MANAGER
        .top_senders(&accounts, since, before, limit)
        .or_tool(UNKNOWN_ACCOUNT)?
        .into_iter()
        .map(|g| json!({ "sender": clean(&g.key), "count": g.count }))
        .collect();
    Ok(json!({ "senders": senders }))
}

fn archive_stats(args: OptionalAccount, context: &ClientContext) -> ToolResult {
    let accounts = scope(context, args.account_id)?;
    if accounts.is_empty() {
        return Ok(json!({
            "accounts": 0,
            "emails": 0,
            "attachments": 0,
            "total_size_bytes": 0,
            "emails_with_attachments": 0,
            "top_accounts": [],
            "last_30_days": [],
        }));
    }
    let ids = Some(accounts.clone());
    let stats = ENVELOPE_MANAGER
        .get_dashboard_stats(&ids)
        .or_tool(UNKNOWN_ACCOUNT)?;
    let emails = ENVELOPE_MANAGER
        .total_emails(&ids)
        .or_tool(UNKNOWN_ACCOUNT)?;
    let attachments = ATTACHMENT_MANAGER
        .total_attachments(&ids)
        .or_tool(UNKNOWN_ACCOUNT)?;
    let per_day: Vec<Value> = stats
        .recent_activity
        .iter()
        .filter(|b| b.count > 0)
        .map(|b| json!({ "date": iso(b.timestamp_ms).map(|d| d[..10].to_string()), "count": b.count }))
        .collect();
    let per_account: Vec<Value> = stats
        .top_accounts
        .iter()
        .map(|g| json!({ "account_id": g.account_id, "email": g.key, "emails": g.count }))
        .collect();
    Ok(json!({
        "accounts": accounts.len(),
        "emails": emails,
        "attachments": attachments,
        "total_size_bytes": stats.total_size_bytes,
        "emails_with_attachments": stats.with_attachment_count,
        "top_accounts": per_account,
        "last_30_days": per_day,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TagArgs {
    account_id: u64,
    email_ids: Vec<String>,
    tags: Vec<String>,
}

async fn tag(arguments: Value, context: &ClientContext, action: TagAction) -> ToolResult {
    let args: TagArgs = parse(arguments)?;
    require_read(context, args.account_id)?;
    if !context.has_permission(Some(args.account_id), Permission::DATA_MANAGE) {
        return Err(ToolError::new(format!(
            "Tagging needs the data:manage permission on account {}; ask an administrator",
            args.account_id
        )));
    }
    if args.email_ids.is_empty() || args.email_ids.len() > MAX_TAGGED_EMAILS {
        return Err(ToolError::new(format!(
            "email_ids must contain 1 to {MAX_TAGGED_EMAILS} ids"
        )));
    }
    if args.tags.is_empty() || args.tags.len() > 20 {
        return Err(ToolError::new("tags must contain 1 to 20 tags"));
    }
    let tags = args
        .tags
        .iter()
        .map(|t| normalise_tag(t))
        .collect::<Result<Vec<_>, _>>()?;
    let ids: Vec<String> = args
        .email_ids
        .iter()
        .map(|id| id.trim().to_string())
        .collect();
    for id in &ids {
        let found = ENVELOPE_MANAGER
            .get_envelope_by_id(args.account_id, id)
            .or_tool(UNKNOWN_EMAIL)?;
        if found.is_none() {
            return Err(ToolError::new(format!(
                "Unknown email_id {id} in account {}; {UNKNOWN_EMAIL}",
                args.account_id
            )));
        }
    }
    let count = ids.len();
    ENVELOPE_MANAGER
        .update_envelope_tags(TagsRequest {
            updates: HashMap::from([(args.account_id, ids)]),
            tags: tags.clone(),
            action,
        })
        .await
        .or_tool(UNKNOWN_EMAIL)?;
    Ok(json!({ "updated": count, "tags": tags }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_runs_only_a_few_tool_calls_at_once() {
        let held: Vec<_> = (0..MAX_RUNNING_PER_USER)
            .map(|_| running_slot(4242).expect("free slot"))
            .collect();
        assert!(running_slot(4242).is_none());
        assert!(running_slot(4243).is_some(), "other users are not affected");
        drop(held);
        assert!(running_slot(4242).is_some());
    }

    #[test]
    fn empty_fields_are_pruned_but_zero_and_false_stay() {
        let value =
            json!({ "a": null, "b": "", "c": [], "d": {}, "e": 0, "f": false, "g": [null, "x"] });
        assert_eq!(
            prune(value),
            Some(json!({ "e": 0, "f": false, "g": ["x"] }))
        );
    }

    #[test]
    fn a_result_keeps_its_top_level_lists_when_empty() {
        let value = json!({ "total": 0, "items": [], "note": "", "nested": { "list": [] } });
        assert_eq!(prune_result(value), json!({ "total": 0, "items": [] }));
        assert_eq!(
            prune_result(json!({ "items": [{ "id": "a", "tags": [] }] })),
            json!({ "items": [{ "id": "a" }] })
        );
    }

    #[test]
    fn before_is_exclusive_and_dates_accept_two_formats() {
        let (since, before) = date_range(Some("2024-01-02"), Some("2024-01-03T00:00:00Z")).unwrap();
        assert_eq!(since, Some(1_704_153_600_000));
        assert_eq!(before, Some(1_704_240_000_000 - 1));
        assert!(date_range(Some("yesterday"), None).is_err());
    }

    #[test]
    fn a_page_is_cut_to_the_size_budget() {
        let big = "x".repeat(MAX_RESULT_BYTES / 2);
        let items = vec![json!(big), json!(big), json!(big)];
        let page = paged("items", items, 10, 4);
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["next_offset"], json!(5));
        assert!(page["note"].as_str().unwrap().contains("offset 5"));
    }
}
