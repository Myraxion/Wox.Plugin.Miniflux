mod client;
mod icons;
mod models;
mod render;
mod widget;

use client::PluginConfig;
use models::{EntryFilter, StatusFilter};
use wox_plugin::{
    export_wox_plugin, Context, GetWidgetSnapshotsOption, GetWidgetSnapshotsResult, InitParams,
    PluginResult, Query, QueryResponse, QueryResult, RestoreQueryResultRequest,
    RunWidgetActionOption, RunWidgetActionResult, WoxApi, WoxImage, WoxPlugin,
};

#[derive(Default)]
pub struct MinifluxPlugin {
    platform: String,
    widget_cache: Option<widget::WidgetCache>,
}

impl WoxPlugin for MinifluxPlugin {
    fn init(&mut self, _ctx: &Context, _api: &WoxApi, params: InitParams) -> PluginResult<()> {
        self.platform = params.platform;
        Ok(())
    }

    fn query(&mut self, ctx: &Context, api: &WoxApi, query: Query) -> PluginResult<QueryResponse> {
        let refinements = render::build_refinements(ctx, api, &self.platform);
        let config = match PluginConfig::load(ctx, api) {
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

        if !client::has_network_permission(ctx, api, &config.host) {
            let auth_row = render::build_authorize_host_result(ctx, api, &config.host);
            return Ok(QueryResponse::from_results(vec![auth_row]).with_refinements(refinements));
        }

        let (status, sort) = render::parse_filter_from_refinements(&query.refinements);
        let filter = EntryFilter {
            status,
            sort,
            search: query.search,
            limit: config.result_limit,
        };

        let response = match client::list_entries(ctx, api, &config, &filter) {
            Ok(resp) => resp,
            Err(err) => {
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
        };

        if ctx.is_canceled() {
            return Ok(QueryResponse::default());
        }

        let total = response.entries.len();
        let mut results = Vec::with_capacity(total);
        for (idx, entry) in response.entries.iter().enumerate() {
            if ctx.is_canceled() {
                return Ok(QueryResponse::default());
            }
            let score = (total - idx) as i64 * 10;
            results.push(
                render::build_entry_result(
                    ctx,
                    api,
                    &config,
                    entry,
                    status,
                    config.default_show_preview,
                    &self.platform,
                )
                .with_score(score),
            );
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

        let config = PluginConfig::load(ctx, api)?;
        let Some(entry) = client::get_entry(ctx, api, &config, entry_id)? else {
            return Ok(None);
        };

        Ok(Some(render::build_entry_result(
            ctx,
            api,
            &config,
            &entry,
            StatusFilter::All,
            config.default_show_preview,
            &self.platform,
        )))
    }

    fn get_widget_snapshots(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        option: GetWidgetSnapshotsOption,
    ) -> PluginResult<GetWidgetSnapshotsResult> {
        widget::get_widget_snapshots(&mut self.widget_cache, ctx, api, option)
    }

    fn run_widget_action(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        option: RunWidgetActionOption,
    ) -> PluginResult<RunWidgetActionResult> {
        widget::run_widget_action(&mut self.widget_cache, ctx, api, option)
    }
}

export_wox_plugin!(MinifluxPlugin);
