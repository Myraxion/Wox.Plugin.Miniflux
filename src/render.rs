use crate::client::{self, PluginConfig};
use crate::icons;
use crate::models::{Entry, SortMode, StatusFilter};
use std::collections::HashMap;
use wox_plugin::{
    Context, CopyParams, OpenUrlOption, QueryRefinement, QueryRefinementOption, QueryResult,
    QueryResultAction, QueryResultPayload, QueryResultRestore, QueryResultTail, RefreshQueryParam,
    ResultPayloadType, ShowToastMsgOption, UpdatableResult, WoxApi, WoxImage, WoxPreview,
};

const MAX_PREVIEW_BYTES: usize = 16 * 1024;

pub fn tr(ctx: &Context, api: &WoxApi, key: &str, fallback: &str) -> String {
    let val = api.get_translation(ctx, key);
    if val.is_empty() || val == key {
        fallback.to_string()
    } else {
        val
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

pub fn html_to_markdown(html: &str) -> String {
    let converted = htmd::convert(html).unwrap_or_else(|_| html.to_string());
    let cleaned = converted.trim();
    truncate_utf8(cleaned, MAX_PREVIEW_BYTES)
}

pub fn build_entry_markdown(entry: &Entry) -> String {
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
    let body = html_to_markdown(&entry.content);
    if !body.is_empty() {
        md.push_str("\n---\n\n");
        md.push_str(&body);
    }
    md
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
    ctx: &Context,
    api: &WoxApi,
    entry: &Entry,
    filter: StatusFilter,
) -> Vec<QueryResultTail> {
    if entry.starred {
        let mut tail = QueryResultTail::text("★");
        tail.text_category = "warning".to_string();
        return vec![tail];
    }

    if filter != StatusFilter::Unread && entry.is_unread() {
        let mut tail = QueryResultTail::text(tr(ctx, api, "tail_unread", "Unread"));
        tail.text_category = "success".to_string();
        return vec![tail];
    }

    if filter == StatusFilter::Unread && !entry.is_unread() {
        return vec![QueryResultTail::text(tr(ctx, api, "tail_read", "Read"))];
    }

    Vec::new()
}

fn build_entry_actions(
    ctx: &Context,
    api: &WoxApi,
    config: &PluginConfig,
    entry: &Entry,
    result_id: &str,
    filter: StatusFilter,
    show_preview: bool,
    platform: &str,
) -> Vec<QueryResultAction> {
    let mut actions = Vec::with_capacity(6);

    // 1. Open Original (Default)
    let open_url = entry.url.clone();
    let open_cfg = config.clone();
    let open_entry_id = entry.id;
    let open_was_unread = entry.is_unread();
    let open_action = api
        .action(ctx, tr(ctx, api, "action_open_original", "Open Original"), move |ctx, api, _| {
            api.open_url(ctx, OpenUrlOption::new(&open_url));
            if open_cfg.auto_mark_read_on_open && open_was_unread {
                let _ = client::set_entry_status(ctx, api, &open_cfg, open_entry_id, "read");
            }
        })
        .with_icon(WoxImage::svg(icons::ACTION_OPEN_SVG))
        .with_default(true);
    actions.push(open_action);

    // Optional: Preview Article on demand when in title-only mode
    if !show_preview {
        let preview_cfg = config.clone();
        let preview_entry = entry.clone();
        let preview_result_id = result_id.to_string();
        let preview_platform = platform.to_string();
        let preview_action = api
            .action(
                ctx,
                tr(ctx, api, "action_preview_article", "Preview Article"),
                move |ctx, api, _| {
                    let preview = WoxPreview::markdown(build_entry_markdown(&preview_entry));
                    let update = UpdatableResult::new(&preview_result_id)
                        .with_preview(preview)
                        .with_actions(build_entry_actions(
                            ctx,
                            api,
                            &preview_cfg,
                            &preview_entry,
                            &preview_result_id,
                            filter,
                            true,
                            &preview_platform,
                        ));
                    api.update_result(ctx, update);
                },
            )
            .with_icon(WoxImage::svg(icons::ACTION_PREVIEW_SVG))
            .with_prevent_hide(true)
            .with_hotkey(primary_hotkey(platform, "l"));
        actions.push(preview_action);
    }

    // 2. Open in Miniflux
    let miniflux_url = config.miniflux_entry_url(entry.feed.id, entry.id);
    let open_miniflux_action = api
        .action(ctx, tr(ctx, api, "action_open_miniflux", "Open in Miniflux"), move |ctx, api, _| {
            api.open_url(ctx, OpenUrlOption::new(&miniflux_url));
        })
        .with_icon(WoxImage::svg(icons::ACTION_POPUP_SVG));
    actions.push(open_miniflux_action);

    // 3. Mark as Read / Unread (in-place update)
    let status_label = if entry.is_unread() {
        tr(ctx, api, "action_mark_read", "Mark as Read")
    } else {
        tr(ctx, api, "action_mark_unread", "Mark as Unread")
    };
    let status_icon = if entry.is_unread() {
        icons::ACTION_MARK_READ_SVG
    } else {
        icons::ACTION_MARK_UNREAD_SVG
    };
    let status_cfg = config.clone();
    let status_entry = entry.clone();
    let status_result_id = result_id.to_string();
    let status_platform = platform.to_string();
    let toggle_status_action = api
        .action(ctx, status_label, move |ctx, api, _| {
            let next_status = if status_entry.is_unread() {
                "read"
            } else {
                "unread"
            };
            match client::set_entry_status(ctx, api, &status_cfg, status_entry.id, next_status) {
                Ok(()) => {
                    let mut updated = status_entry.clone();
                    updated.status = next_status.to_string();
                    let update = UpdatableResult::new(&status_result_id)
                        .with_tails(build_entry_tails(ctx, api, &updated, filter))
                        .with_actions(build_entry_actions(
                            ctx,
                            api,
                            &status_cfg,
                            &updated,
                            &status_result_id,
                            filter,
                            show_preview,
                            &status_platform,
                        ));
                    api.update_result(ctx, update);
                    let msg = if next_status == "read" {
                        tr(ctx, api, "msg_marked_read", "Marked as read")
                    } else {
                        tr(ctx, api, "msg_marked_unread", "Marked as unread")
                    };
                    api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
                }
                Err(err) => {
                    api.show_toast_msg(ctx, ShowToastMsgOption::new(err));
                }
            }
        })
        .with_icon(WoxImage::svg(status_icon))
        .with_prevent_hide(true);
    actions.push(toggle_status_action);

    // 4. Star / Unstar (in-place update)
    let star_label = if entry.starred {
        tr(ctx, api, "action_unstar", "Unstar")
    } else {
        tr(ctx, api, "action_star", "Star")
    };
    let star_icon = if entry.starred {
        icons::ACTION_UNSTAR_SVG
    } else {
        icons::ACTION_STAR_SVG
    };
    let star_cfg = config.clone();
    let star_entry = entry.clone();
    let star_result_id = result_id.to_string();
    let star_platform = platform.to_string();
    let toggle_star_action = api
        .action(ctx, star_label, move |ctx, api, _| {
            match client::toggle_bookmark(ctx, api, &star_cfg, star_entry.id) {
                Ok(()) => {
                    let mut updated = star_entry.clone();
                    updated.starred = !updated.starred;
                    let update = UpdatableResult::new(&star_result_id)
                        .with_tails(build_entry_tails(ctx, api, &updated, filter))
                        .with_actions(build_entry_actions(
                            ctx,
                            api,
                            &star_cfg,
                            &updated,
                            &star_result_id,
                            filter,
                            show_preview,
                            &star_platform,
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
        .with_prevent_hide(true);
    actions.push(toggle_star_action);

    // 5. Copy Link
    let copy_url = entry.url.clone();
    let copy_action = api
        .action(ctx, tr(ctx, api, "action_copy_link", "Copy Link"), move |ctx, api, _| {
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

pub fn build_authorize_host_result(ctx: &Context, api: &WoxApi, host: &str) -> QueryResult {
    let host_owned = host.to_string();
    let action = api
        .action(
            ctx,
            tr(ctx, api, "action_authorize_host", "Authorize Host"),
            move |ctx, api, _| match client::request_network_permission(ctx, api, &host_owned) {
                Ok(()) => {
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
    filter: StatusFilter,
    show_preview: bool,
    platform: &str,
) -> QueryResult {
    let result_id = format!("mf-entry-{}", entry.id);
    let identity_key = format!("entry:{}", entry.id);
    let restore_data = [("id".to_string(), entry.id.to_string())].into_iter().collect();

    let mut result = QueryResult::new(&entry.title)
        .with_id(&result_id)
        .with_subtitle(build_entry_subtitle(entry))
        .with_icon(WoxImage::relative_path("images/app.svg"))
        .with_tails(build_entry_tails(ctx, api, entry, filter))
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
            entry,
            &result_id,
            filter,
            show_preview,
            platform,
        ));

    if show_preview {
        result = result.with_preview(WoxPreview::markdown(build_entry_markdown(entry)));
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
        assert_eq!(refinement_hotkey("darwin", "t"), "cmd+shift+t");
        assert_eq!(refinement_hotkey("windows", "t"), "ctrl+shift+t");
        assert_eq!(refinement_hotkey("linux", "o"), "ctrl+shift+o");
    }
}
