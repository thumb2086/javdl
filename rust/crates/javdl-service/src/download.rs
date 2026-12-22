//! 單一影片的下載流程：影片頁 → 播放來源 → HLS 或直接 MP4。

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result, anyhow};
use javdl_download::engine::{
    DownloadOptions, FetchFailure, Progress, SegmentDownloader, SegmentTransport,
};
use javdl_download::media::{locate_ffmpeg, remux_to_mp4_cancellable};
use javdl_download::store::SegmentStore;
use javdl_hls::{Playlist, ResolutionPreference, parse, plan_segments, select_variant};
use javdl_http::HttpClient;
use javdl_sites::{PlaybackSource, adapter_for};
use url::Url;

#[derive(Debug, Clone)]
pub struct DownloadRequest {
    /// 影片頁或 m3u8 網址。
    pub url: Url,
    pub output: PathBuf,
    /// 輸出檔名（不含副檔名）；`None` 表示用番號或網址。
    pub name: Option<String>,
    pub workers: usize,
    pub quality: ResolutionPreference,
}

/// 下載時共用的資源限制（由呼叫端注入）。
#[derive(Clone, Default)]
pub struct DownloadContext {
    /// 跨工作共用的分段並發上限。
    pub global_segments: Option<std::sync::Arc<tokio::sync::Semaphore>>,
    /// 速度上限（bytes/秒）；0 表示不限。
    pub speed_limit_bps: u64,
    /// 跨工作共用的速率限制（有值時以它為準，所有工作共用同一個上限）。
    pub rate_limiter: Option<std::sync::Arc<javdl_download::engine::RateLimiter>>,
    /// 播放器入口需要執行站方程式的解析器（桌面 App 用隱藏 WebView）。
    pub embed_resolver: Option<EmbedResolver>,
    /// 檔名模式：`full` 或 `code-only`（空字串視為 `full`）。
    pub filename_mode: String,
}

/// 把站點播放器入口（Embed）解析成真正的播放來源。
///
/// 輸入是影片頁網址；無法解析時回 `None`。
pub type EmbedResolver = std::sync::Arc<
    dyn Fn(Url) -> futures::future::BoxFuture<'static, Option<PlaybackSource>> + Send + Sync,
>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadOutcome {
    pub path: PathBuf,
    pub segments: usize,
    pub bytes: u64,
}

// ── HLS ────────────────────────────────────────────────────────

struct LoadedPlaylist {
    playlist: Playlist,
    final_url: Url,
}

async fn load_playlist(
    client: &HttpClient,
    url: &Url,
    headers: &[(String, String)],
) -> Result<LoadedPlaylist> {
    let downloaded = client
        .get_bytes_with_headers(url, None, headers)
        .await
        .with_context(|| format!("取得播放清單失敗: {url}"))?;
    let text = String::from_utf8_lossy(&downloaded.bytes);
    let playlist = parse(&text).with_context(|| format!("解析播放清單失敗: {url}"))?;
    Ok(LoadedPlaylist {
        playlist,
        final_url: downloaded.final_url,
    })
}

/// 把站點 headers 帶進每個分段請求。
struct HeaderedTransport<'a> {
    client: &'a HttpClient,
    headers: &'a [(String, String)],
}

impl SegmentTransport for HeaderedTransport<'_> {
    async fn fetch(&self, url: &Url, range: Option<(u64, u64)>) -> Result<Vec<u8>, FetchFailure> {
        match self
            .client
            .get_bytes_with_headers(url, range, self.headers)
            .await
        {
            Ok(downloaded) => Ok(downloaded.bytes),
            Err(javdl_http::HttpError::Status(status)) => Err(FetchFailure::Http(status)),
            Err(_) => Err(FetchFailure::Transport),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_hls<F>(
    client: &HttpClient,
    media_url: Url,
    media_headers: Vec<(String, String)>,
    output: &Path,
    name: &str,
    workers: usize,
    quality: ResolutionPreference,
    context: &DownloadContext,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<DownloadOutcome>
where
    F: Fn(Progress),
{
    let mut loaded = load_playlist(client, &media_url, &media_headers).await?;
    if !loaded.playlist.variants.is_empty() {
        let variant = select_variant(&loaded.playlist.variants, quality)
            .ok_or_else(|| anyhow!("沒有可用的畫質"))?;
        let variant_url = loaded.final_url.join(&variant.uri)?;
        loaded = load_playlist(client, &variant_url, &media_headers).await?;
    }

    let plan = plan_segments(&loaded.playlist, &loaded.final_url)?;
    let total = plan.segments.len();

    let destination = output.join(format!("{name}.ts"));
    let mp4_destination = output.join(format!("{name}.mp4"));
    if destination.exists() || mp4_destination.exists() {
        let existing = if mp4_destination.exists() {
            mp4_destination
        } else {
            destination
        };
        return Ok(DownloadOutcome {
            path: existing,
            segments: total,
            bytes: 0,
        });
    }

    let store = SegmentStore::new(output.join(format!("{name}.parts")));
    let transport = HeaderedTransport {
        client,
        headers: &media_headers,
    };
    let downloader = SegmentDownloader::new(
        store.clone(),
        DownloadOptions {
            workers,
            speed_limit_bps: context.speed_limit_bps,
            ..DownloadOptions::default()
        },
    );
    let downloader = match &context.global_segments {
        Some(semaphore) => downloader.with_global_limit(semaphore.clone()),
        None => downloader,
    };
    let downloader = match &context.rate_limiter {
        Some(limiter) => downloader.with_global_limiter(limiter.clone()),
        None => downloader,
    };
    let report = downloader
        .run(&transport, &plan, cancel, on_progress)
        .await?;

    if !report.failures.is_empty() {
        let reasons = report
            .failures
            .iter()
            .map(|failure| format!("分段 {} 失敗: {}", failure.index, failure.reason))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(anyhow!(
            "下載未完成：{}／{} 個分段失敗（已保留快取，可續傳）; {reasons}",
            report.failures.len(),
            total
        ));
    }

    let merged = store.directory().join("merged.ts");
    store
        .merge_with_cancel(total, &merged, cancel)
        .with_context(|| format!("合併失敗: {}", merged.display()))?;

    let published = match locate_ffmpeg() {
        Some(ffmpeg) => {
            match remux_to_mp4_cancellable(&ffmpeg, &merged, &mp4_destination, cancel) {
                Ok(true) => {
                    let _ = std::fs::remove_file(&merged);
                    mp4_destination
                }
                Ok(false) | Err(_) => {
                    std::fs::rename(&merged, &destination)?;
                    destination
                }
            }
        }
        None => {
            std::fs::rename(&merged, &destination)?;
            destination
        }
    };

    store.remove_segments(total);
    let _ = std::fs::remove_dir(store.directory());

    Ok(DownloadOutcome {
        path: published,
        segments: total,
        bytes: report.bytes,
    })
}

// ── 直接 MP4 ───────────────────────────────────────────────────

/// 多連線分段下載的門檻與上限（對照原版最多 4 條 Range）。
const MULTI_PART_MIN_BYTES: u64 = 8 * 1024 * 1024;
const MULTI_PART_MAX: usize = 4;

/// 單一 MP4：先探測 Range。
///
/// 檔案夠大且伺服器支援 Range 時，多連線分段下載（每段各自續傳）；
/// 否則從 `.part` 單連線續傳，最後驗證大小。
#[allow(clippy::too_many_arguments)]
async fn download_direct_mp4<F>(
    client: &HttpClient,
    url: &Url,
    headers: &[(String, String)],
    output: &Path,
    name: &str,
    workers: usize,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<DownloadOutcome>
where
    F: Fn(Progress),
{
    let destination = output.join(format!("{name}.mp4"));
    if destination.exists() {
        return Ok(DownloadOutcome {
            path: destination,
            segments: 1,
            bytes: 0,
        });
    }
    let part = output.join(format!("{name}.mp4.part"));

    let probe = client
        .get_bytes_with_headers(url, Some((0, 0)), headers)
        .await
        .with_context(|| format!("探測 MP4 失敗: {url}"))?;
    let supports_range = probe.is_partial;
    let total = probe.content_range.and_then(|range| range.total);

    // 大檔且支援 Range：多連線分段（失敗就退回單連線續傳）。
    if supports_range
        && workers > 1
        && let Some(total) = total
        && total >= MULTI_PART_MIN_BYTES
    {
        let parts = workers.min(MULTI_PART_MAX);
        if let Ok(size) = download_multi_part(
            client,
            url,
            headers,
            &part,
            total,
            parts,
            cancel,
            on_progress,
        )
        .await
            && size == total
        {
            std::fs::rename(&part, &destination)?;
            return Ok(DownloadOutcome {
                path: destination,
                segments: parts,
                bytes: size,
            });
        }
    }

    // 最多嘗試 3 次；每次從 `.part` 現有大小續傳。
    let mut attempt = 0;
    let info = loop {
        attempt += 1;
        let existing = if supports_range {
            std::fs::metadata(&part).map(|meta| meta.len()).unwrap_or(0)
        } else {
            0
        };
        let file = if existing > 0 {
            OpenOptions::new().append(true).open(&part)?
        } else {
            File::create(&part)?
        };
        let range_start = supports_range
            .then_some(existing)
            .filter(|start| *start > 0);
        match client
            .download_to_writer(url, headers, range_start, cancel, file)
            .await
        {
            Ok(info) => break info,
            Err(javdl_http::HttpError::RangeIgnored) => {
                let file = File::create(&part)?;
                match client
                    .download_to_writer(url, headers, None, cancel, file)
                    .await
                {
                    Ok(info) => break info,
                    Err(error) => return Err(error.into()),
                }
            }
            Err(error) if attempt < 3 && !cancel.load(std::sync::atomic::Ordering::Relaxed) => {
                let _ = error;
                continue;
            }
            Err(error) => return Err(error.into()),
        }
    };

    let size = std::fs::metadata(&part)?.len();
    if let Some(total) = info.content_range.and_then(|range| range.total)
        && (size as f64) < total as f64 * 0.98
    {
        return Err(anyhow!(
            "下載不完整：{size}/{total} bytes（已保留 .part，可續傳）"
        ));
    }
    std::fs::rename(&part, &destination)?;
    Ok(DownloadOutcome {
        path: destination,
        segments: 1,
        bytes: size,
    })
}

/// 多連線分段下載：每段寫到 `{part}.partN`，可各自續傳，全部完成後併成 `.part`。
#[allow(clippy::too_many_arguments)]
async fn download_multi_part<F>(
    client: &HttpClient,
    url: &Url,
    headers: &[(String, String)],
    part: &Path,
    total: u64,
    parts: usize,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<u64>
where
    F: Fn(Progress),
{
    use futures::StreamExt;
    use futures::stream::FuturesUnordered;

    let chunk_size = total.div_ceil(parts as u64);
    let specs: Vec<(PathBuf, u64, u64)> = (0..parts as u64)
        .map(|index| {
            let start = index * chunk_size;
            let end = ((index + 1) * chunk_size).min(total) - 1;
            (part.with_extension(format!("part{index}")), start, end)
        })
        .filter(|(_, start, _)| *start < total)
        .collect();
    let total_parts = specs.len();
    let started = std::time::Instant::now();

    let mut pending = FuturesUnordered::new();
    for (chunk_path, start, end) in &specs {
        pending.push(async move {
            let expected = end - start + 1;
            let existing = std::fs::metadata(chunk_path)
                .map(|meta| meta.len())
                .unwrap_or(0)
                .min(expected);
            if existing < expected {
                let file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(chunk_path)?;
                let info = client
                    .download_range_to_writer(
                        url,
                        headers,
                        Some(start + existing),
                        Some(*end),
                        cancel,
                        file,
                    )
                    .await?;
                if existing + info.written != expected {
                    return Err(anyhow!(
                        "分段不完整：{}/{expected} bytes",
                        existing + info.written
                    ));
                }
            }
            Ok::<(), anyhow::Error>(())
        });
    }

    // 每完成一段就回報一次進度。
    let mut done = 0_usize;
    while let Some(result) = pending.next().await {
        result?;
        done += 1;
        let bytes = ((done as u64) * chunk_size).min(total);
        on_progress(Progress {
            completed: done,
            total: total_parts,
            bytes_per_second: bytes as f64 / started.elapsed().as_secs_f64().max(0.001),
        });
    }

    // 依序併成完整檔案。
    let mut target = File::create(part)?;
    for (chunk_path, _, _) in &specs {
        let mut source = File::open(chunk_path)?;
        std::io::copy(&mut source, &mut target)?;
    }
    target.sync_all()?;
    drop(target);
    for (chunk_path, _, _) in &specs {
        let _ = std::fs::remove_file(chunk_path);
    }
    Ok(std::fs::metadata(part)?.len())
}

// ── 入口 ──────────────────────────────────────────────────────

/// 已解析的播放來源與標題。
#[derive(Debug, Clone)]
pub struct ResolvedSource {
    pub source: PlaybackSource,
    pub title: String,
    /// 影片封面（若站點有提供）。
    pub cover: Option<Url>,
    /// 站點規定的分段 worker 上限。
    pub worker_cap: Option<usize>,
}

/// 解析影片頁或 m3u8 網址，取得第一個可用的播放來源。
///
/// 下載與串流預覽共用這條路徑；`embed` 有值時可以解析需要執行站方程式的播放器入口。
pub async fn resolve_source(client: &HttpClient, url: &Url) -> Result<ResolvedSource> {
    resolve_source_with(client, url, None).await
}

/// 同 [`resolve_source`]，但可帶入播放器入口解析器。
pub async fn resolve_source_with(
    client: &HttpClient,
    url: &Url,
    embed: Option<&EmbedResolver>,
) -> Result<ResolvedSource> {
    let adapters = javdl_sites::default_adapters();
    match adapter_for(&adapters, url) {
        Some(adapter) => {
            let page = crate::fetch::fetch_with_mirrors(client, url, &[])
                .await
                .map_err(|error| anyhow!("{error:#}"))?;
            let html = String::from_utf8_lossy(&page.bytes);
            let parsed = adapter.parse_video_page(&page.final_url, &html)?;
            let sources = adapter.resolve_sources(client, &parsed, &html).await?;
            let mut source = sources
                .into_iter()
                .next()
                .ok_or_else(|| anyhow!("沒有可用的播放來源"))?;
            // 播放器入口（例如 HanimeTV 的 JS 簽章）：交給外部解析器。
            if let PlaybackSource::Embed { ref server, .. } = source {
                let server = server.clone();
                source = match embed {
                    Some(resolver) => resolver(url.clone())
                        .await
                        .ok_or_else(|| anyhow!("播放器入口尚未解析: {server}"))?,
                    None => return Err(anyhow!("播放器入口尚未解析: {server}")),
                };
            }
            let title = if parsed.code.is_empty() {
                parsed.title.clone()
            } else {
                parsed.code.clone()
            };
            Ok(ResolvedSource {
                source,
                title,
                cover: parsed.cover.clone(),
                worker_cap: adapter.segment_worker_cap(),
            })
        }
        None => Ok(ResolvedSource {
            source: PlaybackSource::Hls {
                url: url.clone(),
                headers: Vec::new(),
            },
            title: default_name(url),
            cover: None,
            worker_cap: None,
        }),
    }
}

/// 下載一部影片。`on_progress` 會在每個分段完成時被呼叫。
pub async fn download<F>(
    client: &HttpClient,
    request: &DownloadRequest,
    cancel: &AtomicBool,
    context: &DownloadContext,
    on_progress: F,
) -> Result<DownloadOutcome>
where
    F: Fn(Progress),
{
    let ResolvedSource {
        source,
        title,
        cover,
        worker_cap,
    } = resolve_source_with(client, &request.url, context.embed_resolver.as_ref()).await?;
    let workers = request.workers.min(worker_cap.unwrap_or(usize::MAX)).max(1);

    let name =
        javdl_core::filename::sanitize_filename(&request.name.clone().unwrap_or_else(|| {
            javdl_core::filename::apply_filename_mode(&title, &context.filename_mode)
        }));
    let name = if name.is_empty() {
        "video".to_owned()
    } else {
        name
    };
    std::fs::create_dir_all(&request.output)
        .with_context(|| format!("建立輸出資料夾失敗: {}", request.output.display()))?;

    // 封面與影片用同一組站點 header（hotlink 保護）。
    let thumb_headers = match &source {
        PlaybackSource::Hls { headers, .. } | PlaybackSource::DirectMp4 { headers, .. } => {
            headers.clone()
        }
        PlaybackSource::Embed { .. } => Vec::new(),
    };

    let outcome = match source {
        PlaybackSource::Hls { url, headers } => {
            download_hls(
                client,
                url,
                headers,
                &request.output,
                &name,
                workers,
                request.quality,
                context,
                cancel,
                on_progress,
            )
            .await
        }
        PlaybackSource::DirectMp4 { url, headers } => {
            download_direct_mp4(
                client,
                &url,
                &headers,
                &request.output,
                &name,
                workers,
                cancel,
                on_progress,
            )
            .await
        }
        PlaybackSource::Embed { server, .. } => Err(anyhow!("播放器入口尚未解析: {server}")),
    };

    // 成功後順便存封面（對照原版 download_image → {target}.jpg）。
    if let Ok(done) = &outcome
        && let Some(cover) = cover
    {
        save_thumbnail(client, &cover, &thumb_headers, &done.path).await;
    }
    outcome
}

/// 把封面存成與影片同名的 `.jpg`；失敗不影響下載結果。
async fn save_thumbnail(
    client: &HttpClient,
    cover: &Url,
    headers: &[(String, String)],
    video: &Path,
) {
    let path = video.with_extension("jpg");
    if path.exists() {
        return;
    }
    match client.get_bytes_with_headers(cover, None, headers).await {
        Ok(image) if !image.bytes.is_empty() => {
            if let Err(error) = std::fs::write(&path, &image.bytes) {
                eprintln!("儲存封面失敗: {error}");
            }
        }
        _ => {}
    }
}

fn default_name(url: &Url) -> String {
    let last = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .unwrap_or("video");
    let stem = last.trim_end_matches(".m3u8");
    if stem.is_empty() {
        "video".to_owned()
    } else {
        stem.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;
    use std::thread;

    use javdl_http::ClientOptions;

    use super::*;

    /// 最小 HTTP/1.1 伺服器：有 Range 就回 206，否則回 200。
    fn spawn_server(payload: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut buffer = [0_u8; 4096];
                let Ok(read) = stream.read(&mut buffer) else {
                    continue;
                };
                let request = String::from_utf8_lossy(&buffer[..read]).to_lowercase();
                let range = request
                    .lines()
                    .find_map(|line| line.strip_prefix("range: bytes="));
                let total = payload.len();
                let (start, end) = match range {
                    Some(value) => {
                        let (start, end) = value.split_once('-').unwrap_or((value, ""));
                        let start: usize = start.trim().parse().unwrap_or(0);
                        let end: usize = if end.trim().is_empty() {
                            total.saturating_sub(1)
                        } else {
                            end.trim().parse().unwrap_or(total.saturating_sub(1))
                        };
                        (
                            start.min(total.saturating_sub(1)),
                            end.min(total.saturating_sub(1)),
                        )
                    }
                    None => (0, total.saturating_sub(1)),
                };
                let body = &payload[start..=end];
                let header = if range.is_some() {
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                } else {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                };
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(body);
            }
        });
        format!("http://{address}/video.mp4")
    }

    fn test_directory(name: &str) -> PathBuf {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(name);
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn payload() -> Vec<u8> {
        (0..5000).map(|index| (index % 251) as u8).collect()
    }

    #[tokio::test]
    async fn direct_mp4_downloads_whole_file() {
        let data = payload();
        let url = Url::parse(&spawn_server(data.clone())).unwrap();
        let output = test_directory("direct-full");
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let outcome = download_direct_mp4(
            &client,
            &url,
            &[],
            &output,
            "video",
            4,
            &AtomicBool::new(false),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(outcome.path).unwrap(), data);
        assert_eq!(outcome.bytes, data.len() as u64);
    }

    #[tokio::test]
    async fn direct_mp4_resumes_from_part() {
        let data = payload();
        let url = Url::parse(&spawn_server(data.clone())).unwrap();
        let output = test_directory("direct-resume");
        std::fs::write(output.join("video.mp4.part"), &data[..2000]).unwrap();
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let outcome = download_direct_mp4(
            &client,
            &url,
            &[],
            &output,
            "video",
            4,
            &AtomicBool::new(false),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(outcome.path).unwrap(), data);
        assert!(!output.join("video.mp4.part").exists());
    }

    #[tokio::test]
    async fn direct_mp4_multi_part_downloads_whole_file() {
        // 超過多連線門檻（8 MB），確認分段下載後併檔正確。
        let data: Vec<u8> = (0..MULTI_PART_MIN_BYTES as usize + 1234)
            .map(|index| (index % 251) as u8)
            .collect();
        let url = Url::parse(&spawn_server(data.clone())).unwrap();
        let output = test_directory("direct-multi");
        let client = HttpClient::new(ClientOptions::default()).unwrap();
        let outcome = download_direct_mp4(
            &client,
            &url,
            &[],
            &output,
            "video",
            4,
            &AtomicBool::new(false),
            |_| {},
        )
        .await
        .unwrap();
        assert_eq!(outcome.segments, 4);
        assert_eq!(std::fs::read(outcome.path).unwrap(), data);
        assert!(!output.join("video.mp4.part").exists());
    }
}
