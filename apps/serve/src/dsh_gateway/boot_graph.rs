//! Native Rust composition and HTTP serving for the DeepSeek Harness `WebBootGraph` and static shell.

use bytes::Bytes;
use flate2::{Compression, write::GzEncoder};
use http::{HeaderMap, HeaderValue, Method, Response, StatusCode, header};
use percent_encoding::percent_decode_str;
use rsi_api_http::{ApplicationBody, application_body_bytes, application_body_empty};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeSet, HashMap},
    io::Write as _,
    path::{Component, Path, PathBuf},
    sync::{Arc, RwLock},
    time::UNIX_EPOCH,
};
use tokio::sync::broadcast;

const CLIENT_MODULES_ID: &str = "@deepseek-ai/dsh-client-modules";
const OFFICIAL_BRAND_ID: &str = "@deepseek-ai/dsh-client-ui-brand-official";
const RSI_BRAND_ID: &str = "rsi-dsh-plugin-bridge";
const IMMUTABLE_CACHE: &str = "public, max-age=31536000, immutable";
const MAX_COMBO_URL_BYTES: usize = 3 * 1024;
const COMBO_REV_PLACEHOLDER: &str = "000000000000";

const LOGO_SVG: &[u8] = include_bytes!("../../../web/public/logo.svg");

const BRAND_CLIENT_CORE: &str = r#"window.__ModuleLoader__.load({
  id:'rsi-dsh-plugin-bridge',
  factory(require) {
    if(new URLSearchParams(location.search).get('brand')==='original' && typeof originalBrand!=='undefined')
      return originalBrand.factory(require);
    const {jsx}=require('react/jsx-runtime');
    return {inject:['slots'],apply(ctx) {
      const mark=({size,className})=>jsx('img',{src:'/rsi-brand/logo.svg',alt:'',width:size,height:size,className});
      ctx.slots.inject('sidebar.brand.mark',()=>ctx.slots.inject('sidebar.brand.name',function*(){
        yield ctx.slots.register({name:'sidebar.brand.mark'},mark);
        yield ctx.slots.register({name:'sidebar.brand.name'},()=>jsx('span',{children:'RSIversi'}));
      }));
      ctx.slots.inject('conversation.hero.brand.mark',function*(){
        yield ctx.slots.register({name:'conversation.hero.brand.mark'},mark);
      });
      const previous=document.title;
      const title=document.querySelector('title');
      const name='RSIversi';
      const rename=()=>{
        if(previous===name) return;
        if(document.title===previous) document.title=name;
        else if(previous && document.title.endsWith(' — '+previous))
          document.title=document.title.slice(0,-previous.length)+name;
      };
      const observer=new MutationObserver(rename);
      if(title) observer.observe(title,{childList:true,subtree:true,characterData:true});
      const icons=[...document.querySelectorAll('link[rel~="icon"]')].map(icon=>[icon,icon.href]);
      for(const [icon] of icons) icon.href='/rsi-brand/logo.svg';
      rename();
      ctx.effect(()=>()=>{observer.disconnect();for(const [icon,href] of icons) icon.href=href;
        if(document.title===name) document.title=previous;});
    }};
  },
});"#;

const DESKTOP_BRIDGE_SCRIPT: &str = r#"(()=>{
if(window.__TAURI_INTERNALS__?.invoke){
  const protocol={name:"rsi.desktop.bridge",version:5};
  const call=operation=>window.__TAURI_INTERNALS__.invoke("rsi_bridge",{payload:JSON.stringify({protocol,operation})}).catch(()=>{});
  window.addEventListener("rsi-native-close",ev=>{if(typeof ev.detail==="number")call({kind:"close",attempt:ev.detail,ready:true});});
  call({kind:"hello"});
}
})()"#;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ThemeBootSettings {
    pub preference: String,
    pub font_size: u32,
    pub code_font_size: u32,
    pub terminal_font_size: u32,
    pub text_font_family: String,
    pub code_font_family: String,
    pub terminal_font_family: String,
}

impl Default for ThemeBootSettings {
    fn default() -> Self {
        Self {
            preference: "system".into(),
            font_size: 14,
            code_font_size: 11,
            terminal_font_size: 13,
            text_font_family: String::new(),
            code_font_family: String::new(),
            terminal_font_family: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct WebBootEntry {
    pub id: String,
    pub url: String,
    pub rev: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inject: Option<Vec<String>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub immediately: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub external: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isolation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<Value>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct WebBootBatch {
    pub phase: &'static str,
    pub url: String,
    pub rev: String,
    pub entries: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct WebBootRelease {
    pub version: String,
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct WebBootGraph {
    pub rev: String,
    pub release: WebBootRelease,
    pub entries: Vec<WebBootEntry>,
    pub batches: Vec<WebBootBatch>,
}

#[derive(Clone, Debug)]
struct PluginRecord {
    entry: WebBootEntry,
    package_dir: Option<PathBuf>,
    client_path: Option<PathBuf>,
    prepared_source: String,
    fallback_source: String,
}

#[derive(Debug)]
struct CachedBody {
    raw: Bytes,
    gzip: std::sync::OnceLock<Option<Bytes>>,
}

impl CachedBody {
    fn new(raw: Bytes) -> Self {
        Self {
            raw,
            gzip: std::sync::OnceLock::new(),
        }
    }

    fn gzip_if_smaller(&self, compressible: bool) -> Option<Bytes> {
        if !compressible {
            return None;
        }
        self.gzip
            .get_or_init(|| compress_gzip_if_smaller(&self.raw))
            .clone()
    }
}

#[derive(Debug)]
struct StaticFile {
    body: CachedBody,
    content_type: &'static str,
    immutable: bool,
    etag: String,
}

#[derive(Debug)]
struct MutableGraphState {
    graph: WebBootGraph,
    theme: ThemeBootSettings,
}

#[derive(Debug)]
pub(crate) struct BootAssets {
    _leases: Vec<Arc<rsi_packages::PackageLease>>,
    raw_index_html: String,
    static_files: HashMap<String, StaticFile>,
    plugin_records: HashMap<String, PluginRecord>,
    combo_responses: HashMap<String, (&'static str, CachedBody)>,
    combo_recipes: HashMap<String, Vec<String>>,
    state: RwLock<MutableGraphState>,
    graph_events: broadcast::Sender<Value>,
    logo_etag: String,
}

impl BootAssets {
    pub fn load_from_sources(
        explicit_roots: &[PathBuf],
        web_assets_dir: Option<&Path>,
        retained_leases: Vec<Arc<rsi_packages::PackageLease>>,
    ) -> Result<Option<Arc<Self>>, String> {
        let roots: Vec<PathBuf> = if !explicit_roots.is_empty() {
            explicit_roots
                .iter()
                .filter_map(|dir| resolve_node_modules(dir))
                .collect()
        } else if let Some(assets) = web_assets_dir
            && let Some(found) = resolve_node_modules(&assets.join("dsh"))
        {
            vec![found]
        } else if let Some(env_dir) = std::env::var_os("RSI_DSH_RUNTIME_DIR") {
            resolve_node_modules(Path::new(&env_dir)).into_iter().collect()
        } else {
            Vec::new()
        };
        if roots.is_empty() {
            return Ok(None);
        }
        Self::load_from_node_modules_roots(&roots, retained_leases).map(|a| Some(Arc::new(a)))
    }

    pub fn load_from_node_modules_roots(
        roots: &[PathBuf],
        leases: Vec<Arc<rsi_packages::PackageLease>>,
    ) -> Result<Self, String> {
        let frontend_pkg = find_package_dir(roots, "@deepseek-ai/dsh-web-frontend")
            .ok_or_else(|| "missing @deepseek-ai/dsh-web-frontend in DSH runtime roots".to_owned())?;
        let frontend_dist = frontend_pkg.join("dist");
        let index_path = frontend_dist.join("index.html");
        let raw_index_html = std::fs::read_to_string(&index_path).map_err(|e| {
            format!(
                "missing DSH web frontend index at {}: {e}",
                index_path.display()
            )
        })?;
        let mut static_files = HashMap::new();
        load_static_dir(&frontend_dist, "", &mut static_files)?;

        let release_version = find_package_dir(roots, "@deepseek-ai/dsh-client-modules")
            .and_then(|dir| read_package_version(&dir.join("package.json")))
            .unwrap_or_else(|| "0.2.3-alpha.3".into());

        let roster = compose_web_roster(roots)?;
        let synced_defaults = default_synced_configs();
        let mut records_by_id = HashMap::new();
        let mut raw_entries = Vec::new();

        for spec in roster {
            if spec.package_name == OFFICIAL_BRAND_ID {
                let official_pkg = find_package_dir(roots, OFFICIAL_BRAND_ID)
                    .ok_or_else(|| format!("missing {OFFICIAL_BRAND_ID} in DSH runtime roots"))?;
                let official_record = load_package_client(&official_pkg, OFFICIAL_BRAND_ID, None)?;
                let mut inject_set = BTreeSet::from([
                    "@deepseek-ai/dsh-client-ui-slots".to_owned(),
                    "@deepseek-ai/dsh-client-ui-sidebar".to_owned(),
                ]);
                if let Some(extra) = &official_record.entry.inject {
                    inject_set.extend(extra.iter().cloned());
                }
                let wrapped = format!(
                    "{{\nlet originalBrand;\n(function(window){{\n{}}})({{\n  __ModuleLoader__:{{load(definition){{ originalBrand=definition; }}}}\n}});\n{BRAND_CLIENT_CORE}\n}}\n",
                    official_record.prepared_source
                );
                let rev = short_hash_framed(
                    "plugin-artifact",
                    &[&official_record.entry.rev, &wrapped.len().to_string()],
                );
                let entry = WebBootEntry {
                    id: RSI_BRAND_ID.into(),
                    url: combo_reference(&[RSI_BRAND_ID.to_owned()], &rev, false),
                    rev,
                    inject: Some(inject_set.into_iter().collect()),
                    immediately: false,
                    external: Vec::new(),
                    isolation: None,
                    config: None,
                };
                raw_entries.push(entry.clone());
                records_by_id.insert(
                    RSI_BRAND_ID.to_owned(),
                    PluginRecord {
                        entry,
                        package_dir: None,
                        client_path: None,
                        prepared_source: wrapped,
                        fallback_source: format!("/plugins/{RSI_BRAND_ID}/client.js"),
                    },
                );
                continue;
            }
            let Some(pkg_dir) = find_package_dir(roots, &spec.package_name) else {
                continue;
            };
            let Some(mut record) =
                load_optional_web_client(&pkg_dir, &spec.package_name, spec.isolation)?
            else {
                continue;
            };
            if let Some(cfg) = synced_defaults.get(spec.package_name.as_str()) {
                record.entry.config = Some(cfg.clone());
            }
            if records_by_id.contains_key(&record.entry.id) {
                continue;
            }
            raw_entries.push(record.entry.clone());
            records_by_id.insert(record.entry.id.clone(), record);
        }

        let ordered_entries = order_by_module_graph(&raw_entries)?;
        let bootstrap_records: Vec<&PluginRecord> = ordered_entries
            .iter()
            .filter(|e| e.id == CLIENT_MODULES_ID)
            .filter_map(|e| records_by_id.get(&e.id))
            .collect();
        if bootstrap_records.is_empty() {
            return Err("DSH web composition missing @deepseek-ai/dsh-client-modules".into());
        }
        let app_records: Vec<&PluginRecord> = ordered_entries
            .iter()
            .filter(|e| {
                e.id != CLIENT_MODULES_ID
                    && !matches!(e.isolation.as_deref(), Some("script" | "scriptandstyle"))
            })
            .filter_map(|e| records_by_id.get(&e.id))
            .collect();

        let mut batches = Vec::new();
        let mut combo_responses = HashMap::new();
        let mut combo_recipes = HashMap::new();

        for group in partition_combo_records(&bootstrap_records)? {
            let batch = register_combo_batch(
                "bootstrap",
                &group,
                &mut combo_responses,
                &mut combo_recipes,
            );
            batches.push(batch);
        }
        for group in partition_combo_records(&app_records)? {
            let batch = register_combo_batch(
                "application",
                &group,
                &mut combo_responses,
                &mut combo_recipes,
            );
            batches.push(batch);
        }
        for record in records_by_id.values() {
            let ids = vec![record.entry.id.clone()];
            let url = combo_url(&ids, &record.entry.rev, false);
            let map_url = combo_url(&ids, &record.entry.rev, true);
            combo_recipes.entry(map_url).or_insert_with(|| ids.clone());
            if record.entry.isolation.is_some() && !combo_responses.contains_key(&url) {
                let map_search = combo_search(&ids, &record.entry.rev, true);
                let body = build_combo_script(&[record], &map_search);
                combo_responses.insert(url, ("text/javascript; charset=utf-8", CachedBody::new(body)));
            }
        }

        let rev = compute_graph_rev(&ordered_entries, &batches);
        let graph = WebBootGraph {
            rev,
            release: WebBootRelease {
                version: release_version,
            },
            entries: ordered_entries,
            batches,
        };
        let (graph_events, _) = broadcast::channel(32);
        let logo_etag = format!("\"{}\"", short_hash_bytes(LOGO_SVG));

        Ok(Self {
            _leases: leases,
            raw_index_html,
            static_files,
            plugin_records: records_by_id,
            combo_responses,
            combo_recipes,
            state: RwLock::new(MutableGraphState {
                graph,
                theme: ThemeBootSettings::default(),
            }),
            graph_events,
            logo_etag,
        })
    }

    pub fn current_graph(&self) -> WebBootGraph {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .graph
            .clone()
    }

    pub fn subscribe_graph(&self) -> broadcast::Receiver<Value> {
        self.graph_events.subscribe()
    }

    pub fn update_synced_settings(&self, ns: &str, section: &Value) {
        let mut guard = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if ns == "ui-theme" {
            guard.theme = parse_theme_settings(section);
        }
        let target_pkg = match ns {
            "ui-theme" => Some("@deepseek-ai/dsh-client-ui-theme"),
            "ui-chat" => Some("@deepseek-ai/dsh-client-ui-chat"),
            "ui-conversation" => Some("@deepseek-ai/dsh-client-ui-conversation"),
            "ui-settings-account" => Some("@deepseek-ai/dsh-client-ui-settings-account"),
            "ui-workspace" => Some("@deepseek-ai/dsh-client-ui-workspace"),
            "cot-translation" => Some("@deepseek-ai/dsh-experimental-client-ui-cot-translation"),
            _ => None,
        };
        let Some(pkg_id) = target_pkg else {
            return;
        };
        let mut changed = false;
        for entry in &mut guard.graph.entries {
            if entry.id == pkg_id {
                let mut merged = entry
                    .config
                    .clone()
                    .and_then(|v| v.as_object().cloned())
                    .unwrap_or_default();
                if let Some(obj) = section.as_object() {
                    for (k, v) in obj {
                        merged.insert(k.clone(), v.clone());
                    }
                }
                let next_cfg = Value::Object(merged);
                if entry.config.as_ref() != Some(&next_cfg) {
                    entry.config = Some(next_cfg);
                    changed = true;
                }
            }
        }
        if changed {
            guard.graph.rev = compute_graph_rev(&guard.graph.entries, &guard.graph.batches);
            let frame = json!({
                "type": "changed",
                "graph": guard.graph,
            });
            let _ = self.graph_events.send(frame);
        }
    }

    pub fn render_index_html(&self) -> String {
        let (graph, theme) = {
            let guard = self
                .state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (guard.graph.clone(), guard.theme.clone())
        };
        render_dsh_index(&self.raw_index_html, &graph, &theme)
    }

    pub fn serve_http(
        &self,
        method: &Method,
        normalized_path: &str,
        raw_query: Option<&str>,
        headers: &HeaderMap,
    ) -> Option<Response<ApplicationBody>> {
        if normalized_path == "/rsi-brand/logo.svg" {
            return Some(self.serve_logo(method, headers));
        }
        if normalized_path.starts_with("/plugins/") || normalized_path == "/plugins" {
            return Some(self.serve_plugins(method, normalized_path, raw_query, headers));
        }
        if normalized_path == "/" || normalized_path == "/index.html" {
            return Some(self.serve_index(method, headers));
        }
        if let Some(static_file) = self.static_files.get(normalized_path) {
            return Some(serve_static_asset(method, static_file, headers));
        }
        // SPA fallback for document routes (never for /api/* or missing asset extensions).
        if !normalized_path.starts_with("/api")
            && !normalized_path.starts_with("/open-in-app")
            && !has_asset_extension(normalized_path)
        {
            return Some(self.serve_index(method, headers));
        }
        None
    }

    fn serve_logo(&self, method: &Method, req_headers: &HeaderMap) -> Response<ApplicationBody> {
        if method != Method::GET && method != Method::HEAD {
            return empty_status(StatusCode::METHOD_NOT_ALLOWED);
        }
        if if_none_match_matches(req_headers, &self.logo_etag) {
            return Response::builder()
                .status(StatusCode::NOT_MODIFIED)
                .header(header::ETAG, &self.logo_etag)
                .header(header::CACHE_CONTROL, "private, no-cache")
                .body(application_body_empty())
                .expect("304 response");
        }
        build_bytes_response(
            method,
            StatusCode::OK,
            "image/svg+xml",
            "private, no-cache",
            Some(&self.logo_etag),
            Some("script-src 'none'"),
            Bytes::from_static(LOGO_SVG),
            req_headers,
        )
    }

    fn serve_index(&self, method: &Method, req_headers: &HeaderMap) -> Response<ApplicationBody> {
        if method != Method::GET && method != Method::HEAD {
            return empty_status(StatusCode::METHOD_NOT_ALLOWED);
        }
        let html = self.render_index_html();
        build_bytes_response(
            method,
            StatusCode::OK,
            "text/html; charset=utf-8",
            "private, no-store",
            None,
            None,
            Bytes::from(html),
            req_headers,
        )
    }

    fn serve_plugins(
        &self,
        method: &Method,
        path: &str,
        raw_query: Option<&str>,
        req_headers: &HeaderMap,
    ) -> Response<ApplicationBody> {
        if method != Method::GET && method != Method::HEAD {
            return empty_status(StatusCode::METHOD_NOT_ALLOWED);
        }
        if let Some((pkg_name, asset_rel)) = parse_package_asset_path(path) {
            return self.serve_package_asset(method, pkg_name, asset_rel, req_headers);
        }
        let resource_url = match raw_query {
            Some(q) if !q.is_empty() => format!("{path}?{q}"),
            _ => path.to_owned(),
        };
        if let Some((content_type, cached)) = self.combo_responses.get(&resource_url) {
            return build_cached_response(
                method,
                StatusCode::OK,
                content_type,
                IMMUTABLE_CACHE,
                None,
                None,
                cached,
                req_headers,
            );
        }
        if let Some(single_body) = self.build_direct_single_combo(&resource_url) {
            return build_bytes_response(
                method,
                StatusCode::OK,
                "text/javascript; charset=utf-8",
                IMMUTABLE_CACHE,
                None,
                None,
                single_body,
                req_headers,
            );
        }
        if let Some(ids) = self.combo_recipes.get(&resource_url) {
            let map_bytes = self.build_combo_source_map(ids, "client.js");
            return build_bytes_response(
                method,
                StatusCode::OK,
                "application/json; charset=utf-8",
                IMMUTABLE_CACHE,
                None,
                None,
                map_bytes,
                req_headers,
            );
        }
        if let Some((content_type, bytes)) = self.serve_chunk(&resource_url, path, raw_query) {
            return build_bytes_response(
                method,
                StatusCode::OK,
                content_type,
                IMMUTABLE_CACHE,
                None,
                None,
                bytes,
                req_headers,
            );
        }
        empty_status(StatusCode::NOT_FOUND)
    }

    fn build_direct_single_combo(&self, resource_url: &str) -> Option<Bytes> {
        let map_url = resource_url.replacen("/client.js&rev=", "/client.js.map&rev=", 1);
        let ids = self.combo_recipes.get(&map_url)?;
        if ids.len() != 1 {
            return None;
        }
        let record = self.plugin_records.get(&ids[0])?;
        let map_search = combo_search(ids, &record.entry.rev, true);
        Some(build_combo_script(&[record], &map_search))
    }

    fn serve_chunk(
        &self,
        _resource_url: &str,
        path: &str,
        raw_query: Option<&str>,
    ) -> Option<(&'static str, Bytes)> {
        let query = raw_query?;
        for record in self.plugin_records.values() {
            let prefix = format!("/plugins/{}/", record.entry.id);
            let Some(requested) = path.strip_prefix(&prefix) else {
                continue;
            };
            let is_map = requested.ends_with(".map");
            let file_name = if is_map {
                requested.strip_suffix(".map")?
            } else {
                requested
            };
            if !is_valid_chunk_file(file_name) {
                return None;
            }
            let expected_query = format!("rev={}", record.entry.rev);
            if query != expected_query {
                return None;
            }
            let client_dir = record.client_path.as_ref()?.parent()?;
            let chunk_path = client_dir.join(file_name);
            let raw = std::fs::read(&chunk_path).ok()?;
            let (prepared, fallback) = prepare_js_source(&raw, &record.entry.id, file_name);
            if is_map {
                let map_json = build_single_source_map(&chunk_path, &prepared, &fallback, file_name);
                return Some(("application/json; charset=utf-8", Bytes::from(map_json)));
            }
            let map_ref = format!("{file_name}.map?rev={}", record.entry.rev);
            let script = format!("{prepared};\n//# sourceMappingURL={map_ref}\n");
            return Some(("text/javascript; charset=utf-8", Bytes::from(script)));
        }
        None
    }

    fn serve_package_asset(
        &self,
        method: &Method,
        pkg_name: &str,
        asset_rel: &str,
        req_headers: &HeaderMap,
    ) -> Response<ApplicationBody> {
        let Some(record) = self.plugin_records.get(pkg_name) else {
            return empty_status(StatusCode::NOT_FOUND);
        };
        let Some(pkg_dir) = &record.package_dir else {
            return empty_status(StatusCode::NOT_FOUND);
        };
        let Ok(decoded) = percent_decode_str(asset_rel).decode_utf8() else {
            return empty_status(StatusCode::NOT_FOUND);
        };
        if decoded.is_empty() {
            return empty_status(StatusCode::NOT_FOUND);
        }
        let Some(resolved) = resolve_exported_package_asset(pkg_dir, &decoded) else {
            return empty_status(StatusCode::NOT_FOUND);
        };
        let Some(media_type) = asset_media_type(&resolved) else {
            return empty_status(StatusCode::NOT_FOUND);
        };
        let etag = format!("\"{asset_rel}\"");
        if if_none_match_matches(req_headers, &etag) {
            return Response::builder()
                .status(StatusCode::NOT_MODIFIED)
                .header(header::CONTENT_TYPE, media_type)
                .header(header::CACHE_CONTROL, IMMUTABLE_CACHE)
                .header(header::ETAG, &etag)
                .header("x-content-type-options", "nosniff")
                .body(application_body_empty())
                .expect("304 asset response");
        }
        let Ok(bytes) = std::fs::read(&resolved) else {
            return empty_status(StatusCode::NOT_FOUND);
        };
        let csp = (media_type == "image/svg+xml").then_some("script-src 'none'");
        build_bytes_response(
            method,
            StatusCode::OK,
            media_type,
            IMMUTABLE_CACHE,
            Some(&etag),
            csp,
            Bytes::from(bytes),
            req_headers,
        )
    }

    fn build_combo_source_map(&self, ids: &[String], file_name: &str) -> Bytes {
        let mut sections = Vec::with_capacity(ids.len());
        let mut line = 0usize;
        for id in ids {
            if let Some(record) = self.plugin_records.get(id) {
                let map = record
                    .client_path
                    .as_deref()
                    .and_then(|p| read_authored_source_map(p, id))
                    .unwrap_or_else(|| {
                        identity_section_map(&record.prepared_source, &record.fallback_source)
                    });
                sections.push(json!({
                    "offset": { "line": line, "column": 0 },
                    "map": map,
                }));
                line += newline_count(&record.prepared_source) + 1;
            }
        }
        let doc = json!({
            "version": 3,
            "file": file_name,
            "sections": sections,
        });
        Bytes::from(format!("{doc}\n"))
    }
}

fn resolve_node_modules(candidate: &Path) -> Option<PathBuf> {
    let direct = candidate.join("node_modules");
    if direct.join("@deepseek-ai").is_dir() {
        return Some(direct);
    }
    if candidate.join("@deepseek-ai").is_dir() {
        return Some(candidate.to_path_buf());
    }
    None
}

fn find_package_dir(roots: &[PathBuf], pkg_name: &str) -> Option<PathBuf> {
    for root in roots {
        let dir = package_dir(root, pkg_name);
        if dir.join("package.json").is_file() {
            return Some(dir);
        }
    }
    None
}

#[derive(Clone, Debug)]
struct RosterSpec {
    id: String,
    package_name: String,
    disabled: bool,
    isolation: Option<String>,
}

fn compose_web_roster(roots: &[PathBuf]) -> Result<Vec<RosterSpec>, String> {
    let mut rows: Vec<RosterSpec> = Vec::new();
    for pkg in ["@deepseek-ai/dsh-base", "@deepseek-ai/dsh-web-app"] {
        if let Some(dir) = find_package_dir(roots, pkg) {
            let patch_path = dir.join("cordis.patch.yml");
            if patch_path.is_file() {
                let content =
                    std::fs::read_to_string(patch_path).map_err(|e| format!("patch read: {e}"))?;
                apply_patch_text(&content, &mut rows);
            }
        }
    }
    // Disable remote-connection (owner credentials come from native Host).
    for row in &mut rows {
        if row.id == "remote-connection" {
            row.disabled = true;
        }
    }
    let mut active: Vec<RosterSpec> = rows
        .into_iter()
        .filter(|r| !r.disabled && !r.package_name.is_empty() && is_root_package(&r.package_name))
        .collect();
    // Dynamic dual-face packages mounted at runtime in DSH web profile:
    for extra in [
        "@deepseek-ai/dsh-client-ui-directory-picker-browse",
        "@deepseek-ai/dsh-client-ui-plugin-market",
    ] {
        if !active.iter().any(|r| r.package_name == extra) && find_package_dir(roots, extra).is_some()
        {
            active.push(RosterSpec {
                id: extra.to_owned(),
                package_name: extra.to_owned(),
                disabled: false,
                isolation: None,
            });
        }
    }
    Ok(active)
}

fn apply_patch_text(content: &str, rows: &mut Vec<RosterSpec>) {
    #[derive(Default)]
    struct Item {
        indent: usize,
        id: Option<String>,
        name: Option<String>,
        disabled: Option<bool>,
        isolation: Option<String>,
    }
    let commit = |item: Item, rows: &mut Vec<RosterSpec>| {
        let Some(id) = item.id else {
            return;
        };
        if let Some(existing) = rows.iter_mut().find(|r| r.id == id) {
            if let Some(name) = item.name {
                existing.package_name = name;
            }
            if let Some(disabled) = item.disabled {
                existing.disabled = disabled;
            }
            if item.isolation.is_some() {
                existing.isolation = item.isolation;
            }
        } else if let Some(name) = item.name {
            rows.push(RosterSpec {
                id,
                package_name: name,
                disabled: item.disabled.unwrap_or(false),
                isolation: item.isolation,
            });
        }
    };

    let mut current: Option<Item> = None;
    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = raw_line.len() - raw_line.trim_start().len();
        if let Some(rest) = trimmed.strip_prefix("- id:") {
            if let Some(prev) = current.take() {
                commit(prev, rows);
            }
            current = Some(Item {
                indent,
                id: Some(unquote_yaml(rest.trim())),
                ..Item::default()
            });
            continue;
        }
        if trimmed.starts_with("- insert:") {
            if let Some(prev) = current.take() {
                commit(prev, rows);
            }
            continue;
        }
        let Some(active) = current.as_mut() else {
            continue;
        };
        // Only inspect direct fields of this list item (`indent + 2`), not nested `config:` keys.
        if indent != active.indent + 2 {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("name:") {
            active.name = Some(unquote_yaml(rest.trim()));
        } else if let Some(rest) = trimmed.strip_prefix("disabled:") {
            let val = rest.trim();
            let is_disabled = if val == "true" {
                true
            } else if val == "false" {
                false
            } else {
                // `!!js "ctx.get('profileContext')?.name !== 'desktop'"` is disabled in web profile;
                // `!!js "!ctx.get('profileContext')"` is enabled because we provide profile management.
                val.contains("!== 'desktop'") || val.contains("!== \"desktop\"")
            };
            active.disabled = Some(is_disabled);
        } else if let Some(rest) = trimmed.strip_prefix("__unstable_enable_client_isolation:") {
            let val = unquote_yaml(rest.trim());
            if !val.is_empty() && val != "null" {
                active.isolation = Some(val);
            }
        }
    }
    if let Some(prev) = current {
        commit(prev, rows);
    }
}

fn unquote_yaml(input: &str) -> String {
    let s = input.trim();
    if (s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2)
        || (s.starts_with('"') && s.ends_with('"') && s.len() >= 2)
    {
        s[1..s.len() - 1].to_owned()
    } else {
        s.to_owned()
    }
}

fn is_root_package(name: &str) -> bool {
    let parts = name.split('/').count();
    if name.starts_with('@') {
        parts == 2
    } else {
        parts == 1 && !name.starts_with("cordis:")
    }
}

fn package_dir(node_modules: &Path, pkg_name: &str) -> PathBuf {
    let mut out = node_modules.to_path_buf();
    for seg in pkg_name.split('/') {
        out.push(seg);
    }
    out
}

fn read_package_version(pkg_json: &Path) -> Option<String> {
    let bytes = std::fs::read(pkg_json).ok()?;
    let val: Value = serde_json::from_slice(&bytes).ok()?;
    val.get("version")?.as_str().map(ToOwned::to_owned)
}

fn load_optional_web_client(
    pkg_dir: &Path,
    expected_name: &str,
    isolation: Option<String>,
) -> Result<Option<PluginRecord>, String> {
    let pkg_json_path = pkg_dir.join("package.json");
    let pkg: Value = serde_json::from_slice(
        &std::fs::read(&pkg_json_path)
            .map_err(|e| format!("read {}: {e}", pkg_json_path.display()))?,
    )
    .map_err(|e| format!("parse {}: {e}", pkg_json_path.display()))?;
    let Some(client_decl) = pkg.get("dsh").and_then(|d| d.get("client")) else {
        return Ok(None);
    };
    if client_decl.get("platform").and_then(Value::as_str) != Some("web") {
        return Ok(None);
    }
    load_package_client(pkg_dir, expected_name, isolation).map(Some)
}

fn load_package_client(
    pkg_dir: &Path,
    expected_name: &str,
    isolation: Option<String>,
) -> Result<PluginRecord, String> {
    let pkg_json_path = pkg_dir.join("package.json");
    let pkg: Value = serde_json::from_slice(
        &std::fs::read(&pkg_json_path)
            .map_err(|e| format!("read {}: {e}", pkg_json_path.display()))?,
    )
    .map_err(|e| format!("parse {}: {e}", pkg_json_path.display()))?;
    let pkg_name = pkg
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(expected_name)
        .to_owned();
    let client_decl = pkg
        .get("dsh")
        .and_then(|d| d.get("client"))
        .ok_or_else(|| format!("{pkg_name} missing dsh.client"))?;
    let client_rel = resolve_client_export(pkg.get("exports"))
        .ok_or_else(|| format!("{pkg_name} exports[\"./client\"] missing"))?;
    let client_path = pkg_dir.join(client_rel.trim_start_matches("./"));
    let meta = std::fs::metadata(&client_path)
        .map_err(|e| format!("stat {}: {e}", client_path.display()))?;
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis());
    let rev = short_hash_framed(
        "plugin-artifact",
        &[&mtime_ms.to_string(), &meta.len().to_string()],
    );
    let raw_bundle =
        std::fs::read(&client_path).map_err(|e| format!("read {}: {e}", client_path.display()))?;
    let (prepared_source, fallback_source) = prepare_js_source(&raw_bundle, &pkg_name, "client.js");

    let inject = client_decl
        .get("inject")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        });
    let external = client_decl
        .get("external")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let immediately = client_decl
        .get("immediately")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let entry = WebBootEntry {
        id: pkg_name.clone(),
        url: combo_reference(std::slice::from_ref(&pkg_name), &rev, false),
        rev,
        inject,
        immediately,
        external,
        isolation,
        config: None,
    };
    Ok(PluginRecord {
        entry,
        package_dir: Some(pkg_dir.to_path_buf()),
        client_path: Some(client_path),
        prepared_source,
        fallback_source,
    })
}

fn resolve_client_export(exports_field: Option<&Value>) -> Option<&str> {
    let client = exports_field?.get("./client")?;
    if let Some(s) = client.as_str() {
        return Some(s);
    }
    client.get("default")?.as_str()
}

fn prepare_js_source(raw: &[u8], pkg_id: &str, file_name: &str) -> (String, String) {
    let mut source = String::from_utf8_lossy(raw).into_owned();
    let mut source_url: Option<String> = None;
    for _ in 0..2 {
        let trimmed = source.trim_end_matches(['\r', '\n']);
        if let Some(idx) = trimmed.rfind("\n//# sourceMappingURL=") {
            source.truncate(idx);
        } else if trimmed.starts_with("//# sourceMappingURL=") {
            source.clear();
        } else if let Some(idx) = trimmed.rfind("\n//# sourceURL=") {
            source_url = Some(trimmed[idx + "\n//# sourceURL=".len()..].trim().to_owned());
            source.truncate(idx);
        }
    }
    if !source.ends_with('\n') {
        source.push('\n');
    }
    let fallback = match source_url {
        None => format!("/plugins/{pkg_id}/{file_name}"),
        Some(u) if u.starts_with('/') || u.contains(':') => u,
        Some(u) => format!("/{u}"),
    };
    (source, fallback)
}

fn order_by_module_graph(entries: &[WebBootEntry]) -> Result<Vec<WebBootEntry>, String> {
    let mut by_id = HashMap::with_capacity(entries.len());
    for (idx, e) in entries.iter().enumerate() {
        by_id.insert(e.id.as_str(), idx);
    }
    let mut placed = vec![false; entries.len()];
    let mut visiting = vec![false; entries.len()];
    let mut ordered = Vec::with_capacity(entries.len());

    fn visit(
        idx: usize,
        entries: &[WebBootEntry],
        by_id: &HashMap<&str, usize>,
        placed: &mut [bool],
        visiting: &mut [bool],
        ordered: &mut Vec<WebBootEntry>,
    ) -> Result<(), String> {
        if placed[idx] {
            return Ok(());
        }
        if visiting[idx] {
            return Err(format!(
                "client-modules: module graph cycle at {}",
                entries[idx].id
            ));
        }
        visiting[idx] = true;
        for ext in &entries[idx].external {
            let stripped = ext.strip_suffix("/client").unwrap_or(ext.as_str());
            let dep_idx = by_id
                .get(ext.as_str())
                .or_else(|| by_id.get(stripped))
                .copied();
            if let Some(dep) = dep_idx {
                if dep == idx {
                    return Err(format!("client-modules: {} requests itself", entries[idx].id));
                }
                visit(dep, entries, by_id, placed, visiting, ordered)?;
            }
        }
        visiting[idx] = false;
        placed[idx] = true;
        ordered.push(entries[idx].clone());
        Ok(())
    }

    for idx in 0..entries.len() {
        visit(idx, entries, &by_id, &mut placed, &mut visiting, &mut ordered)?;
    }
    Ok(ordered)
}

fn combo_map_reference_len(ids_len_sum: usize, count: usize, rev_len: usize) -> usize {
    if count == 0 {
        return 0;
    }
    // "plugins/$combo??" (16) + sum(id.len() + "/client.js.map".len() [14]) + commas (count - 1) + "&rev=" (5) + rev_len
    16 + ids_len_sum + count * 14 + (count - 1) + 5 + rev_len
}

fn partition_combo_records<'a>(
    records: &[&'a PluginRecord],
) -> Result<Vec<Vec<&'a PluginRecord>>, String> {
    let mut groups = Vec::new();
    let mut current: Vec<&'a PluginRecord> = Vec::new();
    let mut ids_len_sum = 0usize;
    for &record in records {
        let next_sum = ids_len_sum + record.entry.id.len();
        let next_count = current.len() + 1;
        if combo_map_reference_len(next_sum, next_count, COMBO_REV_PLACEHOLDER.len())
            <= MAX_COMBO_URL_BYTES
        {
            ids_len_sum = next_sum;
            current.push(record);
            continue;
        }
        if current.is_empty() {
            return Err(format!(
                "client-modules: {} exceeds combo URL limit",
                record.entry.id
            ));
        }
        groups.push(std::mem::take(&mut current));
        ids_len_sum = record.entry.id.len();
        if combo_map_reference_len(ids_len_sum, 1, COMBO_REV_PLACEHOLDER.len())
            > MAX_COMBO_URL_BYTES
        {
            return Err(format!(
                "client-modules: {} exceeds combo URL limit",
                record.entry.id
            ));
        }
        current.push(record);
    }
    if !current.is_empty() {
        groups.push(current);
    }
    Ok(groups)
}

fn register_combo_batch(
    phase: &'static str,
    records: &[&PluginRecord],
    combo_responses: &mut HashMap<String, (&'static str, CachedBody)>,
    combo_recipes: &mut HashMap<String, Vec<String>>,
) -> WebBootBatch {
    let mut parts_owned = Vec::with_capacity(records.len() * 2);
    let mut entries = Vec::with_capacity(records.len());
    for r in records {
        parts_owned.push(r.entry.id.as_str());
        parts_owned.push(r.entry.rev.as_str());
        entries.push(r.entry.id.clone());
    }
    let rev = short_hash_framed("combo", &parts_owned);
    let url = combo_url(&entries, &rev, false);
    let map_url = combo_url(&entries, &rev, true);
    let map_search = combo_search(&entries, &rev, true);
    let body = build_combo_script(records, &map_search);
    combo_responses.insert(
        url.clone(),
        ("text/javascript; charset=utf-8", CachedBody::new(body)),
    );
    combo_recipes.insert(map_url, entries.clone());
    WebBootBatch {
        phase,
        url: url[1..].to_owned(),
        rev,
        entries,
    }
}

fn build_combo_script(records: &[&PluginRecord], source_map_ref: &str) -> Bytes {
    let total_len: usize = records
        .iter()
        .map(|r| r.prepared_source.len() + 2)
        .sum::<usize>()
        + source_map_ref.len()
        + 32;
    let mut out = String::with_capacity(total_len);
    for r in records {
        out.push_str(&r.prepared_source);
        out.push_str(";\n");
    }
    out.push_str("//# sourceMappingURL=");
    out.push_str(source_map_ref);
    out.push('\n');
    Bytes::from(out)
}

fn combo_search(ids: &[String], rev: &str, source_map: bool) -> String {
    let suffix = if source_map {
        "/client.js.map"
    } else {
        "/client.js"
    };
    let joined = ids
        .iter()
        .map(|id| format!("{id}{suffix}"))
        .collect::<Vec<_>>()
        .join(",");
    format!("??{joined}&rev={rev}")
}

fn combo_url(ids: &[String], rev: &str, source_map: bool) -> String {
    format!("/plugins/{}", combo_search(ids, rev, source_map))
}

fn combo_reference(ids: &[String], rev: &str, source_map: bool) -> String {
    format!("plugins/{}", combo_search(ids, rev, source_map))
}

fn short_hash_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(&digest[..6])
}

fn short_hash_framed(domain: &str, parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(domain.as_bytes());
    hasher.update([0u8]);
    for part in parts {
        hasher.update(format!("{}:", part.len()).as_bytes());
        hasher.update(part.as_bytes());
    }
    let digest = hasher.finalize();
    hex::encode(&digest[..6])
}

fn compute_graph_rev(entries: &[WebBootEntry], batches: &[WebBootBatch]) -> String {
    let payload = serde_json::to_vec(&json!({
        "entries": entries,
        "batches": batches,
    }))
    .unwrap_or_default();
    short_hash_bytes(&payload)
}

fn render_dsh_index(raw_html: &str, graph: &WebBootGraph, theme: &ThemeBootSettings) -> String {
    let mut head = String::with_capacity(16 * 1024);
    let mut body = String::with_capacity(1024);

    // 1. Base href so `/document/` and `/` resolve relative `plugins/...` and `api/...` identically.
    head.push_str(r#"<base href="./">"#);
    // 2. Pre-plugin theme style & body palette script (`@deepseek-ai/dsh-client-ui-theme`).
    head.push_str("<style>");
    head.push_str(&boot_theme_style(&theme.preference));
    head.push_str("</style>");
    body.push_str("<script>");
    body.push_str(&boot_theme_body_script(theme));
    body.push_str("</script>");

    // 3. Standard Host globals (`0.2.3-alpha.3` `webserver/index-inject` subscribers).
    push_global(
        &mut head,
        "__DSH_REMOTE_ACCESS__",
        &json!({ "type": "baseline", "owner": true }),
    );
    push_global(
        &mut head,
        "__DSH_CONNECTION_RECOVERY__",
        &json!({
            "backoffBaseMs": 500,
            "backoffFactor": 2,
            "backoffMaxMs": 10000,
            "generationReadyWarnMs": 3000,
            "generationReadyTimeoutMs": 15000
        }),
    );
    push_global(
        &mut head,
        "__DSH_SHORTCUTS_CONFIG__",
        &json!({ "stopSequenceMs": 500 }),
    );
    push_global(
        &mut head,
        "__DSH_CONTACT_CONFIG__",
        &json!({
            "contactFormUrl": "https://trtgsjkv6r.feishu.cn/share/base/form/shrcnlCoGElW7MQznGy9r3YYXcg?hide_uid=1&hide_device_info=1&hide_harness_version=1",
            "contactSource": ""
        }),
    );
    push_global(
        &mut head,
        "__DSH_MODELS_ONBOARDING__",
        &json!({ "credentialOnboarding": true }),
    );
    push_global(
        &mut head,
        "__DSH_DOCUMENT_PREVIEW_CONFIG__",
        &json!({
            "office": {
                "maxCachedEntries": 8,
                "maxCachedBytes": 67_108_864_u64,
                "maxPending": 8,
                "maxReaders": 32
            },
            "excel": {
                "maxBytes": 16_777_216_u64,
                "maxCells": 250_000_u64,
                "timeoutMs": 15000
            }
        }),
    );

    // 4. ModuleLoader queue + application preloads + bootstrap script + `__DSH_BOOT__`.
    head.push_str("<script>");
    head.push_str(&module_loader_queue_script());
    head.push_str("</script>");
    for batch in &graph.batches {
        if batch.phase == "application" {
            head.push_str(r#"<link rel="preload" as="script" href=""#);
            head.push_str(&escape_html_attr(&batch.url));
            head.push_str(r#"">"#);
        }
    }
    for batch in &graph.batches {
        if batch.phase == "bootstrap" {
            head.push_str(r#"<script src=""#);
            head.push_str(&escape_html_attr(&batch.url));
            head.push_str(r#""></script>"#);
        }
    }
    push_global(
        &mut head,
        "__DSH_BOOT__",
        &serde_json::to_value(graph).expect("graph serializes"),
    );

    // 5. Optional Tauri desktop bridge handshake (`rsi-desktop`).
    head.push_str("<script>");
    head.push_str(DESKTOP_BRIDGE_SCRIPT);
    head.push_str("</script>");

    // 6. Boot-readiness deferred resolution (`READY_MARKUP`).
    body.push_str(
        "<script>(globalThis.__DSH_BOOT_READY__ ??= Promise.withResolvers()).resolve()</script>",
    );

    let after_head = splice_after_tag(raw_html, "head", &head);
    splice_after_tag(&after_head, "body", &body)
}

fn push_global(target: &mut String, name: &str, value: &Value) {
    let encoded_name = serde_json::to_string(name)
        .unwrap_or_default()
        .replace('<', "\\u003c");
    let encoded_val = serde_json::to_string(value)
        .unwrap_or_else(|_| "null".into())
        .replace('<', "\\u003c");
    target.push_str("<script>globalThis[");
    target.push_str(&encoded_name);
    target.push_str("] = ");
    target.push_str(&encoded_val);
    target.push_str("</script>");
}

fn module_loader_queue_script() -> String {
    format!(
        r#"(()=>{{
const pendingQueue=[]
window.__ModuleLoader__={{
  mode:"queue",
  pendingQueue,
  load(registration){{pendingQueue.push(registration)}},
  create(options){{
    if(this.mode!=="queue")throw new Error("client-modules: window.__ModuleLoader__.create called after module-system boot")
    const index=pendingQueue.findIndex(registration=>registration.id==="{CLIENT_MODULES_ID}")
    const registration=pendingQueue[index]
    if(registration===undefined)throw new Error("client-modules: HTML did not preload {CLIENT_MODULES_ID}/client.js")
    pendingQueue.splice(index,1)
    const exports=registration.factory(specifier=>{{
      throw new Error('client-modules: {CLIENT_MODULES_ID}/client.js requested external "'+specifier+'" before the module system existed')
    }})
    if(typeof exports!=="object"||exports===null||typeof exports.createClientModuleSystem!=="function"||typeof exports.apply!=="function"){{
      throw new Error("client-modules: {CLIENT_MODULES_ID}/client.js did not export the bootstrap module face")
    }}
    return exports.createClientModuleSystem(this,{{id:registration.id,exports}},options)
  }}
}}
}})()"#
    )
}

fn boot_theme_style(preference: &str) -> String {
    let light = ":root{color-scheme:light}body{background-color:#fff;--dsh-boot-bg:#fff}";
    let dark = ":root{color-scheme:dark}body{background-color:#151517;--dsh-boot-bg:#151517}";
    match preference {
        "light" => light.into(),
        "dark" => dark.into(),
        _ => format!("{light}@media(prefers-color-scheme:dark){{{dark}}}"),
    }
}

fn boot_theme_body_script(theme: &ThemeBootSettings) -> String {
    let pref = serde_json::to_string(&theme.preference).unwrap_or_else(|_| "\"system\"".into());
    let mut extras = format!(
        "\n  document.body.style.setProperty(\"--dsh-content-font-size\", \"{}px\")\n  document.body.style.setProperty(\"--dsh-code-font-size\", \"{}px\")\n  document.body.style.setProperty(\"--dsh-terminal-font-size\", \"{}px\")",
        theme.font_size, theme.code_font_size, theme.terminal_font_size
    );
    for (var, raw) in [
        ("--dsh-font-family-text", &theme.text_font_family),
        ("--dsh-font-family-code", &theme.code_font_family),
        ("--dsh-font-family-terminal", &theme.terminal_font_family),
    ] {
        let normalized = normalize_font_family(raw);
        if !normalized.is_empty()
            && let Ok(encoded) = serde_json::to_string(&normalized)
        {
            extras.push_str(&format!(
                "\n  document.body.style.setProperty(\"{var}\", {encoded})"
            ));
        }
    }
    format!(
        "(() => {{\n  const preference = {pref}\n  const systemDark = preference === 'system'\n    && typeof matchMedia !== 'undefined'\n    && matchMedia('(prefers-color-scheme: dark)').matches\n  const dark = preference === 'dark' || systemDark\n  document.documentElement.dataset.dsThemeSource = preference\n  document.body.toggleAttribute('data-ds-dark-theme', dark){extras}\n}})()"
    )
}

fn normalize_font_family(value: &str) -> String {
    const GENERICS: &[&str] = &[
        "serif",
        "sans-serif",
        "monospace",
        "cursive",
        "fantasy",
        "system-ui",
        "ui-serif",
        "ui-sans-serif",
        "ui-monospace",
        "ui-rounded",
        "emoji",
        "math",
        "fangsong",
        "-apple-system",
        "blinkmacsystemfont",
    ];
    value
        .split(',')
        .map(|part| {
            part.chars()
                .filter(|c| !matches!(c, '"' | '\'' | '\\' | '<' | '>') && !c.is_control())
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|name| !name.is_empty())
        .map(|name| {
            if GENERICS.contains(&name.to_ascii_lowercase().as_str()) {
                name
            } else {
                format!("\"{name}\"")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn parse_theme_settings(section: &Value) -> ThemeBootSettings {
    let mut out = ThemeBootSettings::default();
    if let Some(p) = section.get("preference").and_then(Value::as_str)
        && matches!(p, "light" | "dark" | "system")
    {
        out.preference = p.to_owned();
    }
    if let Some(n) = section.get("fontSize").and_then(Value::as_u64) {
        out.font_size = (n as u32).clamp(10, 22);
    }
    if let Some(n) = section.get("codeFontSize").and_then(Value::as_u64) {
        out.code_font_size = (n as u32).clamp(10, 16);
    }
    if let Some(n) = section.get("terminalFontSize").and_then(Value::as_u64) {
        out.terminal_font_size = (n as u32).clamp(10, 20);
    }
    if let Some(s) = section.get("textFontFamily").and_then(Value::as_str) {
        out.text_font_family = s.to_owned();
    }
    if let Some(s) = section.get("codeFontFamily").and_then(Value::as_str) {
        out.code_font_family = s.to_owned();
    }
    if let Some(s) = section.get("terminalFontFamily").and_then(Value::as_str) {
        out.terminal_font_family = s.to_owned();
    }
    out
}

fn splice_after_tag(html: &str, tag: &str, markup: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let needle = format!("<{tag}");
    if let Some(start) = lower.find(&needle) {
        let after = start + needle.len();
        let valid_boundary = html
            .as_bytes()
            .get(after)
            .is_some_and(|b| matches!(b, b'>' | b' ' | b'\t' | b'\r' | b'\n'));
        if valid_boundary && let Some(rel_close) = html[after..].find('>') {
            let insert_at = after + rel_close + 1;
            let mut out = String::with_capacity(html.len() + markup.len());
            out.push_str(&html[..insert_at]);
            out.push_str(markup);
            out.push_str(&html[insert_at..]);
            return out;
        }
    }
    if tag == "head" {
        format!("{markup}{html}")
    } else {
        format!("{html}{markup}")
    }
}

fn escape_html_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn default_synced_configs() -> HashMap<&'static str, Value> {
    HashMap::from([
        (
            "@deepseek-ai/dsh-client-connection",
            json!({
                "recovery": {
                    "backoffBaseMs": 500,
                    "backoffFactor": 2,
                    "backoffMaxMs": 10000,
                    "generationReadyWarnMs": 3000,
                    "generationReadyTimeoutMs": 15000
                }
            }),
        ),
        ("@deepseek-ai/dsh-client-locale", json!({})),
        (
            "@deepseek-ai/dsh-client-shortcuts",
            json!({ "stopSequenceMs": 500 }),
        ),
        (
            "@deepseek-ai/dsh-client-ui-account-notifications",
            json!({ "notificationPollIntervalMs": 600_000 }),
        ),
        (
            "@deepseek-ai/dsh-client-ui-chat",
            json!({
                "collapseTiming": "completion",
                "foldedReplies": "all",
                "performanceUsage": "detailed",
                "linkOpening": "sidebar"
            }),
        ),
        (
            "@deepseek-ai/dsh-client-ui-context-menu",
            json!({ "resolutionTimeoutMs": 1000 }),
        ),
        (
            "@deepseek-ai/dsh-client-ui-conversation",
            json!({ "busyEnter": "queue", "maxConcurrentFileUploads": 2 }),
        ),
        (
            "@deepseek-ai/dsh-client-ui-settings",
            json!({ "enabled": true }),
        ),
        (
            "@deepseek-ai/dsh-client-ui-settings-account",
            json!({
                "version": 1,
                "step": "welcome",
                "usage": "compact",
                "developerTools": false
            }),
        ),
        ("@deepseek-ai/dsh-client-ui-settings-general", json!({})),
        (
            "@deepseek-ai/dsh-client-ui-settings-models",
            json!({ "credentialOnboarding": true }),
        ),
        (
            "@deepseek-ai/dsh-client-ui-sidebar-documentpreview",
            json!({
                "office": {
                    "maxCachedEntries": 8,
                    "maxCachedBytes": 67_108_864_u64,
                    "maxPending": 8,
                    "maxReaders": 32
                },
                "excel": {
                    "maxBytes": 16_777_216_u64,
                    "maxCells": 250_000_u64,
                    "timeoutMs": 15000
                }
            }),
        ),
        (
            "@deepseek-ai/dsh-client-ui-theme",
            json!({
                "preference": "system",
                "fontSize": 14,
                "codeFontSize": 11,
                "terminalFontSize": 13,
                "textFontFamily": "",
                "codeFontFamily": "",
                "terminalFontFamily": ""
            }),
        ),
        (
            "@deepseek-ai/dsh-client-ui-workspace",
            json!({ "recentViewLimit": 10 }),
        ),
        (
            "@deepseek-ai/dsh-experimental-client-ui-cot-translation",
            json!({ "provider": "bing", "targetLanguage": "auto" }),
        ),
        (
            "@deepseek-ai/dsh-timeline",
            json!({
                "reportsEnabled": true,
                "intervalMs": 900_000,
                "rollupFactors": [4, 4],
                "language": "ui",
                "progressDecimals": 2,
                "segmentedProgress": true,
                "allowTodo": false,
                "autoOpenSidebar": true,
                "reminderIterations": 24,
                "taskPrompt": "Use short, outcome-based titles. Break deliverables into checkable child actions. State the result or blocker in note. Use details for evidence, limits, and the effect on the goal. Explain unfamiliar names and what meaningful measurements show. Include counts only when they answer the user's question.",
                "summaryPrompt": "Focus on what changed and why it matters to the user's goal. Lead with a concrete result or finding. Add useful evidence, consequences, and remaining gaps when the record supports them.",
                "levelPrompts": []
            }),
        ),
    ])
}

fn load_static_dir(
    dir: &Path,
    prefix: &str,
    out: &mut HashMap<String, StaticFile>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("read_dir {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let path = entry.path();
        let route = format!("{prefix}/{name_str}");
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        if file_type.is_dir() {
            load_static_dir(&path, &route, out)?;
        } else if file_type.is_file() && route != "/index.html" {
            let bytes = Bytes::from(std::fs::read(&path).map_err(|e| e.to_string())?);
            let etag = format!("\"{}\"", short_hash_bytes(&bytes));
            out.insert(
                route.clone(),
                StaticFile {
                    body: CachedBody::new(bytes),
                    content_type: static_media_type(&path),
                    immutable: route.starts_with("/assets/"),
                    etag,
                },
            );
        }
    }
    Ok(())
}

fn serve_static_asset(
    method: &Method,
    file: &StaticFile,
    req_headers: &HeaderMap,
) -> Response<ApplicationBody> {
    if method != Method::GET && method != Method::HEAD {
        return empty_status(StatusCode::METHOD_NOT_ALLOWED);
    }
    let cache = if file.immutable {
        IMMUTABLE_CACHE
    } else {
        "public, max-age=0, must-revalidate"
    };
    if if_none_match_matches(req_headers, &file.etag) {
        return Response::builder()
            .status(StatusCode::NOT_MODIFIED)
            .header(header::CONTENT_TYPE, file.content_type)
            .header(header::CACHE_CONTROL, cache)
            .header(header::ETAG, &file.etag)
            .body(application_body_empty())
            .expect("304 static response");
    }
    build_cached_response(
        method,
        StatusCode::OK,
        file.content_type,
        cache,
        Some(&file.etag),
        None,
        &file.body,
        req_headers,
    )
}

fn compress_gzip_if_smaller(raw: &Bytes) -> Option<Bytes> {
    let mut encoder = GzEncoder::new(Vec::with_capacity(raw.len() / 2), Compression::fast());
    if encoder.write_all(raw).is_ok()
        && let Ok(compressed) = encoder.finish()
        && compressed.len() < raw.len()
    {
        Some(Bytes::from(compressed))
    } else {
        None
    }
}

fn build_cached_response(
    method: &Method,
    status: StatusCode,
    content_type: &str,
    cache_control: &str,
    etag: Option<&str>,
    csp: Option<&str>,
    cached: &CachedBody,
    req_headers: &HeaderMap,
) -> Response<ApplicationBody> {
    let compressible = is_compressible_type(content_type) && cached.raw.len() >= 1024;
    let final_bytes = if compressible && accepts_gzip(req_headers) {
        cached.gzip_if_smaller(true)
    } else {
        None
    };
    finish_bytes_response(
        method,
        status,
        content_type,
        cache_control,
        etag,
        csp,
        compressible,
        final_bytes,
        cached.raw.clone(),
    )
}

fn build_bytes_response(
    method: &Method,
    status: StatusCode,
    content_type: &str,
    cache_control: &str,
    etag: Option<&str>,
    csp: Option<&str>,
    body: Bytes,
    req_headers: &HeaderMap,
) -> Response<ApplicationBody> {
    let compressible = is_compressible_type(content_type) && body.len() >= 1024;
    let final_bytes = if compressible && accepts_gzip(req_headers) {
        compress_gzip_if_smaller(&body)
    } else {
        None
    };
    finish_bytes_response(
        method,
        status,
        content_type,
        cache_control,
        etag,
        csp,
        compressible,
        final_bytes,
        body,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "Direct HTTP response header and body assembly shared by cached and dynamic assets"
)]
fn finish_bytes_response(
    method: &Method,
    status: StatusCode,
    content_type: &str,
    cache_control: &str,
    etag: Option<&str>,
    csp: Option<&str>,
    compressible: bool,
    gzip_bytes: Option<Bytes>,
    raw_body: Bytes,
) -> Response<ApplicationBody> {
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CACHE_CONTROL, cache_control)
        .header("x-content-type-options", "nosniff");
    if compressible {
        builder = builder.header(header::VARY, "Accept-Encoding");
    }
    if let Some(etag) = etag {
        builder = builder.header(header::ETAG, etag);
    }
    if let Some(csp) = csp {
        builder = builder.header(header::CONTENT_SECURITY_POLICY, csp);
    }
    let payload = if let Some(gz) = gzip_bytes {
        builder = builder.header(header::CONTENT_ENCODING, "gzip");
        gz
    } else {
        raw_body
    };
    builder = builder.header(header::CONTENT_LENGTH, payload.len().to_string());
    let body_out = if method == Method::HEAD {
        application_body_empty()
    } else {
        application_body_bytes(payload)
    }
    ;
    builder.body(body_out).expect("valid HTTP response")
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| {
            s.split(',').any(|part| {
                let mut iter = part.trim().split(';');
                let Some(coding) = iter.next() else {
                    return false;
                };
                if !coding.trim().eq_ignore_ascii_case("gzip") {
                    return false;
                }
                !iter.any(|param| {
                    param
                        .trim()
                        .strip_prefix("q=")
                        .and_then(|q| q.parse::<f32>().ok())
                        .is_some_and(|q| q <= 0.0)
                })
            })
        })
}

fn is_compressible_type(content_type: &str) -> bool {
    content_type.starts_with("text/")
        || content_type.starts_with("application/json")
        || content_type.starts_with("application/javascript")
        || content_type.starts_with("image/svg+xml")
}

fn if_none_match_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|raw| raw.split(',').any(|item| item.trim() == etag))
}

fn empty_status(status: StatusCode) -> Response<ApplicationBody> {
    Response::builder()
        .status(status)
        .header(
            header::CONTENT_LENGTH,
            HeaderValue::from_static("0"),
        )
        .body(application_body_empty())
        .expect("empty status response")
}

fn has_asset_extension(path: &str) -> bool {
    let last = path.rsplit('/').next().unwrap_or(path);
    last.contains('.')
}

fn parse_package_asset_path(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/plugins/")?;
    if rest.starts_with('@') {
        let mut parts = rest.splitn(4, '/');
        let scope = parts.next()?;
        let name = parts.next()?;
        let seg = parts.next()?;
        let asset = parts.next()?;
        if seg == "assets" && !scope.is_empty() && !name.is_empty() {
            let pkg_len = scope.len() + 1 + name.len();
            return Some((&rest[..pkg_len], asset));
        }
        None
    } else {
        let mut parts = rest.splitn(3, '/');
        let name = parts.next()?;
        let seg = parts.next()?;
        let asset = parts.next()?;
        if seg == "assets" && !name.is_empty() {
            return Some((name, asset));
        }
        None
    }
}

fn resolve_exported_package_asset(pkg_dir: &Path, asset_rel: &str) -> Option<PathBuf> {
    if asset_rel.contains('\\') || asset_rel.contains('\0') {
        return None;
    }
    let rel_path = Path::new(asset_rel);
    if rel_path
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return None;
    }
    let pkg_json: Value = serde_json::from_slice(&std::fs::read(pkg_dir.join("package.json")).ok()?).ok()?;
    let exports = pkg_json.get("exports")?.as_object()?;
    let exact_key = format!("./assets/{asset_rel}");
    let target_rel = if let Some(exact) = exports.get(&exact_key).and_then(Value::as_str) {
        exact.trim_start_matches("./").to_owned()
    } else if let Some(pattern) = exports.get("./assets/*").and_then(Value::as_str) {
        pattern
            .trim_start_matches("./")
            .replace('*', asset_rel)
    } else {
        return None;
    };
    let candidate = pkg_dir.join(target_rel);
    candidate.is_file().then_some(candidate)
}

fn is_valid_chunk_file(file_name: &str) -> bool {
    if file_name.is_empty()
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name == "client.node.js"
        || file_name.starts_with("client.node.")
        || !file_name.ends_with(".js")
    {
        return false;
    }
    file_name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn static_media_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

pub(crate) fn asset_media_type(path: &Path) -> Option<&'static str> {
    Some(match path
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase()
        .as_str()
    {
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => return None,
    })
}

fn newline_count(value: &str) -> usize {
    value.bytes().filter(|&b| b == b'\n').count()
}

fn identity_section_map(source: &str, source_url: &str) -> Value {
    let lines = newline_count(source);
    let mut mappings = String::with_capacity(lines * 5);
    for i in 0..lines {
        if i > 0 {
            mappings.push(';');
        }
        mappings.push_str(if i == 0 { "AAAA" } else { "AACA" });
    }
    json!({
        "version": 3,
        "names": [],
        "sources": [source_url],
        "sourcesContent": [source],
        "mappings": mappings,
    })
}

fn read_authored_source_map(client_path: &Path, pkg_id: &str) -> Option<Value> {
    let mut map_os = client_path.as_os_str().to_os_string();
    map_os.push(".map");
    let raw = std::fs::read(PathBuf::from(map_os)).ok()?;
    let mut parsed: Map<String, Value> = serde_json::from_slice(&raw).ok()?;
    if parsed.get("version").and_then(Value::as_u64) != Some(3) {
        return None;
    }
    let sources = parsed.get("sources")?.as_array()?.clone();
    let source_root = parsed
        .remove("sourceRoot")
        .and_then(|v| v.as_str().map(ToOwned::to_owned))
        .unwrap_or_default();
    let base = url::Url::parse(&format!("http://dsh.invalid/plugins/{pkg_id}/client.js.map")).ok()?;
    let mut relocated = Vec::with_capacity(sources.len());
    for src in sources {
        let s = src.as_str()?;
        let sep = if !source_root.is_empty() && !source_root.ends_with('/') && !s.starts_with('/') {
            "/"
        } else {
            ""
        };
        let joined = format!("{source_root}{sep}{s}");
        let resolved = base.join(&joined).ok()?;
        if resolved.origin() == base.origin() {
            let mut out = resolved.path().to_owned();
            if let Some(q) = resolved.query() {
                out.push('?');
                out.push_str(q);
            }
            relocated.push(Value::String(out));
        } else {
            relocated.push(Value::String(resolved.to_string()));
        }
    }
    parsed.insert("sources".into(), Value::Array(relocated));
    Some(Value::Object(parsed))
}

fn build_single_source_map(
    chunk_path: &Path,
    prepared: &str,
    fallback: &str,
    file_name: &str,
) -> String {
    let section = read_authored_source_map(chunk_path, fallback)
        .unwrap_or_else(|| identity_section_map(prepared, fallback));
    json!({
        "version": 3,
        "file": file_name,
        "sections": [{ "offset": { "line": 0, "column": 0 }, "map": section }],
    })
    .to_string()
}
