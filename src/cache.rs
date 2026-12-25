use crate::client::{self, PluginConfig};
use crate::models::{Entry, SortMode, StatusFilter};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use wox_plugin::{Context, DeleteCacheOption, ReadCacheOption, WoxApi, WriteCacheOption};

pub const QUERY_CACHE_TTL_SECS: u64 = 60;
const MAX_QUERY_CACHE_KEYS: usize = 32;
const MAX_MARKDOWN_CACHE_ENTRIES: usize = 256;
const DISK_UNREAD_CACHE_KEY: &str = "unread_entries_v1";
const DISK_ICON_CACHE_KEY: &str = "feed_icons_v1";
const ICON_CACHE_TTL_SECS: u64 = 7 * 24 * 60 * 60;
const MAX_ICON_CACHE_ENTRIES: usize = 256;

pub type SharedCache = Arc<Mutex<PluginCache>>;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct QueryCacheKey {
    pub base_url: String,
    pub status: StatusFilter,
    pub sort: SortMode,
    pub search: String,
}

impl QueryCacheKey {
    pub fn default_unread(base_url: &str) -> Self {
        Self {
            base_url: base_url.to_string(),
            status: StatusFilter::Unread,
            sort: SortMode::PublishedDesc,
            search: String::new(),
        }
    }

    pub fn is_default_unread(&self) -> bool {
        self.status == StatusFilter::Unread
            && self.sort == SortMode::PublishedDesc
            && self.search.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedEntryList {
    pub fetched_limit: u32,
    pub fetched_at_secs: u64,
    pub entries: Vec<Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiskUnreadCache {
    base_url: String,
    list: CachedEntryList,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedFeedIcon {
    pub mime_type: String,
    pub data: String,
    pub cached_at_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiskIconCache {
    base_url: String,
    icons: HashMap<i64, CachedFeedIcon>,
}

#[derive(Default)]
pub struct PluginCache {
    queries: HashMap<QueryCacheKey, CachedEntryList>,
    markdown: HashMap<i64, (usize, String)>,
    icons: HashMap<i64, CachedFeedIcon>,
    icons_base_url: Option<String>,
    icons_disk_loaded: bool,
    config: Option<PluginConfig>,
    authorized_host: Option<String>,
    preview_override: Option<bool>,
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl PluginCache {
    pub fn get_fresh_query(
        &self,
        key: &QueryCacheKey,
        required_limit: u32,
        now_secs: u64,
        ttl_secs: u64,
    ) -> Option<Vec<Entry>> {
        let cached = self.queries.get(key)?;
        if cached.fetched_limit < required_limit {
            return None;
        }
        if now_secs.saturating_sub(cached.fetched_at_secs) > ttl_secs {
            return None;
        }
        let end = cached.entries.len().min(required_limit as usize);
        Some(cached.entries[..end].to_vec())
    }

    pub fn put_query(
        &mut self,
        key: QueryCacheKey,
        fetched_limit: u32,
        fetched_at_secs: u64,
        entries: Vec<Entry>,
    ) {
        if self.queries.len() >= MAX_QUERY_CACHE_KEYS && !self.queries.contains_key(&key) {
            self.queries.clear();
        }
        self.queries.insert(
            key,
            CachedEntryList {
                fetched_limit,
                fetched_at_secs,
                entries,
            },
        );
    }

    pub fn find_entry(&self, base_url: &str, entry_id: i64) -> Option<Entry> {
        for (key, cached) in &self.queries {
            if key.base_url == base_url {
                if let Some(found) = cached.entries.iter().find(|e| e.id == entry_id) {
                    return Some(found.clone());
                }
            }
        }
        None
    }

    pub fn apply_status_change(&mut self, entry_id: i64, new_status: &str) {
        let mut keys_to_remove = Vec::new();
        for (key, cached) in &mut self.queries {
            match key.status {
                StatusFilter::Unread => {
                    if new_status != "unread" {
                        cached.entries.retain(|e| e.id != entry_id);
                    } else if !cached.entries.iter().any(|e| e.id == entry_id) {
                        keys_to_remove.push(key.clone());
                    }
                }
                StatusFilter::Read => {
                    if new_status != "read" {
                        cached.entries.retain(|e| e.id != entry_id);
                    } else if !cached.entries.iter().any(|e| e.id == entry_id) {
                        keys_to_remove.push(key.clone());
                    }
                }
                StatusFilter::All | StatusFilter::Starred => {
                    if let Some(entry) = cached.entries.iter_mut().find(|e| e.id == entry_id) {
                        entry.status = new_status.to_string();
                    }
                }
            }
        }
        for key in keys_to_remove {
            self.queries.remove(&key);
        }
    }

    pub fn apply_star_toggle(&mut self, entry_id: i64, starred: bool) {
        let mut keys_to_remove = Vec::new();
        for (key, cached) in &mut self.queries {
            if key.status == StatusFilter::Starred {
                if !starred {
                    cached.entries.retain(|e| e.id != entry_id);
                } else if !cached.entries.iter().any(|e| e.id == entry_id) {
                    keys_to_remove.push(key.clone());
                }
            } else if let Some(entry) = cached.entries.iter_mut().find(|e| e.id == entry_id) {
                entry.starred = starred;
            }
        }
        for key in keys_to_remove {
            self.queries.remove(&key);
        }
    }

    pub fn get_default_unread_snapshot(&self, base_url: &str) -> Option<CachedEntryList> {
        let key = QueryCacheKey::default_unread(base_url);
        self.queries.get(&key).cloned()
    }

    pub fn should_replace_default_unread(
        &self,
        base_url: &str,
        new_limit: u32,
        now_secs: u64,
        ttl_secs: u64,
    ) -> bool {
        let key = QueryCacheKey::default_unread(base_url);
        match self.queries.get(&key) {
            Some(existing)
                if existing.fetched_limit > new_limit
                    && now_secs.saturating_sub(existing.fetched_at_secs) <= ttl_secs =>
            {
                false
            }
            _ => true,
        }
    }

    pub fn get_or_insert_markdown<F: FnOnce() -> String>(
        &mut self,
        entry_id: i64,
        content_len: usize,
        compute: F,
    ) -> String {
        if let Some((cached_len, md)) = self.markdown.get(&entry_id) {
            if *cached_len == content_len {
                return md.clone();
            }
        }
        if self.markdown.len() >= MAX_MARKDOWN_CACHE_ENTRIES
            && !self.markdown.contains_key(&entry_id)
        {
            self.markdown.clear();
        }
        let md = compute();
        self.markdown.insert(entry_id, (content_len, md.clone()));
        md
    }

    pub fn get_config(&self) -> Option<PluginConfig> {
        self.config.clone()
    }

    pub fn set_config(&mut self, config: PluginConfig) {
        self.config = Some(config);
    }

    pub fn is_host_authorized(&self, host: &str) -> bool {
        self.authorized_host
            .as_deref()
            .is_some_and(|h| h.eq_ignore_ascii_case(host))
    }

    pub fn set_authorized_host(&mut self, host: Option<String>) {
        self.authorized_host = host;
    }

    pub fn invalidate_config(&mut self) {
        self.config = None;
        self.authorized_host = None;
        self.preview_override = None;
    }

    pub fn effective_show_preview(&self, default_show_preview: bool) -> bool {
        self.preview_override.unwrap_or(default_show_preview)
    }

    pub fn set_preview_override(&mut self, show_preview: Option<bool>) {
        self.preview_override = show_preview;
    }

    pub fn ensure_icons_base_url(&mut self, base_url: &str) {
        if self.icons_base_url.as_deref() != Some(base_url) {
            self.icons.clear();
            self.icons_base_url = Some(base_url.to_string());
            self.icons_disk_loaded = false;
        }
    }

    pub fn get_fresh_icon(&self, icon_id: i64, now_secs: u64) -> Option<CachedFeedIcon> {
        let cached = self.icons.get(&icon_id)?;
        if now_secs.saturating_sub(cached.cached_at_secs) > ICON_CACHE_TTL_SECS {
            return None;
        }
        Some(cached.clone())
    }

    pub fn put_icons(&mut self, incoming: HashMap<i64, CachedFeedIcon>) {
        self.icons.extend(incoming);
        if self.icons.len() > MAX_ICON_CACHE_ENTRIES {
            let mut entries: Vec<(i64, u64)> = self
                .icons
                .iter()
                .map(|(&id, icon)| (id, icon.cached_at_secs))
                .collect();
            entries.sort_by_key(|&(_, ts)| ts);
            let remove_count = self.icons.len() - MAX_ICON_CACHE_ENTRIES;
            for (id, _) in entries.into_iter().take(remove_count) {
                self.icons.remove(&id);
            }
        }
    }
}

pub fn load_config_cached(
    ctx: &Context,
    api: &WoxApi,
    cache: &SharedCache,
) -> Result<PluginConfig, String> {
    let cached = cache.lock().unwrap().get_config();
    if let Some(cfg) = cached {
        return Ok(cfg);
    }
    let cfg = PluginConfig::load(ctx, api)?;
    cache.lock().unwrap().set_config(cfg.clone());
    Ok(cfg)
}

pub fn has_network_permission_cached(
    ctx: &Context,
    api: &WoxApi,
    cache: &SharedCache,
    host: &str,
) -> bool {
    let is_cached = cache.lock().unwrap().is_host_authorized(host);
    if is_cached {
        return true;
    }
    let allowed = client::has_network_permission(ctx, api, host);
    if allowed {
        cache
            .lock()
            .unwrap()
            .set_authorized_host(Some(host.to_string()));
    }
    allowed
}

pub fn load_unread_from_disk_any(
    ctx: &Context,
    api: &WoxApi,
    base_url: &str,
) -> Option<CachedEntryList> {
    let res = api.read_cache(ctx, ReadCacheOption::new(DISK_UNREAD_CACHE_KEY));
    if !res.success || !res.found || res.data.is_empty() {
        return None;
    }
    let decoded: DiskUnreadCache = serde_json::from_str(&res.data).ok()?;
    if decoded.base_url != base_url {
        return None;
    }
    Some(decoded.list)
}

pub fn load_unread_from_disk(
    ctx: &Context,
    api: &WoxApi,
    base_url: &str,
    required_limit: u32,
    now_secs: u64,
    ttl_secs: u64,
) -> Option<CachedEntryList> {
    let list = load_unread_from_disk_any(ctx, api, base_url)?;
    if list.fetched_limit < required_limit {
        return None;
    }
    if now_secs.saturating_sub(list.fetched_at_secs) > ttl_secs {
        return None;
    }
    Some(list)
}

pub fn save_unread_to_disk(ctx: &Context, api: &WoxApi, base_url: &str, list: &CachedEntryList) {
    let payload = DiskUnreadCache {
        base_url: base_url.to_string(),
        list: list.clone(),
    };
    if let Ok(json) = serde_json::to_string(&payload) {
        let _ = api.write_cache(ctx, WriteCacheOption::new(DISK_UNREAD_CACHE_KEY, json));
    }
}

pub fn sync_unread_disk_cache(ctx: &Context, api: &WoxApi, cache: &SharedCache, base_url: &str) {
    let snapshot = cache
        .lock()
        .unwrap()
        .get_default_unread_snapshot(base_url);
    match snapshot {
        Some(list) => save_unread_to_disk(ctx, api, base_url, &list),
        None => {
            let _ = api.delete_cache(ctx, DeleteCacheOption::new(DISK_UNREAD_CACHE_KEY));
        }
    }
}

fn load_icons_from_disk_if_needed(
    ctx: &Context,
    api: &WoxApi,
    cache: &SharedCache,
    base_url: &str,
    now_secs: u64,
) {
    let should_load = {
        let mut guard = cache.lock().unwrap();
        guard.ensure_icons_base_url(base_url);
        if guard.icons_disk_loaded {
            false
        } else {
            guard.icons_disk_loaded = true;
            true
        }
    };
    if !should_load {
        return;
    }

    let res = api.read_cache(ctx, ReadCacheOption::new(DISK_ICON_CACHE_KEY));
    if !res.success || !res.found || res.data.is_empty() {
        return;
    }
    let Ok(decoded) = serde_json::from_str::<DiskIconCache>(&res.data) else {
        return;
    };
    if decoded.base_url != base_url {
        return;
    }
    let fresh: HashMap<i64, CachedFeedIcon> = decoded
        .icons
        .into_iter()
        .filter(|(_, icon)| now_secs.saturating_sub(icon.cached_at_secs) <= ICON_CACHE_TTL_SECS)
        .collect();
    if !fresh.is_empty() {
        cache.lock().unwrap().put_icons(fresh);
    }
}

fn save_icons_to_disk(ctx: &Context, api: &WoxApi, cache: &SharedCache, base_url: &str) {
    let icons = {
        let guard = cache.lock().unwrap();
        if guard.icons_base_url.as_deref() != Some(base_url) {
            return;
        }
        guard.icons.clone()
    };
    let payload = DiskIconCache {
        base_url: base_url.to_string(),
        icons,
    };
    if let Ok(json) = serde_json::to_string(&payload) {
        let _ = api.write_cache(ctx, WriteCacheOption::new(DISK_ICON_CACHE_KEY, json));
    }
}

pub fn resolve_feed_icons(
    ctx: &Context,
    api: &WoxApi,
    config: &PluginConfig,
    cache: &SharedCache,
    entries: &[Entry],
) -> HashMap<i64, CachedFeedIcon> {
    let now = now_secs();
    load_icons_from_disk_if_needed(ctx, api, cache, &config.base_url, now);

    let mut unique_ids = Vec::new();
    for entry in entries {
        if let Some(id) = entry.feed.icon_id() {
            if !unique_ids.contains(&id) {
                unique_ids.push(id);
            }
        }
    }

    let mut resolved = HashMap::new();
    let mut missing = Vec::new();
    {
        let guard = cache.lock().unwrap();
        for id in unique_ids {
            if let Some(icon) = guard.get_fresh_icon(id, now) {
                resolved.insert(id, icon);
            } else {
                missing.push(id);
            }
        }
    }

    if !missing.is_empty() && !ctx.is_canceled() {
        let fetched = client::fetch_icons_batch(ctx, api, config, &missing);
        if !fetched.is_empty() {
            let mut to_store = HashMap::with_capacity(fetched.len());
            for (id, icon) in fetched {
                let cached = CachedFeedIcon {
                    mime_type: icon.mime_type,
                    data: icon.data,
                    cached_at_secs: now,
                };
                resolved.insert(id, cached.clone());
                to_store.insert(id, cached);
            }
            cache.lock().unwrap().put_icons(to_store);
            save_icons_to_disk(ctx, api, cache, &config.base_url);
        }
    }

    resolved
}

pub fn get_cached_icon(
    ctx: &Context,
    api: &WoxApi,
    cache: &SharedCache,
    base_url: &str,
    icon_id: i64,
) -> Option<CachedFeedIcon> {
    let now = now_secs();
    load_icons_from_disk_if_needed(ctx, api, cache, base_url, now);
    cache.lock().unwrap().get_fresh_icon(icon_id, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: i64, status: &str, starred: bool) -> Entry {
        Entry {
            id,
            status: status.to_string(),
            title: format!("Title {id}"),
            starred,
            ..Default::default()
        }
    }

    #[test]
    fn query_cache_respects_ttl_and_limit_slicing() {
        let mut cache = PluginCache::default();
        let key = QueryCacheKey::default_unread("https://rss.example.com");
        let entries = vec![
            entry(1, "unread", false),
            entry(2, "unread", false),
            entry(3, "unread", false),
        ];
        cache.put_query(key.clone(), 10, 100, entries);

        let hit = cache.get_fresh_query(&key, 2, 130, 60).unwrap();
        assert_eq!(hit.len(), 2);
        assert_eq!(hit[0].id, 1);
        assert_eq!(hit[1].id, 2);

        assert!(cache.get_fresh_query(&key, 11, 130, 60).is_none());
        assert!(cache.get_fresh_query(&key, 2, 161, 60).is_none());
    }

    #[test]
    fn should_replace_default_unread_prevents_fresh_downgrade() {
        let mut cache = PluginCache::default();
        let base_url = "https://rss.example.com";
        let key = QueryCacheKey::default_unread(base_url);

        assert!(cache.should_replace_default_unread(base_url, 9, 100, 60));

        cache.put_query(key, 30, 100, vec![entry(1, "unread", false)]);

        // Fresh larger cache should not be replaced by a smaller limit.
        assert!(!cache.should_replace_default_unread(base_url, 9, 130, 60));
        // Equal or larger limit may replace.
        assert!(cache.should_replace_default_unread(base_url, 30, 130, 60));
        assert!(cache.should_replace_default_unread(base_url, 40, 130, 60));
        // Stale larger cache may be replaced by a smaller limit.
        assert!(cache.should_replace_default_unread(base_url, 9, 161, 60));
    }

    #[test]
    fn apply_status_change_updates_lists_appropriately() {
        let mut cache = PluginCache::default();
        let unread_key = QueryCacheKey::default_unread("https://rss.example.com");
        let all_key = QueryCacheKey {
            base_url: "https://rss.example.com".to_string(),
            status: StatusFilter::All,
            sort: SortMode::PublishedDesc,
            search: String::new(),
        };
        let read_key = QueryCacheKey {
            base_url: "https://rss.example.com".to_string(),
            status: StatusFilter::Read,
            sort: SortMode::PublishedDesc,
            search: String::new(),
        };

        cache.put_query(
            unread_key.clone(),
            10,
            100,
            vec![entry(1, "unread", false), entry(2, "unread", false)],
        );
        cache.put_query(all_key.clone(), 10, 100, vec![entry(1, "unread", false)]);
        cache.put_query(read_key.clone(), 10, 100, vec![entry(9, "read", false)]);

        cache.apply_status_change(1, "read");

        let unread = cache.get_fresh_query(&unread_key, 10, 100, 60).unwrap();
        assert_eq!(unread.len(), 1);
        assert_eq!(unread[0].id, 2);

        let all = cache.get_fresh_query(&all_key, 10, 100, 60).unwrap();
        assert_eq!(all[0].status, "read");

        assert!(cache.get_fresh_query(&read_key, 10, 100, 60).is_none());
    }

    #[test]
    fn apply_star_toggle_updates_lists_appropriately() {
        let mut cache = PluginCache::default();
        let unread_key = QueryCacheKey::default_unread("https://rss.example.com");
        let starred_key = QueryCacheKey {
            base_url: "https://rss.example.com".to_string(),
            status: StatusFilter::Starred,
            sort: SortMode::PublishedDesc,
            search: String::new(),
        };

        cache.put_query(unread_key.clone(), 10, 100, vec![entry(1, "unread", true)]);
        cache.put_query(starred_key.clone(), 10, 100, vec![entry(1, "unread", true)]);

        cache.apply_star_toggle(1, false);

        let starred = cache.get_fresh_query(&starred_key, 10, 100, 60).unwrap();
        assert!(starred.is_empty());

        let unread = cache.get_fresh_query(&unread_key, 10, 100, 60).unwrap();
        assert!(!unread[0].starred);
    }

    #[test]
    fn markdown_cache_hits_on_same_len_and_recomputes_on_change() {
        let mut cache = PluginCache::default();
        let mut calls = 0;

        let first = cache.get_or_insert_markdown(42, 10, || {
            calls += 1;
            "first".to_string()
        });
        assert_eq!(first, "first");
        assert_eq!(calls, 1);

        let second = cache.get_or_insert_markdown(42, 10, || {
            calls += 1;
            "second".to_string()
        });
        assert_eq!(second, "first");
        assert_eq!(calls, 1);

        let third = cache.get_or_insert_markdown(42, 12, || {
            calls += 1;
            "third".to_string()
        });
        assert_eq!(third, "third");
        assert_eq!(calls, 2);
    }

    #[test]
    fn config_and_permission_cache_lifecycle() {
        let mut cache = PluginCache::default();
        assert!(cache.get_config().is_none());
        assert!(!cache.is_host_authorized("rss.example.com"));

        let cfg = PluginConfig {
            base_url: "https://rss.example.com".to_string(),
            host: "rss.example.com".to_string(),
            api_key: "secret".to_string(),
            result_limit: 30,
            auto_mark_read_on_open: false,
            default_show_preview: true,
        };
        cache.set_config(cfg);
        cache.set_authorized_host(Some("RSS.Example.COM".to_string()));

        assert_eq!(cache.get_config().unwrap().host, "rss.example.com");
        assert!(cache.is_host_authorized("rss.example.com"));
        assert!(!cache.is_host_authorized("other.example.com"));

        cache.set_preview_override(Some(true));
        assert!(cache.effective_show_preview(false));
        cache.set_preview_override(Some(false));
        assert!(!cache.effective_show_preview(true));

        cache.invalidate_config();
        assert!(cache.get_config().is_none());
        assert!(!cache.is_host_authorized("rss.example.com"));
        assert!(!cache.effective_show_preview(false));
        assert!(cache.effective_show_preview(true));
    }

    #[test]
    fn icon_cache_respects_ttl_base_url_reset_and_eviction() {
        let mut cache = PluginCache::default();
        cache.ensure_icons_base_url("https://a.example.com");

        let mut initial = HashMap::new();
        initial.insert(
            1,
            CachedFeedIcon {
                mime_type: "image/png".to_string(),
                data: "image/png;base64,AAA=".to_string(),
                cached_at_secs: 100,
            },
        );
        cache.put_icons(initial);

        assert!(cache.get_fresh_icon(1, 100 + ICON_CACHE_TTL_SECS).is_some());
        assert!(cache
            .get_fresh_icon(1, 100 + ICON_CACHE_TTL_SECS + 1)
            .is_none());

        // Switching base_url clears cached icons and resets disk-loaded flag.
        cache.icons_disk_loaded = true;
        cache.ensure_icons_base_url("https://b.example.com");
        assert!(!cache.icons_disk_loaded);
        assert!(cache.get_fresh_icon(1, 100).is_none());

        // Eviction drops oldest entries when exceeding MAX_ICON_CACHE_ENTRIES.
        let mut batch = HashMap::new();
        for i in 0..=(MAX_ICON_CACHE_ENTRIES as i64) {
            batch.insert(
                i,
                CachedFeedIcon {
                    mime_type: "image/png".to_string(),
                    data: "image/png;base64,AAA=".to_string(),
                    cached_at_secs: 1000 + i as u64,
                },
            );
        }
        cache.put_icons(batch);
        assert_eq!(cache.icons.len(), MAX_ICON_CACHE_ENTRIES);
        assert!(cache.get_fresh_icon(0, 2000).is_none());
        assert!(cache.get_fresh_icon(1, 2000).is_some());
        assert!(cache
            .get_fresh_icon(MAX_ICON_CACHE_ENTRIES as i64, 2000)
            .is_some());
    }
}
