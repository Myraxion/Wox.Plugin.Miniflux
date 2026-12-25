use crate::models::{EntriesResponse, Entry, EntryFilter, FeedIcon, StatusFilter};
use serde_json::json;
use std::collections::HashMap;
use url::Url;
use wox_plugin::{
    Context, HttpFetchBatchOption, HttpFetchErrorCode, HttpFetchOption, HttpFetchResult,
    ListNetworkPermissionsOption, NetworkPermissionRequestOption, WoxApi,
};

const DEFAULT_LIMIT: u32 = 30;
const MIN_LIMIT: u32 = 1;
const MAX_LIMIT: u32 = 100;
const QUERY_TIMEOUT_MS: i32 = 4000;
const MUTATE_TIMEOUT_MS: i32 = 5000;
const ICON_FETCH_TIMEOUT_MS: i32 = 1500;
const ICON_BATCH_MAX_CONCURRENCY: i32 = 8;
const ICON_BATCH_MAX_REQUESTS: usize = 128;

#[derive(Debug, Clone)]
pub struct PluginConfig {
    pub base_url: String,
    pub host: String,
    pub api_key: String,
    pub result_limit: u32,
    pub auto_mark_read_on_open: bool,
    pub default_show_preview: bool,
}

impl PluginConfig {
    pub fn load(ctx: &Context, api: &WoxApi) -> Result<Self, String> {
        let raw_url = api.get_setting(ctx, "server_url");
        let (base_url, host) = normalize_base_url(&raw_url)?;

        let api_key = api.get_setting(ctx, "api_key").trim().to_string();
        if api_key.is_empty() {
            return Err(api.get_translation(ctx, "req_api_key"));
        }

        let raw_limit = api.get_setting(ctx, "result_limit");
        let result_limit = parse_limit(&raw_limit);

        let auto_mark_read_on_open = matches!(
            api.get_setting(ctx, "auto_mark_read_on_open")
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "true" | "1" | "yes"
        );

        let default_show_preview = parse_default_show_preview(&api.get_setting(ctx, "default_view"));

        Ok(Self {
            base_url,
            host,
            api_key,
            result_limit,
            auto_mark_read_on_open,
            default_show_preview,
        })
    }

    pub fn miniflux_entry_url(&self, feed_id: i64, entry_id: i64) -> String {
        format!("{}/feed/{feed_id}/entry/{entry_id}", self.base_url)
    }
}

pub fn normalize_base_url(raw: &str) -> Result<(String, String), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Miniflux server URL is empty".to_string());
    }

    let parsed = Url::parse(trimmed).map_err(|e| format!("Invalid server URL: {e}"))?;
    match parsed.scheme() {
        "http" | "https" => {}
        scheme => return Err(format!("Unsupported URL scheme: {scheme}")),
    }

    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "Server URL is missing host".to_string())?
        .to_string();

    let clean = parsed.as_str().trim_end_matches('/').to_string();
    Ok((clean, host))
}

pub fn parse_limit(raw: &str) -> u32 {
    raw.trim()
        .parse::<u32>()
        .map(|n| n.clamp(MIN_LIMIT, MAX_LIMIT))
        .unwrap_or(DEFAULT_LIMIT)
}

pub fn parse_default_show_preview(raw: &str) -> bool {
    !raw.trim().eq_ignore_ascii_case("list")
}

pub fn build_entries_url(base_url: &str, filter: &EntryFilter) -> Result<String, String> {
    let mut url = Url::parse(&format!("{base_url}/v1/entries"))
        .map_err(|e| format!("Failed to build entries URL: {e}"))?;

    let (order, direction) = filter.sort.order_and_direction();
    {
        let mut pairs = url.query_pairs_mut();
        match filter.status {
            StatusFilter::Unread => {
                pairs.append_pair("status", "unread");
            }
            StatusFilter::Read => {
                pairs.append_pair("status", "read");
            }
            StatusFilter::Starred => {
                pairs.append_pair("starred", "true");
            }
            StatusFilter::All => {}
        }

        let search = filter.search.trim();
        if !search.is_empty() {
            pairs.append_pair("search", search);
        }

        pairs.append_pair("order", order);
        pairs.append_pair("direction", direction);
        pairs.append_pair("limit", &filter.limit.clamp(MIN_LIMIT, MAX_LIMIT).to_string());
    }

    Ok(url.to_string())
}

pub fn has_network_permission(ctx: &Context, api: &WoxApi, host: &str) -> bool {
    let listed = api.list_network_permissions(ctx, ListNetworkPermissionsOption::default());
    listed.success
        && listed
            .manifest_hosts
            .iter()
            .chain(listed.granted_hosts.iter())
            .any(|h| h.eq_ignore_ascii_case(host))
}

pub fn request_network_permission(ctx: &Context, api: &WoxApi, host: &str) -> Result<(), String> {
    let reason = api.get_translation(ctx, "permission_reason");
    let reason = if reason.is_empty() {
        "Connect to your self-hosted Miniflux server".to_string()
    } else {
        reason
    };

    let req = NetworkPermissionRequestOption::new(vec![host.to_string()]).with_reason(reason);
    let res = api.request_network_permission(ctx, req);
    if !res.success {
        return Err(if res.err_msg.is_empty() {
            format!("Network permission denied for {host}")
        } else {
            res.err_msg
        });
    }

    if res.denied_hosts.iter().any(|h| h.eq_ignore_ascii_case(host))
        || !res.granted_hosts.iter().any(|h| h.eq_ignore_ascii_case(host))
    {
        return Err(format!("Network permission denied for {host}"));
    }

    Ok(())
}

fn fetch_with_auth(
    ctx: &Context,
    api: &WoxApi,
    config: &PluginConfig,
    url: String,
    method: &str,
    body: Option<String>,
    timeout_ms: i32,
) -> Result<HttpFetchResult, String> {
    let mut opt = HttpFetchOption::new(url)
        .method(method)
        .header("X-Auth-Token", &config.api_key)
        .header("Accept", "application/json")
        .timeout_ms(timeout_ms);

    if let Some(payload) = body {
        opt = opt
            .header("Content-Type", "application/json")
            .body(payload);
    }

    let res = api.http_fetch(ctx, opt);
    if res.err_code == HttpFetchErrorCode::Canceled {
        return Err("Request canceled".to_string());
    }
    if res.err_code == HttpFetchErrorCode::PermissionDenied {
        return Err(format!("Network permission denied for {}", config.host));
    }
    if !res.success {
        let msg = if res.err_msg.is_empty() {
            format!("HTTP request failed (status {})", res.status_code)
        } else {
            res.err_msg
        };
        return Err(msg);
    }

    Ok(res)
}

fn extract_api_error(status_code: i32, body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(msg) = value.get("error_message").and_then(|v| v.as_str()) {
            if !msg.is_empty() {
                return format!("HTTP {status_code}: {msg}");
            }
        }
    }
    format!("HTTP {status_code}")
}

pub fn list_entries(
    ctx: &Context,
    api: &WoxApi,
    config: &PluginConfig,
    filter: &EntryFilter,
) -> Result<EntriesResponse, String> {
    let url = build_entries_url(&config.base_url, filter)?;
    let res = fetch_with_auth(ctx, api, config, url, "GET", None, QUERY_TIMEOUT_MS)?;

    if !(200..300).contains(&res.status_code) {
        return Err(extract_api_error(res.status_code, &res.body));
    }

    serde_json::from_str::<EntriesResponse>(&res.body)
        .map_err(|e| format!("Failed to parse Miniflux entries: {e}"))
}

pub fn get_entry(
    ctx: &Context,
    api: &WoxApi,
    config: &PluginConfig,
    entry_id: i64,
) -> Result<Option<Entry>, String> {
    let url = format!("{}/v1/entries/{entry_id}", config.base_url);
    let res = fetch_with_auth(ctx, api, config, url, "GET", None, QUERY_TIMEOUT_MS)?;

    if res.status_code == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&res.status_code) {
        return Err(extract_api_error(res.status_code, &res.body));
    }

    let entry = serde_json::from_str::<Entry>(&res.body)
        .map_err(|e| format!("Failed to parse Miniflux entry: {e}"))?;
    Ok(Some(entry))
}

pub fn set_entry_status(
    ctx: &Context,
    api: &WoxApi,
    config: &PluginConfig,
    entry_id: i64,
    status: &str,
) -> Result<(), String> {
    let url = format!("{}/v1/entries", config.base_url);
    let body = json!({
        "entry_ids": [entry_id],
        "status": status,
    })
    .to_string();

    let res = fetch_with_auth(ctx, api, config, url, "PUT", Some(body), MUTATE_TIMEOUT_MS)?;
    if !(200..300).contains(&res.status_code) {
        return Err(extract_api_error(res.status_code, &res.body));
    }
    Ok(())
}

pub fn toggle_bookmark(
    ctx: &Context,
    api: &WoxApi,
    config: &PluginConfig,
    entry_id: i64,
) -> Result<(), String> {
    let url = format!("{}/v1/entries/{entry_id}/bookmark", config.base_url);
    let res = fetch_with_auth(ctx, api, config, url, "PUT", None, MUTATE_TIMEOUT_MS)?;
    if !(200..300).contains(&res.status_code) {
        return Err(extract_api_error(res.status_code, &res.body));
    }
    Ok(())
}

pub fn fetch_icons_batch(
    ctx: &Context,
    api: &WoxApi,
    config: &PluginConfig,
    icon_ids: &[i64],
) -> HashMap<i64, FeedIcon> {
    let mut unique_ids = Vec::new();
    for &id in icon_ids {
        if id > 0 && !unique_ids.contains(&id) {
            unique_ids.push(id);
            if unique_ids.len() >= ICON_BATCH_MAX_REQUESTS {
                break;
            }
        }
    }

    if unique_ids.is_empty() {
        return HashMap::new();
    }

    let requests = unique_ids
        .iter()
        .map(|id| {
            HttpFetchOption::new(format!("{}/v1/icons/{id}", config.base_url))
                .method("GET")
                .header("X-Auth-Token", &config.api_key)
                .header("Accept", "application/json")
                .timeout_ms(ICON_FETCH_TIMEOUT_MS)
        })
        .collect();

    let batch = api.http_fetch_batch(
        ctx,
        HttpFetchBatchOption::new(requests).max_concurrency(ICON_BATCH_MAX_CONCURRENCY),
    );
    if !batch.success {
        return HashMap::new();
    }

    let mut fetched = HashMap::new();
    for (id, res) in unique_ids.into_iter().zip(batch.results.into_iter()) {
        if res.success && (200..300).contains(&res.status_code) {
            if let Ok(icon) = serde_json::from_str::<FeedIcon>(&res.body) {
                if !icon.data.trim().is_empty() {
                    fetched.insert(id, icon);
                }
            }
        }
    }

    fetched
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SortMode;

    #[test]
    fn normalize_base_url_trims_slashes_and_extracts_host() {
        let (base, host) = normalize_base_url("  https://rss.example.com/miniflux/// ").unwrap();
        assert_eq!(base, "https://rss.example.com/miniflux");
        assert_eq!(host, "rss.example.com");

        let (base_http, host_http) = normalize_base_url("http://192.168.1.10:8080/").unwrap();
        assert_eq!(base_http, "http://192.168.1.10:8080");
        assert_eq!(host_http, "192.168.1.10");
    }

    #[test]
    fn normalize_base_url_rejects_invalid_scheme() {
        assert!(normalize_base_url("ftp://rss.example.com").is_err());
        assert!(normalize_base_url("").is_err());
        assert!(normalize_base_url("not-a-url").is_err());
    }

    #[test]
    fn parse_limit_clamps_and_defaults() {
        assert_eq!(parse_limit(""), 30);
        assert_eq!(parse_limit("0"), 1);
        assert_eq!(parse_limit("250"), 100);
        assert_eq!(parse_limit("42"), 42);
    }

    #[test]
    fn parse_default_show_preview_modes() {
        assert!(parse_default_show_preview(""));
        assert!(parse_default_show_preview("split"));
        assert!(!parse_default_show_preview("list"));
        assert!(!parse_default_show_preview(" LIST "));
    }

    #[test]
    fn build_entries_url_handles_filters() {
        let unread = EntryFilter {
            status: StatusFilter::Unread,
            sort: SortMode::PublishedDesc,
            search: "rust wasm".to_string(),
            limit: 20,
        };
        let url = build_entries_url("https://rss.example.com", &unread).unwrap();
        assert!(url.starts_with("https://rss.example.com/v1/entries?"));
        assert!(url.contains("status=unread"));
        assert!(url.contains("search=rust+wasm"));
        assert!(url.contains("order=published_at"));
        assert!(url.contains("direction=desc"));
        assert!(url.contains("limit=20"));

        let starred = EntryFilter {
            status: StatusFilter::Starred,
            sort: SortMode::ChangedDesc,
            search: String::new(),
            limit: 10,
        };
        let url = build_entries_url("https://rss.example.com", &starred).unwrap();
        assert!(url.contains("starred=true"));
        assert!(!url.contains("status="));
        assert!(!url.contains("search="));
        assert!(url.contains("order=changed_at"));

        let all = EntryFilter {
            status: StatusFilter::All,
            sort: SortMode::PublishedAsc,
            search: String::new(),
            limit: 50,
        };
        let url = build_entries_url("https://rss.example.com", &all).unwrap();
        assert!(!url.contains("status="));
        assert!(!url.contains("starred="));
        assert!(url.contains("direction=asc"));
    }

    #[test]
    fn deserialize_miniflux_entries_response() {
        let json = r#"{
            "total": 1,
            "entries": [{
                "id": 42,
                "status": "unread",
                "title": "Hello Miniflux",
                "url": "https://blog.example.com/post",
                "published_at": "2026-12-25T10:00:00Z",
                "content": "<p>Hello <strong>world</strong></p>",
                "author": "Alice",
                "starred": true,
                "reading_time": 4,
                "feed": {
                    "id": 7,
                    "title": "Example Blog",
                    "site_url": "https://blog.example.com",
                    "category": { "id": 1, "title": "Tech" },
                    "icon": { "feed_id": 7, "icon_id": 19 }
                }
            }]
        }"#;
        let parsed: EntriesResponse = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.total, 1);
        assert_eq!(parsed.entries.len(), 1);
        let entry = &parsed.entries[0];
        assert_eq!(entry.id, 42);
        assert!(entry.is_unread());
        assert!(entry.starred);
        assert_eq!(entry.feed.id, 7);
        assert_eq!(entry.feed.category.as_ref().unwrap().title, "Tech");
        assert_eq!(entry.feed.icon_id(), Some(19));

        let without_icon = r#"{
            "total": 1,
            "entries": [{
                "id": 43,
                "feed": { "id": 8, "title": "No Icon Feed" }
            }]
        }"#;
        let parsed_no_icon: EntriesResponse = serde_json::from_str(without_icon).unwrap();
        assert_eq!(parsed_no_icon.entries[0].feed.icon_id(), None);
    }
}
