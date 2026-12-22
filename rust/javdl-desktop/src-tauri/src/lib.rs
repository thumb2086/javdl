//! Tauri 後端：把 UI 的請求接到 `javdl-service`。

use std::path::PathBuf;
use std::sync::Mutex;

use javdl_config::AppConfig;
use javdl_core::identity::Site;
use javdl_hls::ResolutionPreference;
use javdl_http::{ClientOptions, HttpClient};
use javdl_service::download::DownloadRequest;
use javdl_service::jobs::{JobManager, JobSnapshot};
use tauri::{Manager, State};
use url::Url;

struct AppState {
    jobs: JobManager,
    config: Mutex<AppConfig>,
    watcher: javdl_service::watcher::Watcher,
    preview: javdl_preview::PreviewServer,
    bookmarks: javdl_service::bookmarks::Bookmarks,
    view_history: javdl_service::view_history::ViewHistory,
}

fn lock(config: &Mutex<AppConfig>) -> std::sync::MutexGuard<'_, AppConfig> {
    config
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[derive(serde::Serialize)]
struct CfOverrideView {
    host: String,
    cookie: String,
    user_agent: Option<String>,
}

#[derive(serde::Serialize)]
struct SettingsView {
    output_root: String,
    workers: usize,
    concurrent_jobs: usize,
    quality: String,
    proxy: Option<String>,
    proxy_mode: String,
    update_endpoint: Option<String>,
    speed_limit_kbps: u64,
    filename_mode: String,
    subtitle_enabled: bool,
    subtitle_languages: Vec<String>,
    subtitle_translation: String,
    subtitle_provider: String,
    subtitle_model: String,
    subtitle_target: String,
    cf_overrides: Vec<CfOverrideView>,
}

fn settings_view(config: &AppConfig) -> SettingsView {
    SettingsView {
        output_root: config.output_root.display().to_string(),
        workers: config.workers,
        concurrent_jobs: config.concurrent_jobs,
        quality: config.quality.clone(),
        proxy: config.proxy.clone(),
        proxy_mode: config.proxy_mode.clone(),
        update_endpoint: config.update_endpoint.clone(),
        speed_limit_kbps: config.speed_limit_kbps,
        filename_mode: config.filename_mode.clone(),
        subtitle_enabled: config.subtitle.enabled,
        subtitle_languages: config.subtitle.languages.clone(),
        subtitle_translation: config.subtitle.translation.clone(),
        subtitle_provider: config.subtitle.translation_provider.clone(),
        subtitle_model: config.subtitle.translation_model.clone(),
        subtitle_target: config.subtitle.translation_target.clone(),
        cf_overrides: config
            .cf_overrides
            .iter()
            .map(|(host, override_)| CfOverrideView {
                host: host.clone(),
                cookie: override_.cookie.clone(),
                user_agent: override_.user_agent.clone(),
            })
            .collect(),
    }
}

#[derive(serde::Deserialize)]
struct SettingsUpdate {
    output_root: String,
    workers: usize,
    concurrent_jobs: Option<usize>,
    quality: String,
    proxy: String,
    proxy_mode: Option<String>,
    speed_limit_kbps: u64,
    filename_mode: Option<String>,
    subtitle_enabled: Option<bool>,
    subtitle_languages: Option<Vec<String>>,
    subtitle_translation: Option<String>,
    subtitle_provider: Option<String>,
    subtitle_model: Option<String>,
    subtitle_target: Option<String>,
}

#[tauri::command]
fn save_settings(
    state: State<'_, AppState>,
    settings: SettingsUpdate,
) -> Result<SettingsView, String> {
    let mut config = lock(&state.config);
    if !settings.output_root.trim().is_empty() {
        config.output_root = PathBuf::from(settings.output_root.trim());
    }
    config.workers = settings.workers;
    if let Some(concurrent_jobs) = settings.concurrent_jobs {
        config.concurrent_jobs = concurrent_jobs;
    }
    config.quality = settings.quality;
    config.speed_limit_kbps = settings.speed_limit_kbps;
    let proxy = settings.proxy.trim();
    config.proxy = if proxy.is_empty() {
        None
    } else {
        Some(proxy.to_owned())
    };
    if let Some(mode) = settings.proxy_mode {
        config.proxy_mode = mode;
    }
    if let Some(mode) = settings.filename_mode {
        config.filename_mode = mode;
    }
    if let Some(enabled) = settings.subtitle_enabled {
        config.subtitle.enabled = enabled;
    }
    if let Some(languages) = settings.subtitle_languages {
        config.subtitle.languages = languages;
    }
    if let Some(translation) = settings.subtitle_translation {
        config.subtitle.translation = translation;
    }
    if let Some(provider) = settings.subtitle_provider {
        config.subtitle.translation_provider = provider;
    }
    if let Some(model) = settings.subtitle_model {
        config.subtitle.translation_model = model;
    }
    if let Some(target) = settings.subtitle_target {
        config.subtitle.translation_target = target;
    }
    *config = config.clone().normalized();
    config
        .save(&javdl_config::config_path())
        .map_err(|error| error.to_string())?;
    // 同時下載數立即套用到之後開始的工作。
    state.jobs.set_concurrent_jobs(config.concurrent_jobs);
    Ok(settings_view(&config))
}

#[tauri::command]
fn set_cf_override(
    state: State<'_, AppState>,
    host: String,
    cookie: String,
    user_agent: Option<String>,
) -> Result<SettingsView, String> {
    let host = host.trim().to_lowercase();
    if host.is_empty() {
        return Err("host 不可為空".to_owned());
    }
    let mut config = lock(&state.config);
    config.cf_overrides.insert(
        host,
        javdl_config::CfOverride {
            cookie,
            user_agent: user_agent.filter(|value| !value.trim().is_empty()),
        },
    );
    config
        .save(&javdl_config::config_path())
        .map_err(|error| error.to_string())?;
    Ok(settings_view(&config))
}

#[tauri::command]
fn remove_cf_override(state: State<'_, AppState>, host: String) -> Result<SettingsView, String> {
    let mut config = lock(&state.config);
    config.cf_overrides.remove(&host.to_lowercase());
    config
        .save(&javdl_config::config_path())
        .map_err(|error| error.to_string())?;
    Ok(settings_view(&config))
}

#[tauri::command]
async fn enqueue_download(
    state: State<'_, AppState>,
    url: String,
    quality: Option<String>,
    workers: Option<usize>,
    name: Option<String>,
) -> Result<String, String> {
    let url = Url::parse(&url).map_err(|error| format!("網址無效: {error}"))?;
    let (default_workers, default_quality) = {
        let config = lock(&state.config);
        (config.workers, config.quality.clone())
    };
    let request = DownloadRequest {
        url,
        output: PathBuf::new(),
        name,
        workers: workers.unwrap_or(default_workers).clamp(1, 16),
        quality: ResolutionPreference::parse(&quality.unwrap_or(default_quality)),
    };
    Ok(state.jobs.enqueue(request))
}

#[tauri::command]
fn list_jobs(state: State<'_, AppState>) -> Vec<JobSnapshot> {
    state.jobs.list()
}

#[tauri::command]
fn cancel_job(state: State<'_, AppState>, job_id: String) -> bool {
    state.jobs.cancel(&job_id)
}

#[tauri::command]
fn cancel_all_jobs(state: State<'_, AppState>) -> usize {
    state.jobs.cancel_all()
}

#[tauri::command]
fn retry_job(state: State<'_, AppState>, job_id: String) -> Option<String> {
    state.jobs.retry(&job_id)
}

#[tauri::command]
fn remove_job(state: State<'_, AppState>, job_id: String) -> bool {
    state.jobs.remove(&job_id)
}

#[tauri::command]
fn clear_finished_jobs(state: State<'_, AppState>) -> usize {
    state.jobs.clear_finished()
}

#[tauri::command]
fn get_settings(state: State<'_, AppState>) -> SettingsView {
    settings_view(&lock(&state.config))
}

#[derive(serde::Serialize)]
struct SubtitleOutcomeView {
    path: String,
    provider: String,
    language: String,
    cue_count: usize,
}

#[tauri::command]
async fn fetch_subtitle(
    state: State<'_, AppState>,
    query: String,
    language: Option<String>,
    base_name: Option<String>,
) -> Result<SubtitleOutcomeView, String> {
    use javdl_subtitle::engine::{OnlineRequest, fetch_online};

    let sanitized = javdl_core::filename::sanitize_filename(&query);
    let base_name = base_name.unwrap_or_else(|| {
        if sanitized.is_empty() {
            "subtitle".to_owned()
        } else {
            sanitized
        }
    });
    let request = OnlineRequest {
        query,
        language,
        output_dir: state.jobs.output_root().to_path_buf(),
        base_name,
    };
    let outcome = fetch_online(state.jobs.client(), &request)
        .await
        .map_err(|error| error.to_string())?;
    Ok(SubtitleOutcomeView {
        path: outcome.path.to_string_lossy().into_owned(),
        provider: outcome.provider,
        language: outcome.language,
        cue_count: outcome.cue_count,
    })
}

#[tauri::command]
fn read_subtitle_file(path: String) -> Result<String, String> {
    let track = javdl_subtitle::domain::load_subtitle_file(std::path::Path::new(&path))
        .map_err(|error| error.to_string())?;
    Ok(track.to_srt())
}

#[tauri::command]
fn clear_history(state: State<'_, AppState>) -> Result<(), String> {
    state
        .jobs
        .clear_history()
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn list_history(state: State<'_, AppState>) -> Vec<javdl_service::history::HistoryEntry> {
    let mut entries = state.jobs.history();
    entries.reverse();
    entries
}

#[tauri::command]
fn list_view_history(state: State<'_, AppState>) -> Vec<javdl_service::view_history::ViewEntry> {
    state.view_history.list(100)
}

#[tauri::command]
fn clear_view_history(state: State<'_, AppState>) -> Result<(), String> {
    state
        .view_history
        .clear()
        .map_err(|error| error.to_string())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn translate_subtitle(
    state: State<'_, AppState>,
    path: String,
    provider: String,
    model: Option<String>,
    api_key: Option<String>,
    target: String,
    source: Option<String>,
    endpoint: Option<String>,
) -> Result<String, String> {
    use javdl_subtitle::llm::{LlmProvider, LlmSettings};

    let provider = LlmProvider::from_id(&provider).map_err(|error| error.to_string())?;
    let model = match model.or_else(|| provider.default_model().map(str::to_owned)) {
        Some(model) => model,
        None => return Err("openai-compatible 需要模型名稱".to_owned()),
    };
    let mut settings = LlmSettings::active(provider, model);
    if let Some(endpoint) = endpoint.filter(|value| !value.trim().is_empty()) {
        settings.base_url = endpoint;
    }
    let source = source.unwrap_or_else(|| "ja".to_owned());
    let written = javdl_subtitle::engine::translate_file(
        state.jobs.client(),
        std::path::Path::new(&path),
        None,
        &settings,
        &api_key.unwrap_or_default(),
        javdl_subtitle::engine::FileTranslateOptions {
            source: &source,
            target: &target,
            memory: Some(
                &javdl_subtitle::translation_memory::TranslationMemory::open(
                    javdl_config::config_path().with_file_name("translation-memory.json"),
                ),
            ),
        },
    )
    .await
    .map_err(|error| error.to_string())?;
    Ok(written.to_string_lossy().into_owned())
}

#[tauri::command]
async fn browse_page(
    state: State<'_, AppState>,
    url: String,
    page: Option<u32>,
) -> Result<Vec<ListingView>, String> {
    let parsed = Url::parse(&url).map_err(|error| format!("網址無效: {error}"))?;
    let result = javdl_service::browse::browse_at(state.jobs.client(), &parsed, page.unwrap_or(1))
        .await
        .map_err(|error| format!("{error:#}"))?;
    // 封面圖常被 hotlink 保護：改走本機代理，並帶上列表頁的 Referer。
    let token = state
        .preview
        .register(result.headers.clone())
        .map_err(str::to_owned)?;
    Ok(result
        .items
        .into_iter()
        .map(|item| ListingView {
            url: item.url.to_string(),
            title: item.title,
            cover: item
                .cover
                .map(|cover| state.preview.proxy_url(&token, &cover)),
            duration: item.duration,
            date: item.date,
        })
        .collect())
}

#[tauri::command]
async fn browse_search_all(
    state: State<'_, AppState>,
    query: String,
) -> Result<Vec<SearchAllView>, String> {
    let results = javdl_service::browse::search_all(state.jobs.client(), &query).await;
    let mut views = Vec::new();
    for (site, result) in results {
        match result {
            Ok(result) => {
                let token = match state.preview.register(result.headers.clone()) {
                    Ok(token) => token,
                    Err(error) => return Err(error.to_owned()),
                };
                views.push(SearchAllView {
                    site: site.as_str().to_owned(),
                    items: result
                        .items
                        .into_iter()
                        .map(|item| ListingView {
                            url: item.url.to_string(),
                            title: item.title,
                            cover: item
                                .cover
                                .map(|cover| state.preview.proxy_url(&token, &cover)),
                            duration: item.duration,
                            date: item.date,
                        })
                        .collect(),
                    error: None,
                });
            }
            Err(error) => views.push(SearchAllView {
                site: site.as_str().to_owned(),
                items: Vec::new(),
                error: Some(format!("{error:#}")),
            }),
        }
    }
    Ok(views)
}

#[derive(serde::Serialize)]
struct SearchAllView {
    site: String,
    items: Vec<ListingView>,
    error: Option<String>,
}

#[derive(serde::Serialize)]
struct CatalogSectionView {
    label: String,
    url: String,
}

#[derive(serde::Serialize)]
struct CatalogView {
    sections: Vec<CatalogSectionView>,
    search_template: Option<String>,
}

fn site_from_name(name: &str) -> Option<Site> {
    Some(match name {
        "JableTV" => Site::JableTv,
        "MissAV" => Site::MissAv,
        "Hanime1" => Site::Hanime1,
        "Huangguo" => Site::Huangguo,
        "HanimeTV" => Site::HanimeTv,
        "TnaFlix" => Site::TnaFlix,
        "91Porn" => Site::Porn91,
        "JavDB" => Site::JavDb,
        _ => return None,
    })
}

#[tauri::command]
fn site_catalog(site: String) -> CatalogView {
    let Some(site) = site_from_name(&site) else {
        return CatalogView {
            sections: Vec::new(),
            search_template: None,
        };
    };
    CatalogView {
        sections: javdl_sites::catalog::sections(site)
            .into_iter()
            .map(|entry| CatalogSectionView {
                label: entry.label,
                url: entry.url,
            })
            .collect(),
        search_template: javdl_sites::catalog::search_template(site).map(str::to_owned),
    }
}

#[derive(serde::Serialize)]
struct SidebarTagView {
    label: String,
    url: String,
}

#[derive(serde::Serialize)]
struct SidebarGroupView {
    title: String,
    tags: Vec<SidebarTagView>,
}

#[tauri::command]
fn site_tags(site: String) -> Vec<SidebarGroupView> {
    let Some(site) = site_from_name(&site) else {
        return Vec::new();
    };
    javdl_sites::catalog::sidebar(site)
        .into_iter()
        .map(|group| SidebarGroupView {
            title: group.title,
            tags: group
                .tags
                .into_iter()
                .map(|tag| SidebarTagView {
                    label: tag.label,
                    url: tag.url,
                })
                .collect(),
        })
        .collect()
}

#[derive(serde::Serialize)]
struct ListingView {
    url: String,
    title: String,
    cover: Option<String>,
    duration: Option<String>,
    date: Option<String>,
}

#[tauri::command]
fn list_watch_targets(state: State<'_, AppState>) -> Vec<javdl_service::watcher::WatchTarget> {
    state.watcher.targets()
}

#[tauri::command]
fn add_watch_target(
    state: State<'_, AppState>,
    url: String,
    interval_minutes: u64,
    quality: Option<String>,
) -> Result<javdl_service::watcher::WatchTarget, String> {
    let url = Url::parse(&url).map_err(|error| format!("網址無效: {error}"))?;
    state
        .watcher
        .add_target(
            &url,
            interval_minutes,
            quality.as_deref().unwrap_or("highest"),
        )
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn remove_watch_target(state: State<'_, AppState>, id: String) -> Result<bool, String> {
    state
        .watcher
        .remove_target(&id)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn set_watch_enabled(
    state: State<'_, AppState>,
    id: String,
    enabled: bool,
) -> Result<bool, String> {
    state
        .watcher
        .set_enabled(&id, enabled)
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn check_watch_now(
    state: State<'_, AppState>,
) -> Result<Option<javdl_service::watcher::WatchReport>, String> {
    Ok(state.watcher.check_once(true).await)
}

#[derive(serde::Serialize)]
struct PreviewView {
    url: String,
    kind: String,
}

#[tauri::command]
async fn preview_url(state: State<'_, AppState>, url: String) -> Result<PreviewView, String> {
    let parsed = Url::parse(&url).map_err(|error| format!("網址無效: {error}"))?;
    let resolver = state.jobs.embed_resolver();
    let resolved = javdl_service::download::resolve_source_with(
        state.jobs.client(),
        &parsed,
        resolver.as_ref(),
    )
    .await
    .map_err(|error| error.to_string())?;
    let (target, headers, kind) = match resolved.source {
        javdl_sites::PlaybackSource::Hls { url, headers } => (url, headers, "hls"),
        javdl_sites::PlaybackSource::DirectMp4 { url, headers } => (url, headers, "mp4"),
        javdl_sites::PlaybackSource::Embed { server, .. } => {
            return Err(format!("播放器入口尚未解析: {server}"));
        }
    };
    let token = state
        .preview
        .register(headers)
        .map_err(|error| error.to_string())?;
    // 記錄觀看歷史（失敗不影響預覽）。
    let _ = state
        .view_history
        .record(parsed.as_str(), Some(&resolved.title));
    Ok(PreviewView {
        url: state.preview.proxy_url(&token, &target),
        kind: kind.to_owned(),
    })
}

#[derive(serde::Serialize)]
struct MetadataView {
    code: Option<String>,
    title: Option<String>,
    cover: Option<String>,
    actresses: Vec<String>,
    actress_urls: Vec<String>,
    studio: Option<String>,
    director: Option<String>,
    release_date: Option<String>,
    series: Option<String>,
    tags: Vec<String>,
    duration: Option<String>,
}

#[tauri::command]
async fn video_metadata(state: State<'_, AppState>, url: String) -> Result<MetadataView, String> {
    let parsed = Url::parse(&url).map_err(|error| format!("網址無效: {error}"))?;
    let page = state
        .jobs
        .client()
        .get_bytes(&parsed, None)
        .await
        .map_err(|error| error.to_string())?;
    let html = String::from_utf8_lossy(&page.bytes);
    let metadata = javdl_metadata::fetcher::parse_detail(page.final_url.as_str(), &html)
        .map_err(|error| error.to_string())?;
    Ok(MetadataView {
        code: metadata.code,
        title: metadata.title,
        cover: metadata.cover,
        actresses: metadata.actresses,
        actress_urls: metadata.actress_urls,
        studio: metadata.studio,
        director: metadata.director,
        release_date: metadata.release_date,
        series: metadata.series,
        tags: metadata.tags,
        duration: metadata.duration,
    })
}

#[tauri::command]
fn open_login_window(app: tauri::AppHandle, url: String) -> Result<(), String> {
    let parsed = Url::parse(&url).map_err(|error| format!("網址無效: {error}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "網址沒有主機".to_owned())?
        .to_owned();
    let label = login_label(&host);
    if let Some(existing) = app.get_webview_window(&label) {
        existing.set_focus().map_err(|error| error.to_string())?;
        return Ok(());
    }
    tauri::WebviewWindowBuilder::new(&app, &label, tauri::WebviewUrl::External(parsed))
        .title(format!("登入 {host}"))
        .inner_size(1100.0, 800.0)
        // 與 HTTP client 用同一個 UA，cf_clearance 才會配對成功。
        .user_agent(javdl_http::CHROME_UA)
        .build()
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn login_label(host: &str) -> String {
    format!("login-{}", host.replace('.', "-"))
}

// ── 播放器入口解析（隱藏 WebView） ───────────────────────────

/// 注入頁面的腳本：找出播放器載入的 m3u8，導到哨兵網址交回 Rust。
const HARVEST_JS: &str = r#"
(() => {
  const seen = new Set();
  const report = (url) => {
    if (seen.has(url)) return;
    seen.add(url);
    location.href = "https://javdl.invalid/harvest?stream=" + encodeURIComponent(url);
  };
  const scan = () => {
    try {
      for (const entry of performance.getEntriesByType("resource")) {
        if (/\.m3u8(\?|$)/i.test(entry.name)) { report(entry.name); return; }
      }
      const video = document.querySelector("video");
      if (video && video.src && /\.m3u8/i.test(video.src)) report(video.src);
    } catch (error) {}
  };
  setInterval(scan, 500);
})();
"#;

/// 哨兵主機：頁面用導覽把結果交回 Rust（不需要啟用遠端 IPC）。
const HARVEST_SENTINEL: &str = "javdl.invalid";

/// 在隱藏 WebView 開啟頁面，等播放器自己算出簽章並載入 m3u8，回傳串流網址。
///
/// 這是 HanimeTV 這類「播放需要執行站方程式」的站點的通用解法：
/// 讓真實的頁面在 WebView 裡跑，只收回它最後載入的串流網址。
async fn harvest_stream(app: tauri::AppHandle, page: Url) -> Option<Url> {
    let label = format!(
        "harvest-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0)
    );
    let (tx, rx) = tokio::sync::oneshot::channel::<String>();
    let tx = std::sync::Arc::new(std::sync::Mutex::new(Some(tx)));
    let nav_tx = std::sync::Arc::clone(&tx);
    let build_app = app.clone();
    let build_label = label.clone();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
    app.run_on_main_thread(move || {
        let result = tauri::WebviewWindowBuilder::new(
            &build_app,
            &build_label,
            tauri::WebviewUrl::External(page),
        )
        .title("解析播放器")
        .visible(false)
        .user_agent(javdl_http::CHROME_UA)
        .initialization_script(HARVEST_JS)
        .on_navigation(move |url| {
            if url.host_str() != Some(HARVEST_SENTINEL) {
                return true;
            }
            let stream = url
                .query_pairs()
                .find(|(key, _)| key == "stream")
                .map(|(_, value)| value.into_owned());
            if let Some(stream) = stream
                && let Some(tx) = nav_tx
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take()
            {
                let _ = tx.send(stream);
            }
            // 取消導覽：哨兵網址只是資料通道。
            false
        })
        .build()
        .map(|_| ())
        .map_err(|error| error.to_string());
        let _ = ready_tx.send(result);
    })
    .ok()?;
    ready_rx.await.ok()?.ok()?;
    let stream = tokio::time::timeout(std::time::Duration::from_secs(45), rx)
        .await
        .ok()
        .and_then(Result::ok);
    if let Some(window) = app.get_webview_window(&label) {
        let _ = window.close();
    }
    stream.and_then(|stream| Url::parse(&stream).ok())
}

/// 手動解析播放器入口（前端測試與「在瀏覽器解析」按鈕用）。
#[tauri::command]
async fn harvest_stream_command(app: tauri::AppHandle, page: String) -> Result<String, String> {
    let url = Url::parse(&page).map_err(|error| format!("網址無效: {error}"))?;
    harvest_stream(app, url)
        .await
        .map(|url| url.to_string())
        .ok_or_else(|| "45 秒內找不到串流網址".to_owned())
}

#[tauri::command]
fn capture_login_cookies(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    host: String,
) -> Result<SettingsView, String> {
    let host = host.trim().to_lowercase();
    if host.is_empty() {
        return Err("host 不可為空".to_owned());
    }
    let window = app
        .get_webview_window(&login_label(&host))
        .ok_or_else(|| format!("找不到 {host} 的登入視窗，請先開啟"))?;
    let cookies = window.cookies().map_err(|error| error.to_string())?;
    let matching: Vec<String> = cookies
        .iter()
        .filter(|cookie| {
            let domain = cookie.domain().unwrap_or("").trim_start_matches('.');
            domain.is_empty() || domain == host || host.ends_with(domain) || domain.ends_with(&host)
        })
        .map(|cookie| format!("{}={}", cookie.name(), cookie.value()))
        .collect();
    if matching.is_empty() {
        return Err(format!("{host} 沒有任何 cookie；請確認已通過驗證"));
    }
    let header = matching.join("; ");

    let mut config = lock(&state.config);
    config.cf_overrides.insert(
        host.clone(),
        javdl_config::CfOverride {
            cookie: header.clone(),
            user_agent: Some(javdl_http::CHROME_UA.to_owned()),
        },
    );
    config
        .save(&javdl_config::config_path())
        .map_err(|error| error.to_string())?;
    // 立即套用到執行中的 client。
    state.jobs.client().set_override(
        &host,
        Some(javdl_http::CookieOverride {
            cookie: header,
            user_agent: Some(javdl_http::CHROME_UA.to_owned()),
        }),
    );
    let view = settings_view(&config);
    let _ = window.close();
    Ok(view)
}

#[tauri::command]
fn list_bookmarks(
    state: State<'_, AppState>,
) -> Result<Vec<javdl_service::bookmarks::Bookmark>, String> {
    let mut items = state.bookmarks.list().map_err(|error| error.to_string())?;
    items.reverse();
    Ok(items)
}

#[tauri::command]
fn add_bookmark(
    state: State<'_, AppState>,
    url: String,
    title: String,
    cover: Option<String>,
) -> Result<bool, String> {
    state
        .bookmarks
        .add(javdl_service::bookmarks::Bookmark::new(url, title, cover))
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn remove_bookmark(state: State<'_, AppState>, url: String) -> Result<bool, String> {
    state
        .bookmarks
        .remove(&url)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn set_update_endpoint(
    state: State<'_, AppState>,
    endpoint: String,
) -> Result<SettingsView, String> {
    let mut config = lock(&state.config);
    let trimmed = endpoint.trim();
    config.update_endpoint = if trimmed.is_empty() {
        None
    } else {
        Url::parse(trimmed).map_err(|error| format!("更新網址無效: {error}"))?;
        Some(trimmed.to_owned())
    };
    config
        .save(&javdl_config::config_path())
        .map_err(|error| error.to_string())?;
    Ok(settings_view(&config))
}

// ── 自動更新 ──────────────────────────────────────────────────

fn build_updater(
    app: &tauri::AppHandle,
    state: &AppState,
) -> Result<tauri_plugin_updater::Updater, String> {
    use tauri_plugin_updater::UpdaterExt;

    let endpoint = lock(&state.config).update_endpoint.clone();
    let builder = app.updater_builder();
    match endpoint {
        Some(endpoint) => {
            let url = Url::parse(&endpoint).map_err(|error| format!("更新網址無效: {error}"))?;
            builder
                .endpoints(vec![url])
                .map_err(|error| error.to_string())?
                .build()
                .map_err(|error| error.to_string())
        }
        None => builder.build().map_err(|error| error.to_string()),
    }
}

#[derive(serde::Serialize)]
struct UpdateInfoView {
    version: String,
    current_version: String,
    notes: Option<String>,
}

#[tauri::command]
async fn check_update(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<UpdateInfoView>, String> {
    let updater = build_updater(&app, &state)?;
    let update = updater.check().await.map_err(|error| error.to_string())?;
    Ok(update.map(|update| UpdateInfoView {
        version: update.version.clone(),
        current_version: update.current_version.clone(),
        notes: update.body.clone(),
    }))
}

#[tauri::command]
async fn install_update(app: tauri::AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let updater = build_updater(&app, &state)?;
    let Some(update) = updater.check().await.map_err(|error| error.to_string())? else {
        return Err("已是最新版本".to_owned());
    };
    update
        .download_and_install(|_chunk, _total| {}, || {})
        .await
        .map_err(|error| error.to_string())?;
    app.restart()
}

#[tauri::command]
async fn open_preview_external(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    url: String,
) -> Result<String, String> {
    use tauri_plugin_opener::OpenerExt;

    let parsed = Url::parse(&url).map_err(|error| format!("網址無效: {error}"))?;
    let resolved = javdl_service::download::resolve_source(state.jobs.client(), &parsed)
        .await
        .map_err(|error| format!("{error:#}"))?;
    let (target, headers) = match resolved.source {
        javdl_sites::PlaybackSource::Hls { url, headers }
        | javdl_sites::PlaybackSource::DirectMp4 { url, headers } => (url, headers),
        javdl_sites::PlaybackSource::Embed { server, .. } => {
            return Err(format!("播放器入口尚未解析: {server}"));
        }
    };
    let token = state.preview.register(headers).map_err(str::to_owned)?;
    let proxy = state.preview.proxy_url(&token, &target);
    let player = locate_player();
    let opened = match &player {
        Some(player) => app.opener().open_url(proxy.clone(), Some(player.clone())),
        None => app.opener().open_url(proxy.clone(), None::<&str>),
    };
    opened.map_err(|error| error.to_string())?;
    Ok(proxy)
}

/// 找 VLC 或 mpv；找不到就回 `None`（交給系統預設程式）。
fn locate_player() -> Option<String> {
    let candidates = [
        r"C:\Program Files\VideoLAN\VLC\vlc.exe",
        r"C:\Program Files (x86)\VideoLAN\VLC\vlc.exe",
        r"C:\Program Files\mpv\mpv.exe",
    ];
    candidates
        .into_iter()
        .find(|path| std::path::Path::new(path).is_file())
        .map(str::to_owned)
}

/// 顯示並聚焦主視窗（系統匣選單與圖示點擊共用）。
fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    javdl_core::crashlog::install();
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let mut config = AppConfig::load(&javdl_config::config_path())
                .unwrap_or_else(|error| {
                    eprintln!("讀取設定失敗，使用預設值: {error}");
                    AppConfig::default()
                })
                .normalized();
            let proxy = match config.proxy_mode.as_str() {
                "system" => javdl_http::system_proxy(),
                "direct" => None,
                _ => config.proxy.clone(),
            };
            let client = HttpClient::new(ClientOptions {
                proxy,
                ..ClientOptions::default()
            })
            .map_err(|error| format!("建立 HTTP client 失敗: {error}"))?;
            for (host, override_) in &config.cf_overrides {
                if !override_.cookie.is_empty() {
                    client.set_override(
                        host,
                        Some(javdl_http::CookieOverride {
                            cookie: override_.cookie.clone(),
                            user_agent: override_.user_agent.clone(),
                        }),
                    );
                }
            }
            let jobs = JobManager::with_limits(
                client,
                config.output_root.clone(),
                Some(javdl_service::history::History::new(
                    javdl_config::config_path().with_file_name("history.jsonl"),
                )),
                javdl_service::jobs::JobLimits {
                    concurrent_jobs: config.concurrent_jobs,
                    speed_limit_bps: config.speed_limit_kbps.saturating_mul(1024),
                    filename_mode: config.filename_mode.clone(),
                    ..Default::default()
                },
            );
            // 重啟後接續未完成的下載（對照原版 download_queue.csv）。
            jobs.attach_queue(javdl_config::queue_path());
            let resume_jobs = jobs.clone();
            tauri::async_runtime::spawn(async move { resume_jobs.resume_queue() });
            let watcher = javdl_service::watcher::Watcher::load(
                javdl_config::config_path().with_file_name("watch.json"),
                jobs.clone(),
            )
            .map_err(|error| format!("載入監控設定失敗: {error}"))?;
            let watcher_loop = watcher.clone();
            tauri::async_runtime::spawn(async move { watcher_loop.run().await });
            // 本機服務 API：讓 CLI／MCP 與 GUI 共用同一份下載狀態。
            let service_token = match config.service_token.clone() {
                Some(token) if !token.trim().is_empty() => token,
                _ => {
                    let token = javdl_service::api::random_token()
                        .map_err(|error| error.to_string())?
                        .to_string();
                    config.service_token = Some(token.clone());
                    let _ = config.save(&javdl_config::config_path());
                    token
                }
            };
            let api_jobs = jobs.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(error) = javdl_service::api::serve(api_jobs, service_token, 8766).await {
                    eprintln!("本機服務 API 無法啟動（可能已有其他實例）: {error}");
                }
            });
            let preview = tauri::async_runtime::block_on(javdl_preview::PreviewServer::start(
                jobs.client().clone(),
            ))
            .map_err(|error| format!("啟動預覽伺服器失敗: {error}"))?;
            // 播放器入口解析器：在隱藏 WebView 執行站方程式（HanimeTV 簽章等）。
            let resolver_app = app.handle().clone();
            let resolver: javdl_service::download::EmbedResolver =
                std::sync::Arc::new(move |page: Url| {
                    let app = resolver_app.clone();
                    Box::pin(async move {
                        let stream = harvest_stream(app, page).await?;
                        Some(javdl_sites::PlaybackSource::Hls {
                            url: stream,
                            headers: vec![("Referer".to_owned(), "https://hanime.tv/".to_owned())],
                        })
                    })
                });
            jobs.set_embed_resolver(Some(resolver));
            app.manage(AppState {
                jobs,
                config: Mutex::new(config),
                watcher,
                preview,
                bookmarks: javdl_service::bookmarks::Bookmarks::new(
                    javdl_config::config_path().with_file_name("bookmarks.json"),
                ),
                view_history: javdl_service::view_history::ViewHistory::new(
                    javdl_config::config_path().with_file_name("view-history.jsonl"),
                ),
            });

            // 系統匣：關閉視窗後仍可在背景下載，從匣圖示重新開啟或結束。
            {
                use tauri::menu::{Menu, MenuItem};
                use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

                let show_item = MenuItem::with_id(app, "show", "顯示視窗", true, None::<&str>)?;
                let quit_item = MenuItem::with_id(app, "quit", "結束", true, None::<&str>)?;
                let menu = Menu::with_items(app, &[&show_item, &quit_item])?;
                let mut tray = TrayIconBuilder::new()
                    .tooltip("JAV Downloader")
                    .menu(&menu)
                    .show_menu_on_left_click(false)
                    .on_menu_event(|app, event| match event.id.as_ref() {
                        "show" => show_main_window(app),
                        "quit" => app.exit(0),
                        _ => {}
                    })
                    .on_tray_icon_event(|tray, event| {
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = event
                        {
                            show_main_window(tray.app_handle());
                        }
                    });
                if let Some(icon) = app.default_window_icon() {
                    tray = tray.icon(icon.clone());
                }
                tray.build(app)?;
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // 關閉視窗時若還有下載，縮到系統匣繼續跑（對照原版的關閉保護）。
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let state = window.app_handle().state::<AppState>();
                let active = state.jobs.list().iter().any(|job| {
                    matches!(
                        job.state,
                        javdl_service::jobs::JobState::Queued
                            | javdl_service::jobs::JobState::Running
                    )
                });
                if active {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            enqueue_download,
            list_jobs,
            cancel_job,
            cancel_all_jobs,
            retry_job,
            remove_job,
            clear_finished_jobs,
            get_settings,
            fetch_subtitle,
            translate_subtitle,
            read_subtitle_file,
            list_history,
            clear_history,
            list_view_history,
            clear_view_history,
            browse_page,
            browse_search_all,
            list_watch_targets,
            add_watch_target,
            remove_watch_target,
            set_watch_enabled,
            check_watch_now,
            save_settings,
            set_cf_override,
            remove_cf_override,
            preview_url,
            open_preview_external,
            video_metadata,
            site_catalog,
            site_tags,
            open_login_window,
            capture_login_cookies,
            harvest_stream_command,
            list_bookmarks,
            add_bookmark,
            remove_bookmark,
            check_update,
            install_update,
            set_update_endpoint
        ])
        .run(tauri::generate_context!())
        .expect("Tauri 應用程式啟動失敗");
}
