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

//! An archived email prepared for AI clients: sanitised plain text with
//! the quoted history apart, plus HTML and raw headers on request.

use mail_parser::{Message, MessageParser, PartKind};

use crate::{
    account::migration::AccountModel,
    envelope::extractor::reattach_eml_content,
    error::{code::ErrorCode, MailboxdResult},
    message::content::{full_content, AttachmentInfo},
    raise_error,
    store::envelope::Envelope,
    utils::mail_text::{html_to_safe_text, snippet, split_reply, strip_invisible, ReadableText},
};

/// Raw headers beyond this size are cut; they are diagnostics, not content.
const MAX_HEADER_BYTES: usize = 32 * 1024;

pub struct ReadableEmail {
    pub envelope: Envelope,
    pub text: ReadableText,
    /// HTML with remote content removed.
    pub html: Option<String>,
    pub raw_headers: String,
    /// Attachments shown to the user, inline images with a Content-ID excluded.
    pub attachments: Vec<AttachmentInfo>,
}

pub fn read_email(account_id: u64, envelope_id: String) -> MailboxdResult<ReadableEmail> {
    AccountModel::check_account_exists(account_id)?;
    let (envelope, eml) = reattach_eml_content(account_id, envelope_id)?;
    let message = MessageParser::default().parse(&eml).ok_or_else(|| {
        raise_error!(
            "Failed to parse EML data — the message may be corrupted.".into(),
            ErrorCode::InternalError
        )
    })?;

    let text = readable_text(&message);
    let content = full_content(&message, true);
    Ok(ReadableEmail {
        envelope,
        text,
        html: content.html,
        raw_headers: raw_headers(&eml),
        attachments: content.attachments.unwrap_or_default(),
    })
}

/// The sender's own text of an email, without quoted history or
/// signature, as a one-line preview.
pub fn readable_snippet(
    account_id: u64,
    envelope_id: String,
    max_chars: usize,
) -> MailboxdResult<String> {
    let (_, eml) = reattach_eml_content(account_id, envelope_id)?;
    let Some(message) = MessageParser::default().parse(&eml) else {
        return Ok(String::new());
    };
    Ok(snippet(&readable_text(&message).body, max_chars))
}

fn readable_text(message: &Message<'_>) -> ReadableText {
    // A real text/plain part is what the sender wrote for plain clients;
    // mail-parser's own HTML conversion would keep hidden content.
    let plain = message
        .text_body()
        .next()
        .filter(|part| matches!(part.kind(), PartKind::Text))
        .and_then(|part| part.text().map(|t| t.into_owned()))
        .filter(|t| !t.trim().is_empty());
    let body = match plain {
        Some(text) => strip_invisible(&text.replace("\r\n", "\n")),
        None => message
            .body_html(0)
            .map(|html| html_to_safe_text(&html))
            .unwrap_or_default(),
    };
    split_reply(&body)
}

fn raw_headers(eml: &[u8]) -> String {
    let end = find(eml, b"\r\n\r\n")
        .or_else(|| find(eml, b"\n\n"))
        .unwrap_or(eml.len())
        .min(MAX_HEADER_BYTES);
    strip_invisible(&String::from_utf8_lossy(&eml[..end]).replace("\r\n", "\n"))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}
