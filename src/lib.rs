mod cache;
mod client;
mod icons;
mod models;
mod render;
mod widget;

use cache::{CachedEntryList, QueryCacheKey, SharedCache, QUERY_CACHE_TTL_SECS};
use models::{EntryFilter, StatusFilter};
use wox_plugin::{
    export_wox_plugin, Context, GetWidgetSnapshotsOption, GetWidgetSnapshotsResult, InitParams,
    PluginResult, Query, QueryResponse, QueryResult, RestoreQueryResultRequest,
    RunWidgetActionOption, RunWidgetActionResult, WoxApi, WoxImage, WoxPlugin,
};

#[derive(Default)]
pub struct MinifluxPlugin {
    platform: String,
    cache: SharedCache,
}

impl WoxPlugin for MinifluxPlugin {
    fn init(&mut self, ctx: &Context, api: &WoxApi, params: InitParams) -> PluginResult<()> {
        self.platform = params.platform;
        let cache_clone = self.cache.clone();
        api.on_setting_changed(ctx, move |_ctx, _api, _key, _val| {
            cache_clone.lock().unwrap().invalidate_config();
        });
        Ok(())
    }

    fn query(&mut self, ctx: &Context, api: &WoxApi, query: Query) -> PluginResult<QueryResponse> {
        let refinements = render::build_refinements(ctx, api, &self.platform);
        let config = match cache::load_config_cached(ctx, api, &self.cache) {
            Ok(cfg) => cfg,
            Err(err) => {
                let row = QueryResult::new(render::tr(
                    ctx,
                    api,
                    "error_title",
                    "Failed to fetch Miniflux entries",
                ))
                .with_subtitle(err)
                .with_icon(WoxImage::relative_path("images/app.svg"));
                return Ok(QueryResponse::from_results(vec![row]).with_refinements(refinements));
            }
        };

        if !cache::has_network_permission_cached(ctx, api, &self.cache, &config.host) {
            let auth_row =
                render::build_authorize_host_result(ctx, api, &config.host, &self.cache);
            return Ok(QueryResponse::from_results(vec![auth_row]).with_refinements(refinements));
        }

        let (status, sort) = render::parse_filter_from_refinements(&query.refinements);
        let filter = EntryFilter {
            status,
            sort,
            search: query.search,
            limit: config.result_limit,
        };

        let key = QueryCacheKey {
            base_url: config.base_url.clone(),
            status,
            sort,
            search: filter.search.trim().to_string(),
        };
        let now = cache::now_secs();

        let mem_cached = self.cache.lock().unwrap().get_fresh_query(
            &key,
            filter.limit,
            now,
            QUERY_CACHE_TTL_SECS,
        );
        let entries = if let Some(cached) = mem_cached {
            cached
        } else if let Some(disk_list) = if key.is_default_unread() {
            cache::load_unread_from_disk(
                ctx,
                api,
                &config.base_url,
                filter.limit,
                now,
                QUERY_CACHE_TTL_SECS,
            )
        } else {
            None
        } {
            let end = disk_list.entries.len().min(filter.limit as usize);
            let slice = disk_list.entries[..end].to_vec();
            self.cache.lock().unwrap().put_query(
                key.clone(),
                disk_list.fetched_limit,
                disk_list.fetched_at_secs,
                disk_list.entries,
            );
            slice
        } else {
            match client::list_entries(ctx, api, &config, &filter) {
                Ok(resp) => {
                    self.cache.lock().unwrap().put_query(
                        key.clone(),
                        filter.limit,
                        now,
                        resp.entries.clone(),
                    );
                    if key.is_default_unread() {
                        let list = CachedEntryList {
                            fetched_limit: filter.limit,
                            fetched_at_secs: now,
                            entries: resp.entries.clone(),
                        };
                        cache::save_unread_to_disk(ctx, api, &config.base_url, &list);
                    }
                    resp.entries
                }
                Err(err) => {
                    if err.starts_with("Network permission denied") {
                        self.cache.lock().unwrap().set_authorized_host(None);
                    }
                    if ctx.is_canceled() {
                        return Ok(QueryResponse::default());
                    }
                    let row = QueryResult::new(render::tr(
                        ctx,
                        api,
                        "error_title",
                        "Failed to fetch Miniflux entries",
                    ))
                    .with_subtitle(err)
                    .with_icon(WoxImage::relative_path("images/app.svg"));
                    return Ok(QueryResponse::from_results(vec![row]).with_refinements(refinements));
                }
            }
        };

        if ctx.is_canceled() {
            return Ok(QueryResponse::default());
        }

        let total = entries.len();
        let mut results = Vec::with_capacity(total);
        if total > 0 {
            let show_preview = self
                .cache
                .lock()
                .unwrap()
                .effective_show_preview(config.default_show_preview);
            let labels = render::QueryLabels::load(ctx, api);
            let feed_icons = cache::resolve_feed_icons(ctx, api, &config, &self.cache, &entries);
            for (idx, entry) in entries.iter().enumerate() {
                if ctx.is_canceled() {
                    return Ok(QueryResponse::default());
                }
                let feed_icon = entry.feed.icon_id().and_then(|id| feed_icons.get(&id));
                let score = (total - idx) as i64 * 10;
                results.push(
                    render::build_entry_result(
                        ctx,
                        api,
                        &config,
                        entry,
                        &labels,
                        status,
                        show_preview,
                        &self.platform,
                        &self.cache,
                        feed_icon,
                    )
                    .with_score(score),
                );
            }
        }

        if results.is_empty() {
            let empty = QueryResult::new(render::tr(ctx, api, "empty_title", "No entries found"))
                .with_subtitle(render::tr(
                    ctx,
                    api,
                    "empty_subtitle",
                    "Try another search term or switch status filter.",
                ))
                .with_icon(WoxImage::relative_path("images/app.svg"));
            return Ok(QueryResponse::from_results(vec![empty]).with_refinements(refinements));
        }

        Ok(QueryResponse::from_results(results).with_refinements(refinements))
    }

    fn restore_query_result(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        request: RestoreQueryResultRequest,
    ) -> PluginResult<Option<QueryResult>> {
        let raw_id = request
            .data
            .get("id")
            .map(String::as_str)
            .or_else(|| request.identity_key.strip_prefix("entry:"))
            .unwrap_or_default();

        let Ok(entry_id) = raw_id.parse::<i64>() else {
            return Ok(None);
        };

        let config = cache::load_config_cached(ctx, api, &self.cache)?;
        let cached_entry = self
            .cache
            .lock()
            .unwrap()
            .find_entry(&config.base_url, entry_id);
        let entry = match cached_entry {
            Some(found) => found,
            None => match client::get_entry(ctx, api, &config, entry_id)? {
                Some(found) => found,
                None => return Ok(None),
            },
        };

        let labels = render::QueryLabels::load(ctx, api);
        let show_preview = self
            .cache
            .lock()
            .unwrap()
            .effective_show_preview(config.default_show_preview);
        let feed_icon = entry
            .feed
            .icon_id()
            .and_then(|id| cache::get_cached_icon(ctx, api, &self.cache, &config.base_url, id));
        Ok(Some(render::build_entry_result(
            ctx,
            api,
            &config,
            &entry,
            &labels,
            StatusFilter::All,
            show_preview,
            &self.platform,
            &self.cache,
            feed_icon.as_ref(),
        )))
    }

    fn get_widget_snapshots(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        option: GetWidgetSnapshotsOption,
    ) -> PluginResult<GetWidgetSnapshotsResult> {
        widget::get_widget_snapshots(&self.cache, ctx, api, option)
    }

    fn run_widget_action(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        option: RunWidgetActionOption,
    ) -> PluginResult<RunWidgetActionResult> {
        widget::run_widget_action(&self.cache, ctx, api, option)
    }
}

export_wox_plugin!(MinifluxPlugin);
