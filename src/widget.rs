use crate::cache::{
    self, CachedEntryList, CachedFeedIcon, QueryCacheKey, SharedCache, QUERY_CACHE_TTL_SECS,
};
use crate::client::{self, PluginConfig};
use crate::models::{Entry, EntryFilter, SortMode, StatusFilter};
use crate::render;
use std::collections::HashMap;
use wox_plugin::{
    Context, CopyParams, GetWidgetSnapshotsOption, GetWidgetSnapshotsResult, OpenUrlOption,
    PlainQuery, PluginResult, RunWidgetActionOption, RunWidgetActionResult, ShowToastMsgOption,
    WidgetAction, WidgetEmptyState, WidgetItem, WidgetListLayout, WidgetReason, WidgetRequest,
    WidgetSnapshot, WoxApi,
};

pub const WIDGET_UNREAD_ID: &str = "unread-entries";
const DEFAULT_WIDGET_LIMIT: u32 = 9;
const MIN_WIDGET_LIMIT: u32 = 1;
const MAX_WIDGET_LIMIT: u32 = 30;
const ROWS_PER_COL: i32 = 3;
const ACTION_OPEN_QUERY: &str = "open-query";

#[derive(Debug, PartialEq, Eq)]
enum ParsedWidgetAction {
    OpenQuery,
    OpenOriginal(i64),
    MarkRead(i64),
    MarkUnread(i64),
    ToggleStar(i64),
    CopyLink(i64),
    OpenMiniflux(i64),
}

fn parse_widget_action_id(action_id: &str) -> Option<ParsedWidgetAction> {
    if action_id == ACTION_OPEN_QUERY {
        return Some(ParsedWidgetAction::OpenQuery);
    }
    if let Some(raw) = action_id.strip_prefix("open/") {
        return raw.parse::<i64>().ok().map(ParsedWidgetAction::OpenOriginal);
    }
    if let Some(raw) = action_id.strip_prefix("read/") {
        return raw.parse::<i64>().ok().map(ParsedWidgetAction::MarkRead);
    }
    if let Some(raw) = action_id.strip_prefix("unread/") {
        return raw.parse::<i64>().ok().map(ParsedWidgetAction::MarkUnread);
    }
    if let Some(raw) = action_id.strip_prefix("star/") {
        return raw.parse::<i64>().ok().map(ParsedWidgetAction::ToggleStar);
    }
    if let Some(raw) = action_id.strip_prefix("copy/") {
        return raw.parse::<i64>().ok().map(ParsedWidgetAction::CopyLink);
    }
    if let Some(raw) = action_id.strip_prefix("miniflux/") {
        return raw.parse::<i64>().ok().map(ParsedWidgetAction::OpenMiniflux);
    }
    None
}

pub fn parse_widget_status(settings: &HashMap<String, String>) -> StatusFilter {
    settings
        .get("status")
        .map(|raw| StatusFilter::parse(raw))
        .unwrap_or(StatusFilter::Unread)
}

pub fn parse_widget_limit(settings: &HashMap<String, String>) -> u32 {
    settings
        .get("limit")
        .and_then(|raw| raw.trim().parse::<u32>().ok())
        .map(|n| n.clamp(MIN_WIDGET_LIMIT, MAX_WIDGET_LIMIT))
        .unwrap_or(DEFAULT_WIDGET_LIMIT)
}

fn build_open_query_action() -> WidgetAction {
    WidgetAction {
        id: ACTION_OPEN_QUERY.to_string(),
        title: "i18n:widget_action_browse_all".to_string(),
        ..Default::default()
    }
}

fn error_snapshot(instance_id: &str, message: impl Into<String>) -> WidgetSnapshot {
    WidgetSnapshot {
        instance_id: instance_id.to_string(),
        list_layout: Some(WidgetListLayout::Rows),
        card_action_ids: Some(vec![ACTION_OPEN_QUERY.to_string()]),
        actions: Some(vec![build_open_query_action()]),
        error: Some(message.into()),
        ..Default::default()
    }
}

pub fn build_unread_snapshot(
    ctx: &Context,
    api: &WoxApi,
    req: &WidgetRequest,
    entries: &[Entry],
    feed_icons: &HashMap<i64, CachedFeedIcon>,
    now_secs: u64,
) -> WidgetSnapshot {
    let status = parse_widget_status(&req.settings);
    if entries.is_empty() {
        let (title, subtitle) = if status == StatusFilter::Unread {
            (
                render::tr(ctx, api, "widget_empty_title", "All caught up"),
                render::tr(
                    ctx,
                    api,
                    "widget_empty_subtitle",
                    "No unread articles in Miniflux.",
                ),
            )
        } else {
            (
                render::tr(ctx, api, "empty_title", "No entries found"),
                render::tr(
                    ctx,
                    api,
                    "empty_subtitle",
                    "Try another search term or switch status filter.",
                ),
            )
        };
        return WidgetSnapshot {
            instance_id: req.instance_id.clone(),
            list_layout: Some(WidgetListLayout::Rows),
            card_action_ids: Some(vec![ACTION_OPEN_QUERY.to_string()]),
            items: Some(vec![]),
            empty_state: Some(WidgetEmptyState {
                title,
                subtitle: Some(subtitle),
                icon: Some("relative:images/app.svg".to_string()),
                icon_tint: None,
            }),
            actions: Some(vec![build_open_query_action()]),
            ..Default::default()
        };
    }

    let width = if req.width > 0 { req.width } else { 6 };
    let max_cols = (width / 3).clamp(1, 3);
    let page_size = (max_cols * ROWS_PER_COL) as usize;

    let mut items = Vec::with_capacity(entries.len());
    let mut actions = Vec::with_capacity(entries.len() * 5 + 1);

    for chunk in entries.chunks(page_size) {
        let populated_cols = ((chunk.len() + ROWS_PER_COL as usize - 1) / ROWS_PER_COL as usize)
            .max(1) as i32;
        let show_accessory = width >= populated_cols * 4;

        for entry in chunk {
            let open_id = format!("open/{}", entry.id);
            let is_unread = entry.status.eq_ignore_ascii_case("unread");
            let status_id = if is_unread {
                format!("read/{}", entry.id)
            } else {
                format!("unread/{}", entry.id)
            };
            let status_title = if is_unread {
                "i18n:action_mark_read"
            } else {
                "i18n:action_mark_unread"
            };
            let star_id = format!("star/{}", entry.id);
            let star_title = if entry.starred {
                "i18n:action_unstar"
            } else {
                "i18n:action_star"
            };
            let copy_id = format!("copy/{}", entry.id);
            let miniflux_id = format!("miniflux/{}", entry.id);

            let accessory = if show_accessory {
                let when = render::format_relative_time(&entry.published_at, now_secs);
                if entry.starred {
                    if when.is_empty() {
                        Some("★".to_string())
                    } else {
                        Some(format!("★ {when}"))
                    }
                } else if when.is_empty() {
                    None
                } else {
                    Some(when)
                }
            } else {
                None
            };

            let subtitle = if entry.feed.title.is_empty() {
                None
            } else {
                Some(entry.feed.title.clone())
            };

            let feed_icon = entry.feed.icon_id().and_then(|id| feed_icons.get(&id));
            items.push(WidgetItem {
                id: entry.id.to_string(),
                title: entry.title.clone(),
                subtitle,
                accessory,
                icon: Some(render::feed_icon_to_widget_icon(feed_icon)),
                action_id: Some(open_id.clone()),
                action_ids: Some(vec![
                    open_id.clone(),
                    status_id.clone(),
                    star_id.clone(),
                    copy_id.clone(),
                    miniflux_id.clone(),
                ]),
                ..Default::default()
            });

            actions.push(WidgetAction {
                id: open_id,
                title: "i18n:action_open_original".to_string(),
                ..Default::default()
            });
            actions.push(WidgetAction {
                id: status_id,
                title: status_title.to_string(),
                ..Default::default()
            });
            actions.push(WidgetAction {
                id: star_id,
                title: star_title.to_string(),
                ..Default::default()
            });
            actions.push(WidgetAction {
                id: copy_id,
                title: "i18n:action_copy_link".to_string(),
                ..Default::default()
            });
            actions.push(WidgetAction {
                id: miniflux_id,
                title: "i18n:action_open_miniflux".to_string(),
                ..Default::default()
            });
        }
    }

    actions.push(build_open_query_action());

    WidgetSnapshot {
        instance_id: req.instance_id.clone(),
        list_layout: Some(WidgetListLayout::Rows),
        card_action_ids: Some(vec![ACTION_OPEN_QUERY.to_string()]),
        items: Some(items),
        actions: Some(actions),
        ..Default::default()
    }
}

fn resolve_widget_entries(
    cache: &SharedCache,
    ctx: &Context,
    api: &WoxApi,
    config: &PluginConfig,
    status: StatusFilter,
    max_limit: u32,
    reason: Option<WidgetReason>,
    now: u64,
) -> Result<Vec<Entry>, String> {
    let key = QueryCacheKey {
        base_url: config.base_url.clone(),
        status,
        sort: SortMode::PublishedDesc,
        search: String::new(),
    };
    let is_default_unread = key.is_default_unread();

    let reused = match reason {
        Some(WidgetReason::Resize) => {
            let mem = cache
                .lock()
                .unwrap()
                .get_fresh_query(&key, max_limit, now, u64::MAX);
            if mem.is_some() {
                mem
            } else if is_default_unread {
                cache::load_unread_from_disk(ctx, api, &config.base_url, max_limit, now, u64::MAX)
                    .map(|list| {
                        cache.lock().unwrap().put_query(
                            key.clone(),
                            list.fetched_limit,
                            list.fetched_at_secs,
                            list.entries.clone(),
                        );
                        list.entries
                    })
            } else {
                None
            }
        }
        Some(WidgetReason::Open) | Some(WidgetReason::Background) => {
            let mem = cache
                .lock()
                .unwrap()
                .get_fresh_query(&key, max_limit, now, QUERY_CACHE_TTL_SECS);
            if mem.is_some() {
                mem
            } else if is_default_unread {
                cache::load_unread_from_disk(
                    ctx,
                    api,
                    &config.base_url,
                    max_limit,
                    now,
                    QUERY_CACHE_TTL_SECS,
                )
                .map(|list| {
                    cache.lock().unwrap().put_query(
                        key.clone(),
                        list.fetched_limit,
                        list.fetched_at_secs,
                        list.entries.clone(),
                    );
                    list.entries
                })
            } else {
                None
            }
        }
        _ => None,
    };

    if let Some(entries) = reused {
        return Ok(entries);
    }

    let filter = EntryFilter {
        status,
        sort: SortMode::PublishedDesc,
        search: String::new(),
        limit: max_limit,
    };

    match client::list_entries(ctx, api, config, &filter) {
        Ok(resp) => {
            if is_default_unread {
                let should_replace = cache.lock().unwrap().should_replace_default_unread(
                    &config.base_url,
                    max_limit,
                    now,
                    QUERY_CACHE_TTL_SECS,
                );
                if should_replace {
                    cache
                        .lock()
                        .unwrap()
                        .put_query(key, max_limit, now, resp.entries.clone());
                    let list = CachedEntryList {
                        fetched_limit: max_limit,
                        fetched_at_secs: now,
                        entries: resp.entries.clone(),
                    };
                    cache::save_unread_to_disk(ctx, api, &config.base_url, &list);
                }
            } else {
                cache
                    .lock()
                    .unwrap()
                    .put_query(key, max_limit, now, resp.entries.clone());
            }
            Ok(resp.entries)
        }
        Err(err) => {
            if err.starts_with("Network permission denied") {
                cache.lock().unwrap().set_authorized_host(None);
                return Err(err);
            }
            if let Some(entries) = cache.lock().unwrap().get_fresh_query(&key, 0, now, u64::MAX) {
                return Ok(entries);
            }
            if is_default_unread {
                if let Some(list) = cache::load_unread_from_disk_any(ctx, api, &config.base_url) {
                    cache.lock().unwrap().put_query(
                        key,
                        list.fetched_limit,
                        list.fetched_at_secs,
                        list.entries.clone(),
                    );
                    return Ok(list.entries);
                }
            }
            Err(err)
        }
    }
}

pub fn get_widget_snapshots(
    cache: &SharedCache,
    ctx: &Context,
    api: &WoxApi,
    option: GetWidgetSnapshotsOption,
) -> PluginResult<GetWidgetSnapshotsResult> {
    if option.instances.is_empty() {
        return Ok(GetWidgetSnapshotsResult::default());
    }

    let config = match cache::load_config_cached(ctx, api, cache) {
        Ok(cfg) => cfg,
        Err(err) => {
            let snapshots = option
                .instances
                .iter()
                .map(|req| error_snapshot(&req.instance_id, err.clone()))
                .collect();
            return Ok(GetWidgetSnapshotsResult { snapshots });
        }
    };

    if !cache::has_network_permission_cached(ctx, api, cache, &config.host) {
        let msg = render::tr(
            ctx,
            api,
            "widget_auth_required",
            "Run 'mf' in Wox to authorize your Miniflux server.",
        );
        let snapshots = option
            .instances
            .iter()
            .map(|req| error_snapshot(&req.instance_id, msg.clone()))
            .collect();
        return Ok(GetWidgetSnapshotsResult { snapshots });
    }

    let now = cache::now_secs();
    let reason = option.refresh_reason();

    let mut max_limits_by_status: HashMap<StatusFilter, u32> = HashMap::new();
    for req in &option.instances {
        if req.widget_id == WIDGET_UNREAD_ID {
            let status = parse_widget_status(&req.settings);
            let limit = parse_widget_limit(&req.settings);
            max_limits_by_status
                .entry(status)
                .and_modify(|cur| *cur = (*cur).max(limit))
                .or_insert(limit);
        }
    }

    let mut fetched_by_status: HashMap<StatusFilter, Result<Vec<Entry>, String>> = HashMap::new();
    let mut all_visible_entries: Vec<Entry> = Vec::new();
    for (status, max_limit) in max_limits_by_status {
        let result = resolve_widget_entries(
            cache, ctx, api, &config, status, max_limit, reason, now,
        );
        if let Ok(entries) = &result {
            let end = entries.len().min(max_limit as usize);
            all_visible_entries.extend_from_slice(&entries[..end]);
        }
        fetched_by_status.insert(status, result);
    }

    let feed_icons = if all_visible_entries.is_empty() {
        HashMap::new()
    } else {
        cache::resolve_feed_icons(ctx, api, &config, cache, &all_visible_entries)
    };

    let snapshots = option
        .instances
        .iter()
        .map(|req| {
            if req.widget_id != WIDGET_UNREAD_ID {
                return error_snapshot(
                    &req.instance_id,
                    format!("Unknown widget: {}", req.widget_id),
                );
            }
            let status = parse_widget_status(&req.settings);
            let limit = parse_widget_limit(&req.settings) as usize;
            match fetched_by_status.get(&status) {
                Some(Ok(entries)) => {
                    let slice = &entries[..entries.len().min(limit)];
                    build_unread_snapshot(ctx, api, req, slice, &feed_icons, now)
                }
                Some(Err(err)) => error_snapshot(&req.instance_id, err.clone()),
                None => error_snapshot(&req.instance_id, "Failed to load widget entries"),
            }
        })
        .collect();

    Ok(GetWidgetSnapshotsResult { snapshots })
}

fn find_entry_for_action(
    cache: &SharedCache,
    ctx: &Context,
    api: &WoxApi,
    config: &PluginConfig,
    entry_id: i64,
) -> PluginResult<Option<Entry>> {
    let cached = cache
        .lock()
        .unwrap()
        .find_entry(&config.base_url, entry_id);
    if let Some(found) = cached {
        return Ok(Some(found));
    }
    client::get_entry(ctx, api, config, entry_id)
}

pub fn run_widget_action(
    cache: &SharedCache,
    ctx: &Context,
    api: &WoxApi,
    option: RunWidgetActionOption,
) -> PluginResult<RunWidgetActionResult> {
    let parsed = parse_widget_action_id(&option.action_id)
        .ok_or_else(|| format!("Unknown widget action: {}", option.action_id))?;

    match parsed {
        ParsedWidgetAction::OpenQuery => {
            api.change_query(ctx, PlainQuery::input("mf "));
            Ok(RunWidgetActionResult { success: true })
        }
        ParsedWidgetAction::OpenOriginal(id) => {
            let config = cache::load_config_cached(ctx, api, cache)?;
            if let Some(entry) = find_entry_for_action(cache, ctx, api, &config, id)? {
                let target_url = if entry.url.is_empty() {
                    config.miniflux_entry_url(entry.feed.id, entry.id)
                } else {
                    entry.url.clone()
                };
                api.open_url(ctx, OpenUrlOption::new(target_url));
                if config.auto_mark_read_on_open
                    && entry.status.eq_ignore_ascii_case("unread")
                    && client::set_entry_status(ctx, api, &config, id, "read").is_ok()
                {
                    cache.lock().unwrap().apply_status_change(id, "read");
                    cache::sync_unread_disk_cache(ctx, api, cache, &config.base_url);
                }
            }
            Ok(RunWidgetActionResult { success: true })
        }
        ParsedWidgetAction::OpenMiniflux(id) => {
            let config = cache::load_config_cached(ctx, api, cache)?;
            if let Some(entry) = find_entry_for_action(cache, ctx, api, &config, id)? {
                let url = config.miniflux_entry_url(entry.feed.id, entry.id);
                api.open_url(ctx, OpenUrlOption::new(url));
            }
            Ok(RunWidgetActionResult { success: true })
        }
        ParsedWidgetAction::MarkRead(id) => {
            let config = cache::load_config_cached(ctx, api, cache)?;
            client::set_entry_status(ctx, api, &config, id, "read")?;
            cache.lock().unwrap().apply_status_change(id, "read");
            cache::sync_unread_disk_cache(ctx, api, cache, &config.base_url);
            api.show_toast_msg(
                ctx,
                ShowToastMsgOption::new(render::tr(ctx, api, "msg_marked_read", "Marked as read")),
            );
            Ok(RunWidgetActionResult { success: true })
        }
        ParsedWidgetAction::MarkUnread(id) => {
            let config = cache::load_config_cached(ctx, api, cache)?;
            client::set_entry_status(ctx, api, &config, id, "unread")?;
            cache.lock().unwrap().apply_status_change(id, "unread");
            cache::sync_unread_disk_cache(ctx, api, cache, &config.base_url);
            api.show_toast_msg(
                ctx,
                ShowToastMsgOption::new(render::tr(
                    ctx,
                    api,
                    "msg_marked_unread",
                    "Marked as unread",
                )),
            );
            Ok(RunWidgetActionResult { success: true })
        }
        ParsedWidgetAction::ToggleStar(id) => {
            let config = cache::load_config_cached(ctx, api, cache)?;
            let was_starred = find_entry_for_action(cache, ctx, api, &config, id)?
                .map(|e| e.starred)
                .unwrap_or(false);
            client::toggle_bookmark(ctx, api, &config, id)?;
            let next_starred = !was_starred;
            cache.lock().unwrap().apply_star_toggle(id, next_starred);
            cache::sync_unread_disk_cache(ctx, api, cache, &config.base_url);
            let msg = if next_starred {
                render::tr(ctx, api, "msg_starred", "Entry starred")
            } else {
                render::tr(ctx, api, "msg_unstarred", "Entry unstarred")
            };
            api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
            Ok(RunWidgetActionResult { success: true })
        }
        ParsedWidgetAction::CopyLink(id) => {
            let config = cache::load_config_cached(ctx, api, cache)?;
            if let Some(entry) = find_entry_for_action(cache, ctx, api, &config, id)? {
                let target_url = if entry.url.is_empty() {
                    config.miniflux_entry_url(entry.feed.id, entry.id)
                } else {
                    entry.url
                };
                api.copy(ctx, CopyParams::text(&target_url));
                api.show_toast_msg(
                    ctx,
                    ShowToastMsgOption::new(render::tr(ctx, api, "msg_copied_link", "Link copied")),
                );
            }
            Ok(RunWidgetActionResult { success: true })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Feed;
    use std::collections::HashSet;

    fn sample_entry(id: i64, starred: bool) -> Entry {
        Entry {
            id,
            status: "unread".to_string(),
            title: format!("Article {id} with a descriptive headline"),
            url: format!("https://example.com/posts/{id}"),
            published_at: "2026-12-25T10:00:00Z".to_string(),
            starred,
            feed: Feed {
                id: 7,
                title: "Example Feed".to_string(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn make_req(width: i32) -> WidgetRequest {
        WidgetRequest {
            instance_id: "inst-1".to_string(),
            widget_id: WIDGET_UNREAD_ID.to_string(),
            width,
            settings: HashMap::new(),
        }
    }

    fn assert_action_integrity(snapshot: &WidgetSnapshot) {
        let action_ids: HashSet<&str> = snapshot
            .actions
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .map(|a| a.id.as_str())
            .collect();

        for id in snapshot.card_action_ids.as_deref().unwrap_or(&[]) {
            assert!(
                action_ids.contains(id.as_str()),
                "missing card action id: {id}"
            );
        }

        for item in snapshot.items.as_deref().unwrap_or(&[]) {
            if let Some(id) = item.action_id.as_deref() {
                assert!(action_ids.contains(id), "missing item action_id: {id}");
            }
            for id in item.action_ids.as_deref().unwrap_or(&[]) {
                assert!(
                    action_ids.contains(id.as_str()),
                    "missing item action_ids entry: {id}"
                );
            }
        }
    }

    #[test]
    fn parse_widget_limit_defaults_and_clamps() {
        let mut settings = HashMap::new();
        assert_eq!(parse_widget_limit(&settings), 9);

        settings.insert("limit".to_string(), "invalid".to_string());
        assert_eq!(parse_widget_limit(&settings), 9);

        settings.insert("limit".to_string(), "0".to_string());
        assert_eq!(parse_widget_limit(&settings), 1);

        settings.insert("limit".to_string(), "99".to_string());
        assert_eq!(parse_widget_limit(&settings), 30);

        settings.insert("limit".to_string(), " 6 ".to_string());
        assert_eq!(parse_widget_limit(&settings), 6);
    }

    #[test]
    fn parse_widget_action_id_handles_valid_and_invalid_ids() {
        assert_eq!(
            parse_widget_action_id("open-query"),
            Some(ParsedWidgetAction::OpenQuery)
        );
        assert_eq!(
            parse_widget_action_id("open/42"),
            Some(ParsedWidgetAction::OpenOriginal(42))
        );
        assert_eq!(
            parse_widget_action_id("read/42"),
            Some(ParsedWidgetAction::MarkRead(42))
        );
        assert_eq!(
            parse_widget_action_id("unread/42"),
            Some(ParsedWidgetAction::MarkUnread(42))
        );
        assert_eq!(
            parse_widget_action_id("star/42"),
            Some(ParsedWidgetAction::ToggleStar(42))
        );
        assert_eq!(
            parse_widget_action_id("copy/42"),
            Some(ParsedWidgetAction::CopyLink(42))
        );
        assert_eq!(
            parse_widget_action_id("miniflux/42"),
            Some(ParsedWidgetAction::OpenMiniflux(42))
        );
        assert_eq!(parse_widget_action_id("open/abc"), None);
        assert_eq!(parse_widget_action_id("unknown/1"), None);
    }

    #[test]
    fn parse_widget_status_defaults_to_unread() {
        let mut settings = HashMap::new();
        assert_eq!(parse_widget_status(&settings), StatusFilter::Unread);
        settings.insert("status".to_string(), "starred".to_string());
        assert_eq!(parse_widget_status(&settings), StatusFilter::Starred);
        settings.insert("status".to_string(), "all".to_string());
        assert_eq!(parse_widget_status(&settings), StatusFilter::All);
        settings.insert("status".to_string(), "unknown".to_string());
        assert_eq!(parse_widget_status(&settings), StatusFilter::Unread);
    }

    #[test]
    fn build_unread_snapshot_handles_empty_state() {
        let ctx = Context::default();
        let api = WoxApi;
        let icons = HashMap::new();
        let snapshot = build_unread_snapshot(&ctx, &api, &make_req(6), &[], &icons, 0);
        assert_eq!(snapshot.instance_id, "inst-1");
        assert!(snapshot.items.as_ref().unwrap().is_empty());
        assert!(snapshot.empty_state.is_some());
        assert_action_integrity(&snapshot);
    }

    #[test]
    fn build_unread_snapshot_adapts_accessories_across_widths_and_partial_page() {
        let ctx = Context::default();
        let api = WoxApi;
        let icons = HashMap::new();
        // 2 hours after sample_entry's 2026-12-25T10:00:00Z
        let now = render::parse_rfc3339_secs_for_test("2026-12-25T12:00:00Z").unwrap() as u64;
        // 9 items: at width 6 (page_size 6), page 1 has 6 items (2 cols -> hide accessory),
        // page 2 has 3 items (1 col -> width 6 >= 4 -> show accessory).
        let entries: Vec<Entry> = (1..=9).map(|i| sample_entry(i, i == 1 || i == 7)).collect();

        // Narrow (width 3): 1 col, 3 < 4 -> hide all accessories
        let narrow = build_unread_snapshot(&ctx, &api, &make_req(3), &entries, &icons, now);
        assert_action_integrity(&narrow);
        let narrow_items = narrow.items.as_ref().unwrap();
        assert_eq!(narrow_items.len(), 9);
        assert!(narrow_items.iter().all(|i| i.accessory.is_none()));

        // Medium (width 6): page 1 (items 0..6) has 2 cols (6 < 8 -> hidden),
        // partial page 2 (items 6..9) has 1 col (6 >= 4 -> shown)
        let medium = build_unread_snapshot(&ctx, &api, &make_req(6), &entries, &icons, now);
        assert_action_integrity(&medium);
        let med_items = medium.items.as_ref().unwrap();
        assert!(med_items[..6].iter().all(|i| i.accessory.is_none()));
        assert_eq!(med_items[6].accessory.as_deref(), Some("★ 2h"));
        assert_eq!(med_items[7].accessory.as_deref(), Some("2h"));

        // Wide (width 12): 3 cols, 12 >= 12 -> show all accessories
        let wide = build_unread_snapshot(&ctx, &api, &make_req(12), &entries, &icons, now);
        assert_action_integrity(&wide);
        let wide_items = wide.items.as_ref().unwrap();
        assert_eq!(wide_items[0].accessory.as_deref(), Some("★ 2h"));
        assert_eq!(wide_items[1].accessory.as_deref(), Some("2h"));
        assert!(wide_items.iter().all(|i| i.accessory.is_some()));

        // Narrow again preserves titles and action IDs
        let narrow_again = build_unread_snapshot(&ctx, &api, &make_req(3), &entries, &icons, now);
        for (a, b) in narrow_items
            .iter()
            .zip(narrow_again.items.as_ref().unwrap().iter())
        {
            assert_eq!(a.title, b.title);
            assert_eq!(a.action_id, b.action_id);
            assert_eq!(a.action_ids, b.action_ids);
        }
    }

    #[test]
    fn build_unread_snapshot_uses_feed_icon_with_app_fallback() {
        let ctx = Context::default();
        let api = WoxApi;
        let mut with_icon = sample_entry(1, false);
        with_icon.feed.icon = Some(crate::models::FeedIconRef {
            feed_id: 7,
            icon_id: 19,
        });
        let without_icon = sample_entry(2, false);

        let mut icons = HashMap::new();
        icons.insert(
            19,
            CachedFeedIcon {
                mime_type: "image/png".to_string(),
                data: "image/png;base64,AAA=".to_string(),
                cached_at_secs: 100,
            },
        );

        let snapshot = build_unread_snapshot(
            &ctx,
            &api,
            &make_req(6),
            &[with_icon, without_icon],
            &icons,
            0,
        );
        let items = snapshot.items.as_ref().unwrap();
        assert_eq!(
            items[0].icon.as_deref(),
            Some("base64:data:image/png;base64,AAA=")
        );
        assert_eq!(items[1].icon.as_deref(), Some("relative:images/app.svg"));
    }

    #[test]
    fn relative_time_formats_ranges_and_falls_back_to_short_date() {
        let base = render::parse_rfc3339_secs_for_test("2026-12-25T10:00:00Z").unwrap() as u64;
        assert_eq!(render::format_relative_time("2026-12-25T10:00:00Z", base + 10), "now");
        assert_eq!(render::format_relative_time("2026-12-25T10:00:00Z", base + 1800), "30m");
        assert_eq!(render::format_relative_time("2026-12-25T10:00:00Z", base + 7200), "2h");
        assert_eq!(render::format_relative_time("2026-12-25T10:00:00Z", base + 3 * 86_400), "3d");
        assert_eq!(render::format_relative_time("2026-12-25T10:00:00Z", base + 10 * 86_400), "12-25");
    }
}
