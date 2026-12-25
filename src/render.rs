use crate::cache::{self, CachedFeedIcon, SharedCache};
use crate::client::{self, PluginConfig};
use crate::icons;
use crate::models::{Entry, SortMode, StatusFilter};
use std::collections::HashMap;
use wox_plugin::{
    Context, CopyParams, OpenUrlOption, QueryRefinement, QueryRefinementOption, QueryResult,
    QueryResultAction, QueryResultPayload, QueryResultRestore, QueryResultTail, RefreshQueryParam,
    ResultPayloadType, ShowToastMsgOption, UpdatableResult, WoxApi, WoxImage, WoxImageType,
    WoxPreview,
};

const MAX_HTML_INPUT_BYTES: usize = 64 * 1024;
const MAX_PREVIEW_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone)]
pub struct QueryLabels {
    pub tail_unread: String,
    pub tail_read: String,
    pub action_open_original: String,
    pub action_preview_article: String,
    pub action_hide_preview: String,
    pub action_open_miniflux: String,
    pub action_mark_read: String,
    pub action_mark_unread: String,
    pub action_star: String,
    pub action_unstar: String,
    pub action_copy_link: String,
}

impl QueryLabels {
    pub fn load(ctx: &Context, api: &WoxApi) -> Self {
        Self {
            tail_unread: tr(ctx, api, "tail_unread", "Unread"),
            tail_read: tr(ctx, api, "tail_read", "Read"),
            action_open_original: tr(ctx, api, "action_open_original", "Open Original"),
            action_preview_article: tr(ctx, api, "action_preview_article", "Preview Article"),
            action_hide_preview: tr(ctx, api, "action_hide_preview", "Hide Preview"),
            action_open_miniflux: tr(ctx, api, "action_open_miniflux", "Open in Miniflux"),
            action_mark_read: tr(ctx, api, "action_mark_read", "Mark as Read"),
            action_mark_unread: tr(ctx, api, "action_mark_unread", "Mark as Unread"),
            action_star: tr(ctx, api, "action_star", "Star"),
            action_unstar: tr(ctx, api, "action_unstar", "Unstar"),
            action_copy_link: tr(ctx, api, "action_copy_link", "Copy Link"),
        }
    }
}

#[derive(Debug, Clone)]
struct EntryMeta {
    id: i64,
    status: String,
    url: String,
    feed_id: i64,
    starred: bool,
}

impl EntryMeta {
    fn from_entry(entry: &Entry) -> Self {
        Self {
            id: entry.id,
            status: entry.status.clone(),
            url: entry.url.clone(),
            feed_id: entry.feed.id,
            starred: entry.starred,
        }
    }

    fn is_unread(&self) -> bool {
        self.status.eq_ignore_ascii_case("unread")
    }
}

pub fn tr(ctx: &Context, api: &WoxApi, key: &str, fallback: &str) -> String {
    let val = api.get_translation(ctx, key);
    if val.is_empty() || val == key {
        fallback.to_string()
    } else {
        val
    }
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    let cleaned: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if cleaned.is_empty() || cleaned.len() % 4 != 0 {
        return None;
    }

    let mut out = Vec::with_capacity(cleaned.len() / 4 * 3);
    for (i, chunk) in cleaned.chunks_exact(4).enumerate() {
        let is_last = i + 1 == cleaned.len() / 4;
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let c = if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return None;
            }
            None
        } else {
            Some(val(chunk[2])?)
        };
        let d = if chunk[3] == b'=' {
            if !is_last {
                return None;
            }
            None
        } else {
            Some(val(chunk[3])?)
        };

        out.push((a << 2) | (b >> 4));
        if let Some(c_val) = c {
            out.push((b << 4) | (c_val >> 2));
            if let Some(d_val) = d {
                out.push((c_val << 6) | d_val);
            }
        }
    }

    Some(out)
}

pub fn feed_icon_to_wox_image(icon: Option<&CachedFeedIcon>) -> WoxImage {
    let fallback = || WoxImage::relative_path("images/app.svg");
    let Some(icon) = icon else {
        return fallback();
    };
    let trimmed = icon.data.trim();
    if trimmed.is_empty() {
        return fallback();
    }

    let mime_lower = icon.mime_type.trim().to_ascii_lowercase();
    let data_lower = trimmed.to_ascii_lowercase();
    let is_svg = mime_lower.contains("svg")
        || data_lower.starts_with("image/svg+xml")
        || data_lower.starts_with("data:image/svg+xml");

    if is_svg {
        let payload = if let Some(idx) = data_lower.find(";base64,") {
            &trimmed[idx + ";base64,".len()..]
        } else {
            trimmed
        };
        if let Some(bytes) = decode_base64(payload) {
            if let Ok(svg) = String::from_utf8(bytes) {
                if svg.to_ascii_lowercase().contains("<svg") {
                    return WoxImage::svg(svg);
                }
            }
        }
        return fallback();
    }

    let data_uri = if data_lower.starts_with("data:") {
        trimmed.to_string()
    } else if data_lower.contains(";base64,") {
        format!("data:{trimmed}")
    } else if !icon.mime_type.trim().is_empty() {
        format!("data:{};base64,{trimmed}", icon.mime_type.trim())
    } else {
        return fallback();
    };

    WoxImage {
        image_type: WoxImageType::Base64,
        image_data: data_uri,
    }
}

pub fn feed_icon_to_widget_icon(icon: Option<&CachedFeedIcon>) -> String {
    let image = feed_icon_to_wox_image(icon);
    match image.image_type {
        WoxImageType::RelativePath => format!("relative:{}", image.image_data),
        WoxImageType::Svg => format!("svg:{}", image.image_data),
        WoxImageType::Base64 => format!("base64:{}", image.image_data),
        WoxImageType::Url => format!("url:{}", image.image_data),
        WoxImageType::AbsolutePath => format!("absolute:{}", image.image_data),
        WoxImageType::Emoji => format!("emoji:{}", image.image_data),
        WoxImageType::Theme => format!("theme:{}", image.image_data),
        _ => "relative:images/app.svg".to_string(),
    }
}

pub fn format_date(published_at: &str) -> String {
    let trimmed = published_at.trim();
    if trimmed.len() >= 10 && trimmed.is_char_boundary(10) {
        let prefix = &trimmed[..10];
        if prefix
            .bytes()
            .enumerate()
            .all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() })
        {
            return prefix.to_string();
        }
    }
    trimmed.to_string()
}

pub fn format_short_date(published_at: &str) -> String {
    let date = format_date(published_at);
    if date.len() == 10 && date.is_char_boundary(5) && date.as_bytes()[4] == b'-' {
        date[5..10].to_string()
    } else {
        date
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parse_rfc3339_secs(input: &str) -> Option<i64> {
    let b = input.trim().as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let parse_num = |start: usize, end: usize| -> Option<i64> {
        std::str::from_utf8(&b[start..end]).ok()?.parse::<i64>().ok()
    };
    let year = parse_num(0, 4)?;
    let month = parse_num(5, 7)?;
    let day = parse_num(8, 10)?;
    let hour = parse_num(11, 13)?;
    let min = parse_num(14, 16)?;
    let sec = parse_num(17, 19)?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    let mut rest = &b[19..];
    if rest.first() == Some(&b'.') {
        rest = &rest[1..];
        let frac_len = rest.iter().take_while(|c| c.is_ascii_digit()).count();
        rest = &rest[frac_len..];
    }
    let offset_secs: i64 = match rest.first() {
        None | Some(b'Z') | Some(b'z') => 0,
        Some(sign @ (b'+' | b'-')) => {
            if rest.len() < 6 || rest[3] != b':' {
                return None;
            }
            let oh = std::str::from_utf8(&rest[1..3]).ok()?.parse::<i64>().ok()?;
            let om = std::str::from_utf8(&rest[4..6]).ok()?.parse::<i64>().ok()?;
            let total = oh * 3600 + om * 60;
            if *sign == b'+' {
                total
            } else {
                -total
            }
        }
        _ => return None,
    };

    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + min * 60 + sec - offset_secs)
}

#[cfg(test)]
pub fn parse_rfc3339_secs_for_test(input: &str) -> Option<i64> {
    parse_rfc3339_secs(input)
}

pub fn format_relative_time(published_at: &str, now_secs: u64) -> String {
    let Some(ts) = parse_rfc3339_secs(published_at) else {
        return format_short_date(published_at);
    };
    if ts < 0 {
        return format_short_date(published_at);
    }
    let diff = now_secs.saturating_sub(ts as u64);
    if diff < 60 {
        "now".to_string()
    } else if diff < 3_600 {
        format!("{}m", diff / 60)
    } else if diff < 86_400 {
        format!("{}h", diff / 3_600)
    } else if diff < 7 * 86_400 {
        format!("{}d", diff / 86_400)
    } else {
        format_short_date(published_at)
    }
}

pub fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    let mut end = max_bytes;
    while !input.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n\n…", input[..end].trim_end())
}

pub fn truncate_html_for_preview(html: &str, max_bytes: usize) -> &str {
    if html.len() <= max_bytes {
        return html;
    }
    let mut end = max_bytes;
    while !html.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &html[..end];
    if let Some(last_open) = slice.rfind('<') {
        let last_close = slice.rfind('>');
        if last_close.is_none_or(|c| last_open > c) {
            return &slice[..last_open];
        }
    }
    slice
}

fn parse_delimited(s: &str, open: u8, close: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.first().copied() != Some(open) {
        return None;
    }
    let mut depth = 0usize;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if b == b'\\' {
            escaped = true;
            continue;
        }
        if b == open {
            depth += 1;
        } else if b == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// Parses `![alt](url)` starting at index 0 of `s`.
/// Returns `(total_consumed_bytes, raw_image_markdown)`.
fn parse_markdown_image(s: &str) -> Option<(usize, &str)> {
    if !s.starts_with("![") {
        return None;
    }
    let alt_end = 1 + parse_delimited(&s[1..], b'[', b']')?;
    let rest = &s[alt_end + 1..];
    let url_end = parse_delimited(rest, b'(', b')')?;
    let total = alt_end + 1 + url_end + 1;
    Some((total, &s[..total]))
}

/// Parses `[![alt](img_url)](link_url)` starting at index 0 of `s`.
/// Returns `(total_consumed_bytes, raw_image_markdown)`.
fn parse_linked_markdown_image(s: &str) -> Option<(usize, &str)> {
    if !s.starts_with("[![") {
        return None;
    }
    let outer_bracket_end = parse_delimited(s, b'[', b']')?;
    let inner = &s[1..outer_bracket_end];
    let (img_len, img_md) = parse_markdown_image(inner)?;
    if inner[img_len..].trim().is_empty() {
        let after_bracket = &s[outer_bracket_end + 1..];
        let link_end = parse_delimited(after_bracket, b'(', b')')?;
        let total = outer_bracket_end + 1 + link_end + 1;
        Some((total, img_md))
    } else {
        None
    }
}

fn push_standalone_image(out: &mut String, img_md: &str) {
    let trimmed = out.trim_end_matches([' ', '\t']);
    out.truncate(trimmed.len());
    if !out.is_empty() {
        if out.ends_with("\n\n") {
            // already separated by a blank line
        } else if out.ends_with('\n') {
            out.push('\n');
        } else {
            out.push_str("\n\n");
        }
    }
    out.push_str(img_md);
    out.push_str("\n\n");
}

/// Ensures every Markdown image (including linked images `[![alt](img)](link)`)
/// sits in its own standalone paragraph so Wox's Markdown renderer promotes it
/// to a native image block instead of falling back to an inline `🖼` placeholder.
pub fn normalize_markdown_images(md: &str) -> String {
    let mut out = String::with_capacity(md.len() + 32);
    let mut in_fence: Option<u8> = None;
    let mut after_image = false;

    for raw_line in md.lines() {
        let trimmed_start = raw_line.trim_start();
        let fence_char = if trimmed_start.starts_with("```") {
            Some(b'`')
        } else if trimmed_start.starts_with("~~~") {
            Some(b'~')
        } else {
            None
        };

        if let Some(ch) = fence_char {
            if in_fence == Some(ch) {
                in_fence = None;
            } else if in_fence.is_none() {
                in_fence = Some(ch);
            }
            out.push_str(raw_line);
            out.push('\n');
            after_image = false;
            continue;
        }

        if in_fence.is_some() {
            out.push_str(raw_line);
            out.push('\n');
            continue;
        }

        if !raw_line.contains("![") {
            if after_image && raw_line.trim().is_empty() {
                continue;
            }
            out.push_str(raw_line);
            out.push('\n');
            after_image = false;
            continue;
        }

        let mut i = 0;
        let mut line_emitted_image = false;
        while i < raw_line.len() {
            let rest = &raw_line[i..];
            if let Some((consumed, img_md)) = parse_linked_markdown_image(rest) {
                push_standalone_image(&mut out, img_md);
                i += consumed;
                line_emitted_image = true;
                after_image = true;
                continue;
            }
            if let Some((consumed, img_md)) = parse_markdown_image(rest) {
                push_standalone_image(&mut out, img_md);
                i += consumed;
                line_emitted_image = true;
                after_image = true;
                continue;
            }
            let ch = rest.chars().next().unwrap();
            if after_image && (ch == ' ' || ch == '\t') {
                i += ch.len_utf8();
                continue;
            }
            out.push(ch);
            i += ch.len_utf8();
            after_image = false;
        }

        if !line_emitted_image || !after_image {
            out.push('\n');
            after_image = false;
        }
    }

    // Collapse runs of 3+ newlines into a single blank line.
    let mut collapsed = String::with_capacity(out.len());
    let mut newline_run = 0usize;
    for ch in out.chars() {
        if ch == '\n' {
            newline_run += 1;
            if newline_run <= 2 {
                collapsed.push(ch);
            }
        } else {
            newline_run = 0;
            collapsed.push(ch);
        }
    }
    collapsed.trim().to_string()
}

pub fn html_to_markdown(html: &str) -> String {
    let trimmed_html = truncate_html_for_preview(html, MAX_HTML_INPUT_BYTES);
    let converted = htmd::convert(trimmed_html).unwrap_or_else(|_| trimmed_html.to_string());
    let normalized = normalize_markdown_images(converted.trim());
    truncate_utf8(&normalized, MAX_PREVIEW_BYTES)
}

fn build_entry_markdown_with_body(entry: &Entry, body: &str) -> String {
    let mut meta_parts = Vec::new();
    if !entry.feed.title.is_empty() {
        meta_parts.push(entry.feed.title.clone());
    }
    if !entry.author.is_empty() {
        meta_parts.push(entry.author.clone());
    }
    let date = format_date(&entry.published_at);
    if !date.is_empty() {
        meta_parts.push(date);
    }
    if entry.reading_time > 0 {
        meta_parts.push(format!("{} min", entry.reading_time));
    }

    let mut md = format!("# {}\n", entry.title);
    if !meta_parts.is_empty() {
        md.push_str(&format!("\n*{}*\n", meta_parts.join(" · ")));
    }
    if !body.is_empty() {
        md.push_str("\n---\n\n");
        md.push_str(body);
    }
    md
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn build_entry_markdown(entry: &Entry) -> String {
    let body = html_to_markdown(&entry.content);
    build_entry_markdown_with_body(entry, &body)
}

pub fn build_entry_markdown_cached(entry: &Entry, cache: &SharedCache) -> String {
    let body = cache
        .lock()
        .unwrap()
        .get_or_insert_markdown(entry.id, entry.content.len(), || {
            html_to_markdown(&entry.content)
        });
    build_entry_markdown_with_body(entry, &body)
}

pub fn build_entry_subtitle(entry: &Entry) -> String {
    let mut parts = Vec::with_capacity(3);
    if !entry.feed.title.is_empty() {
        parts.push(entry.feed.title.clone());
    }
    let short_date = format_short_date(&entry.published_at);
    if !short_date.is_empty() {
        parts.push(short_date);
    }
    if entry.reading_time > 0 {
        parts.push(format!("{} min", entry.reading_time));
    }
    parts.join(" · ")
}

pub fn build_entry_tails(
    labels: &QueryLabels,
    starred: bool,
    is_unread: bool,
    filter: StatusFilter,
) -> Vec<QueryResultTail> {
    if starred {
        let mut tail = QueryResultTail::text("★");
        tail.text_category = "warning".to_string();
        return vec![tail];
    }

    if filter != StatusFilter::Unread && is_unread {
        let mut tail = QueryResultTail::text(labels.tail_unread.clone());
        tail.text_category = "success".to_string();
        return vec![tail];
    }

    if filter == StatusFilter::Unread && !is_unread {
        return vec![QueryResultTail::text(labels.tail_read.clone())];
    }

    Vec::new()
}

fn build_entry_actions(
    ctx: &Context,
    api: &WoxApi,
    config: &PluginConfig,
    meta: &EntryMeta,
    labels: &QueryLabels,
    result_id: &str,
    filter: StatusFilter,
    show_preview: bool,
    platform: &str,
    cache: &SharedCache,
) -> Vec<QueryResultAction> {
    let mut actions = Vec::with_capacity(6);

    // 1. Open Original (Default)
    let open_url = meta.url.clone();
    let open_cfg = config.clone();
    let open_entry_id = meta.id;
    let open_was_unread = meta.is_unread();
    let open_cache = cache.clone();
    let open_action = api
        .action(ctx, labels.action_open_original.clone(), move |ctx, api, _| {
            api.open_url(ctx, OpenUrlOption::new(&open_url));
            if open_cfg.auto_mark_read_on_open && open_was_unread {
                if client::set_entry_status(ctx, api, &open_cfg, open_entry_id, "read").is_ok() {
                    open_cache
                        .lock()
                        .unwrap()
                        .apply_status_change(open_entry_id, "read");
                    cache::sync_unread_disk_cache(ctx, api, &open_cache, &open_cfg.base_url);
                }
            }
        })
        .with_icon(WoxImage::svg(icons::ACTION_OPEN_SVG))
        .with_default(true);
    actions.push(open_action);

    // 2. Toggle list-level Preview (Split Preview <-> Title Only)
    let preview_label = if show_preview {
        labels.action_hide_preview.clone()
    } else {
        labels.action_preview_article.clone()
    };
    let preview_cache = cache.clone();
    let toggle_preview_action = api
        .action(ctx, preview_label, move |ctx, api, _| {
            preview_cache
                .lock()
                .unwrap()
                .set_preview_override(Some(!show_preview));
            api.refresh_query(
                ctx,
                RefreshQueryParam::default().preserve_selected_index(true),
            );
        })
        .with_icon(WoxImage::svg(icons::ACTION_PREVIEW_SVG))
        .with_prevent_hide(true)
        .with_hotkey(primary_hotkey(platform, "l"));
    actions.push(toggle_preview_action);

    // 2. Open in Miniflux
    let miniflux_url = config.miniflux_entry_url(meta.feed_id, meta.id);
    let open_miniflux_action = api
        .action(ctx, labels.action_open_miniflux.clone(), move |ctx, api, _| {
            api.open_url(ctx, OpenUrlOption::new(&miniflux_url));
        })
        .with_icon(WoxImage::svg(icons::ACTION_POPUP_SVG));
    actions.push(open_miniflux_action);

    // 3. Mark as Read / Unread (in-place update)
    let status_label = if meta.is_unread() {
        labels.action_mark_read.clone()
    } else {
        labels.action_mark_unread.clone()
    };
    let status_icon = if meta.is_unread() {
        icons::ACTION_MARK_READ_SVG
    } else {
        icons::ACTION_MARK_UNREAD_SVG
    };
    let status_cfg = config.clone();
    let status_meta = meta.clone();
    let status_labels = labels.clone();
    let status_result_id = result_id.to_string();
    let status_platform = platform.to_string();
    let status_cache = cache.clone();
    let toggle_status_action = api
        .action(ctx, status_label, move |ctx, api, _| {
            let next_status = if status_meta.is_unread() {
                "read"
            } else {
                "unread"
            };
            match client::set_entry_status(ctx, api, &status_cfg, status_meta.id, next_status) {
                Ok(()) => {
                    status_cache
                        .lock()
                        .unwrap()
                        .apply_status_change(status_meta.id, next_status);
                    cache::sync_unread_disk_cache(ctx, api, &status_cache, &status_cfg.base_url);
                    if filter == StatusFilter::Unread && next_status == "read" {
                        api.refresh_query(
                            ctx,
                            RefreshQueryParam::default().preserve_selected_index(true),
                        );
                        api.show_toast_msg(
                            ctx,
                            ShowToastMsgOption::new(tr(
                                ctx,
                                api,
                                "msg_marked_read",
                                "Marked as read",
                            )),
                        );
                    } else {
                        let mut updated = status_meta.clone();
                        updated.status = next_status.to_string();
                        let update = UpdatableResult::new(&status_result_id)
                            .with_tails(build_entry_tails(
                                &status_labels,
                                updated.starred,
                                updated.is_unread(),
                                filter,
                            ))
                            .with_actions(build_entry_actions(
                                ctx,
                                api,
                                &status_cfg,
                                &updated,
                                &status_labels,
                                &status_result_id,
                                filter,
                                show_preview,
                                &status_platform,
                                &status_cache,
                            ));
                        api.update_result(ctx, update);
                        let msg = if next_status == "read" {
                            tr(ctx, api, "msg_marked_read", "Marked as read")
                        } else {
                            tr(ctx, api, "msg_marked_unread", "Marked as unread")
                        };
                        api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
                    }
                }
                Err(err) => {
                    api.show_toast_msg(ctx, ShowToastMsgOption::new(err));
                }
            }
        })
        .with_icon(WoxImage::svg(status_icon))
        .with_prevent_hide(true)
        .with_hotkey(primary_hotkey(platform, "m"));
    actions.push(toggle_status_action);

    // 4. Star / Unstar (in-place update)
    let star_label = if meta.starred {
        labels.action_unstar.clone()
    } else {
        labels.action_star.clone()
    };
    let star_icon = if meta.starred {
        icons::ACTION_UNSTAR_SVG
    } else {
        icons::ACTION_STAR_SVG
    };
    let star_cfg = config.clone();
    let star_meta = meta.clone();
    let star_labels = labels.clone();
    let star_result_id = result_id.to_string();
    let star_platform = platform.to_string();
    let star_cache = cache.clone();
    let toggle_star_action = api
        .action(ctx, star_label, move |ctx, api, _| {
            match client::toggle_bookmark(ctx, api, &star_cfg, star_meta.id) {
                Ok(()) => {
                    let mut updated = star_meta.clone();
                    updated.starred = !updated.starred;
                    star_cache
                        .lock()
                        .unwrap()
                        .apply_star_toggle(star_meta.id, updated.starred);
                    cache::sync_unread_disk_cache(ctx, api, &star_cache, &star_cfg.base_url);
                    let update = UpdatableResult::new(&star_result_id)
                        .with_tails(build_entry_tails(
                            &star_labels,
                            updated.starred,
                            updated.is_unread(),
                            filter,
                        ))
                        .with_actions(build_entry_actions(
                            ctx,
                            api,
                            &star_cfg,
                            &updated,
                            &star_labels,
                            &star_result_id,
                            filter,
                            show_preview,
                            &star_platform,
                            &star_cache,
                        ));
                    api.update_result(ctx, update);
                    let msg = if updated.starred {
                        tr(ctx, api, "msg_starred", "Entry starred")
                    } else {
                        tr(ctx, api, "msg_unstarred", "Entry unstarred")
                    };
                    api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
                }
                Err(err) => {
                    api.show_toast_msg(ctx, ShowToastMsgOption::new(err));
                }
            }
        })
        .with_icon(WoxImage::svg(star_icon))
        .with_prevent_hide(true)
        .with_hotkey(primary_hotkey(platform, "s"));
    actions.push(toggle_star_action);

    // 5. Copy Link
    let copy_url = meta.url.clone();
    let copy_action = api
        .action(ctx, labels.action_copy_link.clone(), move |ctx, api, _| {
            api.copy(ctx, CopyParams::text(&copy_url));
            api.show_toast_msg(
                ctx,
                ShowToastMsgOption::new(tr(ctx, api, "msg_copied_link", "Link copied")),
            );
        })
        .with_icon(WoxImage::svg(icons::ACTION_COPY_SVG));
    actions.push(copy_action);

    actions
}

pub fn build_authorize_host_result(
    ctx: &Context,
    api: &WoxApi,
    host: &str,
    cache: &SharedCache,
) -> QueryResult {
    let host_owned = host.to_string();
    let auth_cache = cache.clone();
    let action = api
        .action(
            ctx,
            tr(ctx, api, "action_authorize_host", "Authorize Host"),
            move |ctx, api, _| match client::request_network_permission(ctx, api, &host_owned) {
                Ok(()) => {
                    auth_cache
                        .lock()
                        .unwrap()
                        .set_authorized_host(Some(host_owned.clone()));
                    api.refresh_query(ctx, RefreshQueryParam::default());
                }
                Err(err) => {
                    api.show_toast_msg(ctx, ShowToastMsgOption::new(err));
                }
            },
        )
        .with_icon(WoxImage::svg(icons::ACTION_OPEN_SVG))
        .with_default(true)
        .with_prevent_hide(true);

    let subtitle = tr(
        ctx,
        api,
        "auth_host_subtitle",
        "Press Enter to allow network access to {host}",
    )
    .replace("{host}", host);

    QueryResult::new(tr(ctx, api, "auth_host_title", "Authorize Miniflux Server"))
        .with_subtitle(subtitle)
        .with_icon(WoxImage::relative_path("images/app.svg"))
        .with_actions(vec![action])
}

pub fn build_entry_result(
    ctx: &Context,
    api: &WoxApi,
    config: &PluginConfig,
    entry: &Entry,
    labels: &QueryLabels,
    filter: StatusFilter,
    show_preview: bool,
    platform: &str,
    cache: &SharedCache,
    feed_icon: Option<&CachedFeedIcon>,
) -> QueryResult {
    let result_id = format!("mf-entry-{}", entry.id);
    let identity_key = format!("entry:{}", entry.id);
    let restore_data = [("id".to_string(), entry.id.to_string())].into_iter().collect();
    let meta = EntryMeta::from_entry(entry);

    let mut result = QueryResult::new(&entry.title)
        .with_id(&result_id)
        .with_subtitle(build_entry_subtitle(entry))
        .with_icon(feed_icon_to_wox_image(feed_icon))
        .with_tails(build_entry_tails(
            labels,
            meta.starred,
            meta.is_unread(),
            filter,
        ))
        .with_identity_key(identity_key)
        .with_restore(QueryResultRestore::new().with_data(restore_data))
        .with_payloads(vec![QueryResultPayload {
            payload_type: ResultPayloadType::Url,
            url: entry.url.clone(),
            title: entry.title.clone(),
            ..Default::default()
        }])
        .with_actions(build_entry_actions(
            ctx,
            api,
            config,
            &meta,
            labels,
            &result_id,
            filter,
            show_preview,
            platform,
            cache,
        ));

    if show_preview {
        result = result.with_preview(WoxPreview::markdown(build_entry_markdown_cached(
            entry, cache,
        )));
    }

    result
}

fn primary_hotkey(platform: &str, key: &str) -> String {
    let modifier = if platform.eq_ignore_ascii_case("darwin") || platform.eq_ignore_ascii_case("macos") {
        "cmd"
    } else {
        "ctrl"
    };
    format!("{modifier}+{key}")
}

fn refinement_hotkey(platform: &str, key: &str) -> String {
    let modifier = if platform.eq_ignore_ascii_case("darwin") || platform.eq_ignore_ascii_case("macos") {
        "cmd"
    } else {
        "ctrl"
    };
    format!("{modifier}+shift+{key}")
}

pub fn parse_filter_from_refinements(refinements: &HashMap<String, String>) -> (StatusFilter, SortMode) {
    let status = refinements
        .get("status")
        .map(|s| StatusFilter::parse(s))
        .unwrap_or(StatusFilter::Unread);
    let sort = refinements
        .get("sort")
        .map(|s| SortMode::parse(s))
        .unwrap_or(SortMode::PublishedDesc);
    (status, sort)
}

pub fn build_refinements(ctx: &Context, api: &WoxApi, platform: &str) -> Vec<QueryRefinement> {
    let status = QueryRefinement::single_select(
        "status",
        tr(ctx, api, "ref_status", "Status"),
        vec![
            QueryRefinementOption::new("unread", tr(ctx, api, "ref_status_unread", "Unread")),
            QueryRefinementOption::new("starred", tr(ctx, api, "ref_status_starred", "Starred")),
            QueryRefinementOption::new("all", tr(ctx, api, "ref_status_all", "All")),
            QueryRefinementOption::new("read", tr(ctx, api, "ref_status_read", "Read")),
        ],
    )
    .with_default_value(vec!["unread".to_string()])
    .with_hotkey(refinement_hotkey(platform, "t"));

    let sort = QueryRefinement::single_select(
        "sort",
        tr(ctx, api, "ref_sort", "Sort"),
        vec![
            QueryRefinementOption::new(
                "published_desc",
                tr(ctx, api, "ref_sort_published_desc", "Newest"),
            ),
            QueryRefinementOption::new(
                "published_asc",
                tr(ctx, api, "ref_sort_published_asc", "Oldest"),
            ),
            QueryRefinementOption::new(
                "changed_desc",
                tr(ctx, api, "ref_sort_changed_desc", "Recently Updated"),
            ),
        ],
    )
    .with_default_value(vec!["published_desc".to_string()])
    .with_hotkey(refinement_hotkey(platform, "o"));

    vec![status, sort]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Feed;

    #[test]
    fn html_to_markdown_converts_basic_markup() {
        let md = html_to_markdown("<h2>Title</h2><p>Hello <strong>World</strong> <a href=\"https://example.com\">link</a></p>");
        assert!(md.contains("Title"));
        assert!(md.contains("**World**"));
        assert!(md.contains("[link](https://example.com)"));
    }

    #[test]
    fn normalize_markdown_images_promotes_linked_and_inline_images() {
        let linked = "[![](https://miniflux.example.com/proxy/abc=/def==)](https://archdaily.com/p)Shanmugam Associates";
        assert_eq!(
            normalize_markdown_images(linked),
            "![](https://miniflux.example.com/proxy/abc=/def==)\n\nShanmugam Associates"
        );

        let multi = "[![One](https://example.com/1.jpg)](https://example.com/p1) [![Two](https://example.com/2.jpg)](https://example.com/p2)";
        assert_eq!(
            normalize_markdown_images(multi),
            "![One](https://example.com/1.jpg)\n\n![Two](https://example.com/2.jpg)"
        );

        let inline = "Before ![Pic](https://example.com/a_(1).png) After";
        assert_eq!(
            normalize_markdown_images(inline),
            "Before\n\n![Pic](https://example.com/a_(1).png)\n\nAfter"
        );

        let fenced = "```md\n[![keep](https://example.com/x.png)](https://example.com)\n```";
        assert_eq!(normalize_markdown_images(fenced), fenced);
    }

    #[test]
    fn truncate_html_for_preview_handles_limits_utf8_and_open_tags() {
        let short = "<p>hello</p>";
        assert_eq!(truncate_html_for_preview(short, 100), short);

        let multibyte = "<p>你好世界</p>";
        let cut = truncate_html_for_preview(multibyte, 7);
        assert!(std::str::from_utf8(cut.as_bytes()).is_ok());
        assert_eq!(cut, "<p>你");

        let with_open_tag = "<p>hello</p><a href=\"https://example.com/very/long\">link</a>";
        assert_eq!(truncate_html_for_preview(with_open_tag, 25), "<p>hello</p>");
    }

    #[test]
    fn html_to_markdown_handles_large_html_payload() {
        let chunk = "<p>Hello <strong>world</strong> paragraph content.</p>";
        let large = chunk.repeat(2000);
        assert!(large.len() > MAX_HTML_INPUT_BYTES);
        let md = html_to_markdown(&large);
        assert!(md.contains("**world**"));
        assert!(md.len() <= MAX_PREVIEW_BYTES + "\n\n…".len());
    }

    #[test]
    fn truncate_utf8_preserves_multibyte_boundaries() {
        let text = "你好世界😀测试文本";
        let truncated = truncate_utf8(text, 10);
        assert!(truncated.ends_with('…'));
        assert!(std::str::from_utf8(truncated.as_bytes()).is_ok());
    }

    #[test]
    fn format_date_extracts_iso_date() {
        assert_eq!(format_date("2026-12-25T10:20:30Z"), "2026-12-25");
        assert_eq!(format_date("invalid"), "invalid");
        assert_eq!(format_short_date("2026-12-25T10:20:30Z"), "12-25");
        assert_eq!(format_short_date("invalid"), "invalid");
    }

    #[test]
    fn build_entry_subtitle_is_compact() {
        let entry = Entry {
            published_at: "2026-12-25T08:00:00Z".to_string(),
            author: "Alice".to_string(),
            reading_time: 3,
            feed: Feed {
                title: "My Feed".to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(build_entry_subtitle(&entry), "My Feed · 12-25 · 3 min");

        let minimal = Entry {
            feed: Feed {
                title: "Only Feed".to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(build_entry_subtitle(&minimal), "Only Feed");
    }

    #[test]
    fn build_entry_markdown_includes_metadata_and_body() {
        let entry = Entry {
            id: 1,
            title: "Demo Article".to_string(),
            published_at: "2026-12-25T08:00:00Z".to_string(),
            author: "Alice".to_string(),
            reading_time: 3,
            content: "<p>Body text</p>".to_string(),
            feed: Feed {
                id: 2,
                title: "My Feed".to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let md = build_entry_markdown(&entry);
        assert!(md.starts_with("# Demo Article\n"));
        assert!(md.contains("My Feed · Alice · 2026-12-25 · 3 min"));
        assert!(md.contains("Body text"));
    }

    #[test]
    fn parse_filter_defaults_and_overrides() {
        let empty = HashMap::new();
        assert_eq!(
            parse_filter_from_refinements(&empty),
            (StatusFilter::Unread, SortMode::PublishedDesc)
        );

        let custom: HashMap<String, String> = [
            ("status".to_string(), "starred".to_string()),
            ("sort".to_string(), "changed_desc".to_string()),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            parse_filter_from_refinements(&custom),
            (StatusFilter::Starred, SortMode::ChangedDesc)
        );
    }

    #[test]
    fn refinement_hotkey_matches_platform() {
        assert_eq!(primary_hotkey("darwin", "l"), "cmd+l");
        assert_eq!(primary_hotkey("windows", "l"), "ctrl+l");
        assert_eq!(primary_hotkey("darwin", "m"), "cmd+m");
        assert_eq!(primary_hotkey("windows", "m"), "ctrl+m");
        assert_eq!(primary_hotkey("darwin", "s"), "cmd+s");
        assert_eq!(primary_hotkey("windows", "s"), "ctrl+s");
        assert_eq!(refinement_hotkey("darwin", "t"), "cmd+shift+t");
        assert_eq!(refinement_hotkey("windows", "t"), "ctrl+shift+t");
        assert_eq!(refinement_hotkey("linux", "o"), "ctrl+shift+o");
    }

    #[test]
    fn decode_base64_handles_padding_whitespace_and_invalid_input() {
        assert_eq!(decode_base64("aGVsbG8=").as_deref(), Some(&b"hello"[..]));
        assert_eq!(decode_base64("aGVs\nbG8=").as_deref(), Some(&b"hello"[..]));
        assert_eq!(decode_base64("Zg==").as_deref(), Some(&b"f"[..]));
        assert_eq!(decode_base64("Zm9v").as_deref(), Some(&b"foo"[..]));
        assert!(decode_base64("").is_none());
        assert!(decode_base64("abc").is_none());
        assert!(decode_base64("@@@=").is_none());
    }

    #[test]
    fn feed_icon_to_wox_image_converts_and_falls_back() {
        let none_img = feed_icon_to_wox_image(None);
        assert_eq!(none_img.image_type, WoxImageType::RelativePath);
        assert_eq!(none_img.image_data, "images/app.svg");

        let png = CachedFeedIcon {
            mime_type: "image/png".to_string(),
            data: "image/png;base64,iVBORw0=".to_string(),
            cached_at_secs: 1,
        };
        let png_img = feed_icon_to_wox_image(Some(&png));
        assert_eq!(png_img.image_type, WoxImageType::Base64);
        assert_eq!(png_img.image_data, "data:image/png;base64,iVBORw0=");

        let prefixed = CachedFeedIcon {
            mime_type: "image/x-icon".to_string(),
            data: "data:image/x-icon;base64,AAABAAE=".to_string(),
            cached_at_secs: 1,
        };
        let prefixed_img = feed_icon_to_wox_image(Some(&prefixed));
        assert_eq!(prefixed_img.image_type, WoxImageType::Base64);
        assert_eq!(prefixed_img.image_data, "data:image/x-icon;base64,AAABAAE=");

        // base64("<svg></svg>") = "PHN2Zz48L3N2Zz4="
        let svg = CachedFeedIcon {
            mime_type: "image/svg+xml".to_string(),
            data: "image/svg+xml;base64,PHN2Zz48L3N2Zz4=".to_string(),
            cached_at_secs: 1,
        };
        let svg_img = feed_icon_to_wox_image(Some(&svg));
        assert_eq!(svg_img.image_type, WoxImageType::Svg);
        assert_eq!(svg_img.image_data, "<svg></svg>");

        let bad_svg = CachedFeedIcon {
            mime_type: "image/svg+xml".to_string(),
            data: "image/svg+xml;base64,!!!".to_string(),
            cached_at_secs: 1,
        };
        assert_eq!(
            feed_icon_to_wox_image(Some(&bad_svg)).image_type,
            WoxImageType::RelativePath
        );

        let empty = CachedFeedIcon {
            mime_type: "image/png".to_string(),
            data: "   ".to_string(),
            cached_at_secs: 1,
        };
        assert_eq!(
            feed_icon_to_wox_image(Some(&empty)).image_type,
            WoxImageType::RelativePath
        );
    }
}
