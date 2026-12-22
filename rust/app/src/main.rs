//! `javdl` 命令列入口。
//!
//! 下載流程在 `javdl-service`；這裡只負責參數、進度顯示與取消。

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use javdl_download::engine::Progress;
use javdl_hls::ResolutionPreference;
use javdl_http::{ClientOptions, HttpClient};
use javdl_service::download::{DownloadRequest, download};
use url::Url;

#[derive(Debug, Parser)]
#[command(name = "javdl", version, about = "Rust JAV Downloader")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// 下載影片頁或 HLS 播放清單（m3u8 網址）
    Download {
        /// 影片頁或播放清單網址
        url: String,
        /// 輸出資料夾
        #[arg(short, long)]
        output: PathBuf,
        /// 輸出檔名（不含副檔名）；預設取自番號或網址
        #[arg(long)]
        name: Option<String>,
        /// 同時下載的分段數
        #[arg(long, default_value_t = 4)]
        workers: usize,
        /// 畫質偏好：highest、lowest、1080、720、480、360
        #[arg(long, default_value = "highest")]
        quality: String,
    },
    /// 列出站點列表頁的影片
    Browse {
        /// 列表頁網址
        url: String,
    },
    /// 搜尋並下載線上字幕
    Subtitle {
        /// 番號或標題
        query: String,
        /// 輸出資料夾
        #[arg(short, long)]
        output: PathBuf,
        /// 輸出檔名（不含語言與副檔名）
        #[arg(long)]
        name: Option<String>,
        /// 語言過濾，例如 zh、en、ja
        #[arg(long)]
        language: Option<String>,
    },
    /// 啟動 MCP server（stdio）
    Mcp {
        /// 下載輸出根目錄
        #[arg(short, long, default_value = "./download")]
        output: PathBuf,
        /// 改用本機 Streamable HTTP（只綁 127.0.0.1）
        #[arg(long)]
        http: bool,
        /// HTTP 連接埠（只在 --http 時使用）
        #[arg(long, default_value_t = 8765)]
        port: u16,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Download {
            url,
            output,
            name,
            workers,
            quality,
        } => download_command(url, output, name, workers, quality).await,
        Command::Browse { url } => browse_command(url).await,
        Command::Subtitle {
            query,
            output,
            name,
            language,
        } => subtitle_command(query, output, name, language).await,
        Command::Mcp { output, http, port } => {
            let client = build_client()?;
            let jobs = javdl_service::jobs::JobManager::new(client, output);
            if http {
                javdl_mcp::run_http(jobs, port).await
            } else {
                javdl_mcp::run_stdio(jobs).await
            }
        }
    }
}

async fn download_command(
    raw_url: String,
    output: PathBuf,
    name: Option<String>,
    workers: usize,
    quality: String,
) -> Result<()> {
    let url = Url::parse(&raw_url).with_context(|| format!("網址無效: {raw_url}"))?;
    let client = build_client()?;

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_flag = cancel.clone();
    tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            eprintln!("\n收到取消，等目前分段結束…");
            cancel_flag.store(true, Ordering::Relaxed);
        }
    });

    let request = DownloadRequest {
        url,
        output,
        name,
        workers,
        quality: ResolutionPreference::parse(&quality),
    };
    let outcome = download(
        &client,
        &request,
        cancel.as_ref(),
        &javdl_service::download::DownloadContext::default(),
        print_progress,
    )
    .await?;
    eprintln!();
    println!(
        "完成: {}（{} 個分段，{:.1} MB）",
        outcome.path.display(),
        outcome.segments,
        outcome.bytes as f64 / 1024.0 / 1024.0
    );
    Ok(())
}

fn print_progress(progress: Progress) {
    eprint!(
        "\r下載中: {}/{} | {:.1} MB/s",
        progress.completed,
        progress.total,
        progress.bytes_per_second / 1024.0 / 1024.0
    );
}

async fn browse_command(raw_url: String) -> Result<()> {
    let url = Url::parse(&raw_url).with_context(|| format!("網址無效: {raw_url}"))?;
    let client = build_client()?;
    let result = javdl_service::browse::browse(&client, &url).await?;
    println!("共 {} 部影片", result.items.len());
    for item in result.items {
        println!("{}\t{}", item.title, item.url);
    }
    Ok(())
}

/// 用使用者設定建立 HTTP client：代理與每 host 的 Cloudflare clearance。
fn build_client() -> Result<HttpClient> {
    let config = javdl_config::AppConfig::load(&javdl_config::config_path())
        .unwrap_or_else(|error| {
            eprintln!("讀取設定失敗，使用預設值: {error}");
            javdl_config::AppConfig::default()
        })
        .normalized();
    let client = HttpClient::new(ClientOptions {
        proxy: config.proxy.clone(),
        profile: std::env::var("JAVDL_EMULATION")
            .ok()
            .and_then(|name| javdl_http::profile_from_name(&name))
            .unwrap_or(ClientOptions::default().profile),
        ..ClientOptions::default()
    })?;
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
    Ok(client)
}

async fn subtitle_command(
    query: String,
    output: PathBuf,
    name: Option<String>,
    language: Option<String>,
) -> Result<()> {
    use javdl_subtitle::engine::{OnlineRequest, fetch_online};

    let client = build_client()?;
    let base_name = name.unwrap_or_else(|| {
        let sanitized = javdl_core::filename::sanitize_filename(&query);
        if sanitized.is_empty() {
            "subtitle".to_owned()
        } else {
            sanitized
        }
    });
    let outcome = fetch_online(
        &client,
        &OnlineRequest {
            query,
            language,
            output_dir: output,
            base_name,
        },
    )
    .await?;
    println!(
        "完成: {}（{} 個 cue，來源 {}，語言 {}）",
        outcome.path.display(),
        outcome.cue_count,
        outcome.provider,
        outcome.language
    );
    Ok(())
}
