//! 線上字幕庫（subtitle providers）。
//!
//! 對照：
//! - `upstream/FetchJAV_Public/subtitle/providers/`（base、opensubtitles、podnapisi、subdl、subtitlecat、ytssubs）
//! - `upstream/FetchJAV_Public/subtitle/sources/online.py`（多 provider 聚合）
//!
//! 已移植：OpenSubtitles、Podnapisi、SubDL、SubtitleCat、YTS Subtitles。
//! `sources/local.py` 與 `sources/generated.py` 是本機檔案來源，屬於流程與領域模型，不在這個模組。
//!
//! 與原版的差異：
//! - 原版每個 provider 自帶 requests session 與 proxy；這裡共用 [`javdl_http::HttpClient`]，
//!   代理、TLS 指紋與 Cookie 由它負責。
//! - 原版的 provider 把例外一律吞掉、回傳空清單；這裡回傳 `Result`，
//!   「網路失敗」與「查無結果」分開，聚合結果用 [`SearchReport::failures`] 帶回。
//! - 原版把下載結果寫進檔案；這裡回傳 [`SubtitlePayload`]（文字或原始 bytes），
//!   gzip／ZIP 在記憶體解開，寫檔由呼叫端決定。
//! - 原版用 zipfile／gzip 模組；本 crate 不新增依賴，內建最小 DEFLATE／GZIP／ZIP 讀取器。
//! - 原版聚合用 ThreadPoolExecutor 併發；這裡用 [`join_all`] 在同一個 runtime 上輪詢所有 future。

use std::collections::HashSet;
use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;

use base64::Engine as _;
use fancy_regex::Regex;
use javdl_http::{Downloaded, HttpClient, HttpError};
use serde_json::Value;
use url::Url;

// ── 語言 ────────────────────────────────────────────────────────

/// 語言別名對照（沿用原版 `LANG_MAP`，輸入必須是小寫）。
fn lang_alias(lower: &str) -> Option<&'static str> {
    match lower {
        "english" | "en" | "eng" => Some("en"),
        "japanese" | "ja" | "jp" | "jpn" => Some("ja"),
        "traditional chinese" | "chinese" | "zh-tw" | "zh" | "zho" | "chi" => Some("zh-TW"),
        "simplified chinese" | "zh-cn" => Some("zh-CN"),
        "korean" | "ko" | "kor" => Some("ko"),
        _ => None,
    }
}

/// 把語言字串正規化成代碼；未知的語言保留小寫原文，空字串是 `unknown`。
pub fn normalize_lang_code(raw: &str) -> String {
    let lower = raw.trim().to_lowercase();
    match lang_alias(&lower) {
        Some(code) => code.to_owned(),
        None if lower.is_empty() => "unknown".to_owned(),
        None => lower,
    }
}

/// 語言代碼的顯示名稱（沿用原版 `LANG_DISPLAY_NAMES`）。
pub fn lang_display_name(code: &str) -> Option<&'static str> {
    match code {
        "en" => Some("English"),
        "ja" => Some("Japanese"),
        "zh-TW" => Some("繁體中文 (Traditional Chinese)"),
        "zh-CN" => Some("簡體中文 (Simplified Chinese)"),
        "ko" => Some("Korean"),
        _ => None,
    }
}

/// 首字大寫、其餘小寫（對照 Python 的 `str.capitalize`）。
fn capitalize(raw: &str) -> String {
    let mut characters = raw.chars();
    match characters.next() {
        Some(first) => first
            .to_uppercase()
            .chain(characters.flat_map(char::to_lowercase))
            .collect(),
        None => String::new(),
    }
}

/// 語言參數是否真的要做過濾（`None`、空字串、`all` 都不過濾）。
pub fn language_filter_active(language: Option<&str>) -> bool {
    language.is_some_and(|language| {
        let language = language.trim();
        !language.is_empty() && !language.eq_ignore_ascii_case("all")
    })
}

/// 單筆結果是否符合要求的語言。
pub fn language_matches(hit: &SubtitleHit, language: &str) -> bool {
    let target = normalize_lang_code(language);
    normalize_lang_code(&hit.language_code) == target
        || normalize_lang_code(&hit.language) == target
}

/// 就地過濾語言；沒有指定或指定 `all` 時不動。
pub fn filter_by_language(hits: &mut Vec<SubtitleHit>, language: Option<&str>) {
    let Some(language) = language else { return };
    if !language_filter_active(Some(language)) {
        return;
    }
    hits.retain(|hit| language_matches(hit, language));
}

// ── 命中項目 ────────────────────────────────────────────────────

/// 字幕文字格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubtitleFormat {
    Srt,
    Vtt,
    Ass,
    Ssa,
}

impl SubtitleFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Srt => "srt",
            Self::Vtt => "vtt",
            Self::Ass => "ass",
            Self::Ssa => "ssa",
        }
    }

    /// 從副檔名（可帶點、不分大小寫）判斷格式。
    pub fn from_extension(extension: &str) -> Option<Self> {
        match extension
            .trim_start_matches('.')
            .to_ascii_lowercase()
            .as_str()
        {
            "srt" => Some(Self::Srt),
            "vtt" => Some(Self::Vtt),
            "ass" => Some(Self::Ass),
            "ssa" => Some(Self::Ssa),
            _ => None,
        }
    }

    /// 從檔名判斷格式。
    pub fn from_filename(name: &str) -> Option<Self> {
        let (_, extension) = name.rsplit_once('.')?;
        Self::from_extension(extension)
    }
}

/// 線上字幕庫的一筆搜尋結果（對照原版 `OnlineSubtitleSearchResult`）。
#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleHit {
    pub provider: String,
    pub title: String,
    /// 顯示用的語言名稱。
    pub language: String,
    /// 正規化後的語言代碼。
    pub language_code: String,
    pub download_url: String,
    pub detail_url: String,
    /// 原站評分（目前只有 OpenSubtitles 提供）。
    pub score: Option<f64>,
}

impl SubtitleHit {
    pub fn new(
        provider: impl Into<String>,
        title: impl Into<String>,
        language: impl Into<String>,
        language_code: impl Into<String>,
        download_url: impl Into<String>,
    ) -> Self {
        Self {
            provider: provider.into(),
            title: title.into(),
            language: language.into(),
            language_code: language_code.into(),
            download_url: download_url.into(),
            detail_url: String::new(),
            score: None,
        }
    }

    /// 去重鍵：(provider, download_url, title)，與原版一致。
    fn dedupe_key(&self) -> (String, String, String) {
        (
            self.provider.clone(),
            self.download_url.clone(),
            self.title.clone(),
        )
    }
}

// ── 錯誤 ────────────────────────────────────────────────────────

pub use archive::ArchiveError;

/// 線上字幕庫的錯誤。
///
/// 「查無結果」永遠是 `Ok(空清單)`；這個型別只代表真的出了問題。
#[derive(Debug)]
pub enum ProviderError {
    /// 網路或 HTTP 傳輸失敗（含非 2xx，404／410 在搜尋時視為查無資料）。
    Http(HttpError),
    /// 網址無法組合或解析。
    InvalidUrl { url: String },
    /// 回應內容無法解析（JSON／HTML 格式不符）。
    InvalidResponse {
        provider: &'static str,
        detail: String,
    },
    /// 搜尋結果沒有下載網址。
    MissingDownloadUrl,
    /// 下載回來的內容是空的。
    EmptyDownload,
    /// 壓縮資料毀損或格式不支援。
    Archive(ArchiveError),
    /// 程式內部錯誤（例如固定正則式無法編譯），不是網路或資料問題。
    Internal(String),
}

impl fmt::Display for ProviderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http(error) => write!(formatter, "網路請求失敗：{error}"),
            Self::InvalidUrl { url } => write!(formatter, "網址無效：{url}"),
            Self::InvalidResponse { provider, detail } => {
                write!(formatter, "{provider} 回應無法解析：{detail}")
            }
            Self::MissingDownloadUrl => write!(formatter, "搜尋結果沒有下載網址"),
            Self::EmptyDownload => write!(formatter, "下載的字幕檔是空的"),
            Self::Archive(error) => write!(formatter, "壓縮檔處理失敗：{error}"),
            Self::Internal(detail) => write!(formatter, "內部錯誤：{detail}"),
        }
    }
}

impl std::error::Error for ProviderError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Http(error) => Some(error),
            _ => None,
        }
    }
}

impl From<HttpError> for ProviderError {
    fn from(error: HttpError) -> Self {
        Self::Http(error)
    }
}

impl From<ArchiveError> for ProviderError {
    fn from(error: ArchiveError) -> Self {
        Self::Archive(error)
    }
}

// ── Provider 介面 ──────────────────────────────────────────────

/// 下載並（必要時）解壓縮後的內容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubtitlePayload {
    /// 可辨識的文字字幕。
    Text {
        format: SubtitleFormat,
        text: String,
    },
    /// 無法辨識的原始 bytes（例如非 UTF-8 編碼或未知容器）。
    Raw(Vec<u8>),
}

impl SubtitlePayload {
    /// 若內容是文字字幕，回傳文字。
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text { text, .. } => Some(text),
            Self::Raw(_) => None,
        }
    }

    /// 若內容保留原始 bytes，回傳 bytes。
    pub fn raw(&self) -> Option<&[u8]> {
        match self {
            Self::Text { .. } => None,
            Self::Raw(bytes) => Some(bytes),
        }
    }
}

/// 線上字幕庫介面（對照原版 `SubtitleProvider`）。
///
/// 兩個方法都回傳 `Result`：空清單代表「查無結果」，`Err` 代表真的失敗。
pub trait Provider: Send + Sync {
    /// provider 名稱（例如 `SubtitleCat`）。
    fn name(&self) -> &'static str;

    /// 依關鍵字搜尋；`language` 是選用的語言過濾。
    fn search(
        &self,
        query: &str,
        language: Option<&str>,
    ) -> impl Future<Output = Result<Vec<SubtitleHit>, ProviderError>> + Send;

    /// 下載指定結果並回傳內容（ZIP／gzip 會先解開）。
    fn download(
        &self,
        hit: &SubtitleHit,
    ) -> impl Future<Output = Result<SubtitlePayload, ProviderError>> + Send;
}

// ── HTTP 輔助 ──────────────────────────────────────────────────

const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/122.0.0.0 Safari/537.36";
const BROWSER_ACCEPT: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";

const BROWSER_HEADERS: [(&str, &str); 2] = [
    ("User-Agent", BROWSER_USER_AGENT),
    ("Accept", BROWSER_ACCEPT),
];

/// OpenSubtitles 的舊介面要求這個 User-Agent。
const OPENSUBTITLES_HEADERS: [(&str, &str); 2] = [
    ("User-Agent", "TemporaryUserAgent v1.0"),
    ("Accept", "application/json"),
];

fn owned_headers(headers: &[(&str, &str)]) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

/// 把 HTTP 錯誤分類：搜尋時 404／410 代表查無資料，其餘照實回報。
fn fetch_outcome<T>(result: Result<T, HttpError>) -> Result<Option<T>, ProviderError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(HttpError::Status(404 | 410)) => Ok(None),
        Err(error) => Err(ProviderError::Http(error)),
    }
}

/// 搜尋用請求：404／410 回 `None`，其他錯誤回 `Err`。
async fn fetch(
    client: &HttpClient,
    url: &Url,
    headers: &[(&str, &str)],
) -> Result<Option<Downloaded>, ProviderError> {
    fetch_outcome(
        client
            .get_bytes_with_headers(url, None, &owned_headers(headers))
            .await,
    )
}

/// 下載用請求：任何非 2xx 都是錯誤。
async fn fetch_required(
    client: &HttpClient,
    url: &Url,
    headers: &[(&str, &str)],
) -> Result<Downloaded, ProviderError> {
    client
        .get_bytes_with_headers(url, None, &owned_headers(headers))
        .await
        .map_err(ProviderError::Http)
}

fn parse_url(raw: &str) -> Result<Url, ProviderError> {
    Url::parse(raw).map_err(|_| ProviderError::InvalidUrl {
        url: raw.to_owned(),
    })
}

fn join_url(base: &Url, relative: &str) -> Result<Url, ProviderError> {
    base.join(relative).map_err(|_| ProviderError::InvalidUrl {
        url: format!("{base}{relative}"),
    })
}

/// percent-encode 查詢文字（保留英數與 `-._~`）。
///
/// 原版用 `urllib.parse.quote`（預設保留 `/`）；這裡連 `/` 也編碼，
/// 避免查詢內容改變網址的路徑結構。
fn quote_component(raw: &str) -> String {
    use std::fmt::Write as _;

    let mut encoded = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(char::from(byte));
            }
            _ => {
                let _ = write!(encoded, "%{byte:02X}");
            }
        }
    }
    encoded
}

fn compile(pattern: &str) -> Result<Regex, ProviderError> {
    Regex::new(pattern)
        .map_err(|error| ProviderError::Internal(format!("固定正則式無效（{pattern}）：{error}")))
}

fn captures_all(regex: &Regex, text: &str) -> Result<Vec<Vec<String>>, ProviderError> {
    let mut all = Vec::new();
    for captures in regex.captures_iter(text) {
        let captures = captures
            .map_err(|error| ProviderError::Internal(format!("正則式執行失敗：{error}")))?;
        all.push(
            captures
                .iter()
                .map(|group| {
                    group
                        .map(|group| group.as_str().to_owned())
                        .unwrap_or_default()
                })
                .collect(),
        );
    }
    Ok(all)
}

fn capture_one(regex: &Regex, text: &str) -> Result<Option<String>, ProviderError> {
    let captures = regex
        .captures(text)
        .map_err(|error| ProviderError::Internal(format!("正則式執行失敗：{error}")))?;
    Ok(captures.and_then(|captures| captures.get(1).map(|group| group.as_str().to_owned())))
}

fn group(groups: &[String], index: usize) -> &str {
    groups.get(index).map(String::as_str).unwrap_or_default()
}

/// 明細頁全部失敗時回傳第一個錯誤：這是網路問題，不是「沒有字幕」。
///
/// 只要有任一頁成功（即使沒有結果），就維持 `Ok(())`。
fn all_detail_pages_failed(
    hits: &[SubtitleHit],
    attempted: usize,
    failures: Vec<ProviderError>,
) -> Result<(), ProviderError> {
    if hits.is_empty()
        && attempted > 0
        && failures.len() == attempted
        && let Some(error) = failures.into_iter().next()
    {
        return Err(error);
    }
    Ok(())
}

fn json_text<'a>(item: &'a Value, key: &str) -> Option<&'a str> {
    item.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn json_number(item: &Value, key: &str) -> Option<f64> {
    let number = match item.get(key)? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }?;
    number.is_finite().then_some(number)
}

// ── OpenSubtitles ──────────────────────────────────────────────

/// OpenSubtitles（REST 舊介面，JSON）。
#[derive(Clone)]
pub struct OpenSubtitles {
    client: HttpClient,
}

impl OpenSubtitles {
    pub const NAME: &'static str = "OpenSubtitles";
    pub const BASE_URL: &'static str = "https://rest.opensubtitles.org/search/query-";

    pub fn new(client: HttpClient) -> Self {
        Self { client }
    }

    /// 搜尋網址：`.../search/query-<query>`。
    pub fn search_url(query: &str) -> Result<Url, ProviderError> {
        parse_url(&format!("{}{}", Self::BASE_URL, quote_component(query)))
    }
}

impl Provider for OpenSubtitles {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    async fn search(
        &self,
        query: &str,
        language: Option<&str>,
    ) -> Result<Vec<SubtitleHit>, ProviderError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let url = Self::search_url(query)?;
        let Some(downloaded) = fetch(&self.client, &url, &OPENSUBTITLES_HEADERS).await? else {
            return Ok(Vec::new());
        };
        let text = String::from_utf8_lossy(&downloaded.bytes);
        let mut hits = parse_opensubtitles_json(&text, query)?;
        filter_by_language(&mut hits, language);
        Ok(hits)
    }

    async fn download(&self, hit: &SubtitleHit) -> Result<SubtitlePayload, ProviderError> {
        let bytes = download_bytes(&self.client, hit, &OPENSUBTITLES_HEADERS).await?;
        payload_from_bytes(bytes)
    }
}

/// 解析 OpenSubtitles 的 JSON 陣列；最多取前 10 筆，沒有下載網址的跳過。
fn parse_opensubtitles_json(json: &str, query: &str) -> Result<Vec<SubtitleHit>, ProviderError> {
    let value: Value =
        serde_json::from_str(json).map_err(|error| ProviderError::InvalidResponse {
            provider: OpenSubtitles::NAME,
            detail: format!("JSON 解析失敗：{error}"),
        })?;
    let items = value
        .as_array()
        .ok_or_else(|| ProviderError::InvalidResponse {
            provider: OpenSubtitles::NAME,
            detail: "預期是 JSON 陣列".to_owned(),
        })?;

    let mut hits = Vec::new();
    for item in items.iter().take(10) {
        let Some(download_url) =
            json_text(item, "SubDownloadLink").or_else(|| json_text(item, "ZipDownloadLink"))
        else {
            continue;
        };
        let title = json_text(item, "SubFileName")
            .or_else(|| json_text(item, "MovieTitle"))
            .unwrap_or(query);
        let raw_language = json_text(item, "SubLanguageID")
            .or_else(|| json_text(item, "ISO639"))
            .unwrap_or("en");
        let language_code = normalize_lang_code(raw_language);
        let language = lang_display_name(&language_code)
            .map(str::to_owned)
            .unwrap_or_else(|| capitalize(raw_language));
        let detail_url = json_text(item, "SubtitlesLink").unwrap_or_default();
        hits.push(SubtitleHit {
            provider: OpenSubtitles::NAME.to_owned(),
            title: format!("{title} ({language})"),
            language,
            language_code,
            download_url: download_url.to_owned(),
            detail_url: detail_url.to_owned(),
            score: json_number(item, "SubRating"),
        });
    }
    Ok(hits)
}

// ── Podnapisi ─────────────────────────────────────────────────

/// Podnapisi（HTML 搜尋頁）。
#[derive(Clone)]
pub struct Podnapisi {
    client: HttpClient,
}

impl Podnapisi {
    pub const NAME: &'static str = "Podnapisi";
    pub const BASE_URL: &'static str = "https://www.podnapisi.net";

    pub fn new(client: HttpClient) -> Self {
        Self { client }
    }

    /// 搜尋網址：`/subtitles/search/?keywords=<query>`。
    pub fn search_url(query: &str) -> Result<Url, ProviderError> {
        parse_url(&format!(
            "{}/subtitles/search/?keywords={}",
            Self::BASE_URL,
            quote_component(query)
        ))
    }
}

impl Provider for Podnapisi {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    async fn search(
        &self,
        query: &str,
        language: Option<&str>,
    ) -> Result<Vec<SubtitleHit>, ProviderError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let url = Self::search_url(query)?;
        let Some(downloaded) = fetch(&self.client, &url, &BROWSER_HEADERS).await? else {
            return Ok(Vec::new());
        };
        let html = String::from_utf8_lossy(&downloaded.bytes);
        let base = parse_url(Self::BASE_URL)?;
        let mut hits = parse_podnapisi_html(&html, &base)?;
        filter_by_language(&mut hits, language);
        hits.truncate(20);
        Ok(hits)
    }

    async fn download(&self, hit: &SubtitleHit) -> Result<SubtitlePayload, ProviderError> {
        let bytes = download_bytes(&self.client, hit, &BROWSER_HEADERS).await?;
        payload_from_bytes(bytes)
    }
}

/// 從搜尋頁抓 `/subtitles/...` 連結；語言從網址 slug 推測。
fn parse_podnapisi_html(html: &str, base: &Url) -> Result<Vec<SubtitleHit>, ProviderError> {
    let link = compile(r#"href="(/subtitles/[^"]+)"[^>]*>([^<]+)</a>"#)?;
    let language = compile(r"/subtitles/([a-z]{2}(?:-[a-z]{2})?)-")?;

    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    for groups in captures_all(&link, html)? {
        let href = group(&groups, 1);
        let title = group(&groups, 2).trim();
        if href.contains("/search") || href.contains("/user/") {
            continue;
        }
        let full = join_url(base, href)?;
        if !seen.insert(full.to_string()) {
            continue;
        }
        let title_lower = title.to_ascii_lowercase();
        if title.is_empty() || matches!(title_lower.as_str(), "download" | "details" | "subtitles")
        {
            continue;
        }

        let lang_code = capture_one(&language, href)?.unwrap_or_else(|| "en".to_owned());
        let language_code = normalize_lang_code(&lang_code);
        let language = lang_display_name(&language_code)
            .map(str::to_owned)
            .unwrap_or_else(|| lang_code.to_uppercase());
        // 原版是字串相加（不是 urljoin），所以保留同樣行為。
        let download_url = if full.as_str().contains("/download") {
            full.clone()
        } else {
            parse_url(&format!("{full}/download"))?
        };

        hits.push(SubtitleHit {
            provider: Podnapisi::NAME.to_owned(),
            title: format!("{title} ({language})"),
            language,
            language_code,
            download_url: download_url.to_string(),
            detail_url: full.to_string(),
            score: None,
        });
    }
    Ok(hits)
}

// ── SubDL ────────────────────────────────────────────────────

/// SubDL（HTML 搜尋頁 + 明細頁）。
#[derive(Clone)]
pub struct SubDl {
    client: HttpClient,
}

impl SubDl {
    pub const NAME: &'static str = "SubDL";
    pub const BASE_URL: &'static str = "https://subdl.com";

    pub fn new(client: HttpClient) -> Self {
        Self { client }
    }

    /// 搜尋網址：`/search?query=<query>`。
    pub fn search_url(query: &str) -> Result<Url, ProviderError> {
        parse_url(&format!(
            "{}/search?query={}",
            Self::BASE_URL,
            quote_component(query)
        ))
    }

    /// 抓明細頁並解析下載連結。
    async fn parse_detail_page(
        &self,
        detail_url: &Url,
        query: &str,
    ) -> Result<Vec<SubtitleHit>, ProviderError> {
        let Some(downloaded) = fetch(&self.client, detail_url, &BROWSER_HEADERS).await? else {
            return Ok(Vec::new());
        };
        let html = String::from_utf8_lossy(&downloaded.bytes);
        parse_subdl_detail_page(&html, detail_url, query)
    }
}

impl Provider for SubDl {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    async fn search(
        &self,
        query: &str,
        language: Option<&str>,
    ) -> Result<Vec<SubtitleHit>, ProviderError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let url = Self::search_url(query)?;
        let Some(downloaded) = fetch(&self.client, &url, &BROWSER_HEADERS).await? else {
            return Ok(Vec::new());
        };
        let html = String::from_utf8_lossy(&downloaded.bytes);
        let base = parse_url(Self::BASE_URL)?;
        let detail_links = parse_subdl_search_page(&html, &base)?;

        let mut hits = Vec::new();
        let mut failures = Vec::new();
        let mut attempted = 0;
        for detail_url in detail_links.iter().take(5) {
            attempted += 1;
            match self.parse_detail_page(detail_url, query).await {
                Ok(mut detail_hits) => hits.append(&mut detail_hits),
                Err(error) => failures.push(error),
            }
        }
        // 全部明細頁都失敗時，這是網路問題，不是「沒有字幕」。
        all_detail_pages_failed(&hits, attempted, failures)?;
        filter_by_language(&mut hits, language);
        Ok(hits)
    }

    async fn download(&self, hit: &SubtitleHit) -> Result<SubtitlePayload, ProviderError> {
        let bytes = download_bytes(&self.client, hit, &BROWSER_HEADERS).await?;
        payload_from_bytes(bytes)
    }
}

/// 搜尋頁上的明細頁連結（去重，保留順序）。
fn parse_subdl_search_page(html: &str, base: &Url) -> Result<Vec<Url>, ProviderError> {
    let regex = compile(r#"href="([^"]*/subtitle/[^"]+)""#)?;
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    for groups in captures_all(&regex, html)? {
        let full = join_url(base, group(&groups, 1))?;
        if full.as_str().contains("/search") {
            continue;
        }
        if seen.insert(full.to_string()) {
            links.push(full);
        }
    }
    Ok(links)
}

/// 明細頁：`<h1>` 當標題，下載連結的結尾路徑當語言。
fn parse_subdl_detail_page(
    html: &str,
    detail_url: &Url,
    query: &str,
) -> Result<Vec<SubtitleHit>, ProviderError> {
    let title_regex = compile(r"<h1[^>]*>([^<]+)</h1>")?;
    let title = capture_one(&title_regex, html)?
        .map(|title| title.trim().to_owned())
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| query.to_owned());

    let download_regex = compile(r#"href="([^"]*(?:/dl/|/subtitle/download/|/download/)[^"]+)""#)?;
    let base = parse_url(SubDl::BASE_URL)?;
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    for groups in captures_all(&download_regex, html)? {
        let path = group(&groups, 1);
        let full = join_url(&base, path)?;
        if !seen.insert(full.to_string()) {
            continue;
        }
        // 原版：路徑最後一段長度 <= 6 就當語言代碼，否則 en。
        let last = path.trim_matches('/').rsplit('/').next().unwrap_or("en");
        let lang_code = if last.len() <= 6 { last } else { "en" };
        let language_code = normalize_lang_code(lang_code);
        let language = lang_display_name(&language_code)
            .map(str::to_owned)
            .unwrap_or_else(|| lang_code.to_uppercase());
        hits.push(SubtitleHit {
            provider: SubDl::NAME.to_owned(),
            title: format!("{title} ({language})"),
            language,
            language_code,
            download_url: full.to_string(),
            detail_url: detail_url.to_string(),
            score: None,
        });
    }
    Ok(hits)
}

// ── SubtitleCat ──────────────────────────────────────────────

/// SubtitleCat（HTML 搜尋頁 + 明細頁）。
#[derive(Clone)]
pub struct SubtitleCat {
    client: HttpClient,
}

impl SubtitleCat {
    pub const NAME: &'static str = "SubtitleCat";
    pub const BASE_URL: &'static str = "https://www.subtitlecat.com";

    pub fn new(client: HttpClient) -> Self {
        Self { client }
    }

    /// 搜尋網址：`/index.php?search=<query>`。
    pub fn search_url(query: &str) -> Result<Url, ProviderError> {
        parse_url(&format!(
            "{}/index.php?search={}",
            Self::BASE_URL,
            quote_component(query)
        ))
    }

    async fn parse_detail_page(
        &self,
        detail_url: &Url,
        title: &str,
    ) -> Result<Vec<SubtitleHit>, ProviderError> {
        let Some(downloaded) = fetch(&self.client, detail_url, &BROWSER_HEADERS).await? else {
            return Ok(Vec::new());
        };
        let html = String::from_utf8_lossy(&downloaded.bytes);
        let base = parse_url(Self::BASE_URL)?;
        parse_subtitlecat_detail_page(&html, detail_url, title, &base)
    }
}

impl Provider for SubtitleCat {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    async fn search(
        &self,
        query: &str,
        language: Option<&str>,
    ) -> Result<Vec<SubtitleHit>, ProviderError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let url = Self::search_url(query)?;
        let Some(downloaded) = fetch(&self.client, &url, &BROWSER_HEADERS).await? else {
            return Ok(Vec::new());
        };
        let html = String::from_utf8_lossy(&downloaded.bytes);
        let base = parse_url(Self::BASE_URL)?;
        let detail_pages = parse_subtitlecat_search_page(&html, &base)?;

        let mut hits = Vec::new();
        let mut failures = Vec::new();
        let mut attempted = 0;
        for (detail_url, title) in detail_pages.iter().take(3) {
            attempted += 1;
            match self.parse_detail_page(detail_url, title).await {
                Ok(mut detail_hits) => hits.append(&mut detail_hits),
                Err(error) => failures.push(error),
            }
        }
        all_detail_pages_failed(&hits, attempted, failures)?;
        filter_by_language(&mut hits, language);
        Ok(hits)
    }

    async fn download(&self, hit: &SubtitleHit) -> Result<SubtitlePayload, ProviderError> {
        let bytes = download_bytes(&self.client, hit, &BROWSER_HEADERS).await?;
        payload_from_bytes(bytes)
    }
}

/// 搜尋頁的明細頁連結與標題（以網址去重）。
fn parse_subtitlecat_search_page(
    html: &str,
    base: &Url,
) -> Result<Vec<(Url, String)>, ProviderError> {
    let regex = compile(r#"<a href="([^"]*subs/[^"]+\.html)">([^<]+)</a>"#)?;
    let mut seen = HashSet::new();
    let mut pages = Vec::new();
    for groups in captures_all(&regex, html)? {
        let full = join_url(base, group(&groups, 1))?;
        if seen.insert(full.to_string()) {
            pages.push((full, group(&groups, 2).trim().to_owned()));
        }
    }
    Ok(pages)
}

/// 明細頁：每個 `sub-single` 區塊是一種語言，抓 `.srt` 直連。
fn parse_subtitlecat_detail_page(
    html: &str,
    detail_url: &Url,
    title: &str,
    base: &Url,
) -> Result<Vec<SubtitleHit>, ProviderError> {
    let block_regex =
        compile(r#"(?s)<div class="sub-single">(.*?)</div>\s*<!-- \./Sub single -->"#)?;
    let mut blocks: Vec<String> = captures_all(&block_regex, html)?
        .iter()
        .map(|groups| group(groups, 1).to_owned())
        .collect();
    if blocks.is_empty() {
        // 原版的後備做法：直接以開頭標籤切段。
        blocks = html
            .split(r#"<div class="sub-single">"#)
            .skip(1)
            .map(str::to_owned)
            .collect();
    }

    let span_regex = compile(r"<span>([^<]+)</span>")?;
    let srt_regex = compile(r#"href="([^"]+\.srt)""#)?;
    let file_lang_regex = compile(r"-([a-zA-Z\-]{2,6})\.srt$")?;

    let mut hits = Vec::new();
    for block in &blocks {
        let Some(raw_language) = capture_one(&span_regex, block)? else {
            continue;
        };
        let raw_language = raw_language.trim().to_owned();
        if matches!(
            raw_language.to_ascii_lowercase().as_str(),
            "translate" | "download" | "size" | "downloads"
        ) {
            continue;
        }
        let Some(srt_path) = capture_one(&srt_regex, block)? else {
            continue;
        };
        let download_url = join_url(base, &srt_path)?;
        let lang_code = capture_one(&file_lang_regex, &srt_path)?
            .unwrap_or_else(|| normalize_lang_code(&raw_language));
        let language_code = normalize_lang_code(&lang_code);
        let language = lang_display_name(&language_code)
            .map(str::to_owned)
            .unwrap_or_else(|| raw_language.clone());
        hits.push(SubtitleHit {
            provider: SubtitleCat::NAME.to_owned(),
            title: format!("{title} ({language})"),
            language,
            language_code,
            download_url: download_url.to_string(),
            detail_url: detail_url.to_string(),
            score: None,
        });
    }
    Ok(hits)
}

// ── YTS Subtitles ────────────────────────────────────────────

/// YTS Subtitles（HTML 搜尋頁 + 電影頁）。
#[derive(Clone)]
pub struct YtsSubtitles {
    client: HttpClient,
}

impl YtsSubtitles {
    pub const NAME: &'static str = "YTS Subtitles";
    pub const BASE_URL: &'static str = "https://yts-subs.com";

    pub fn new(client: HttpClient) -> Self {
        Self { client }
    }

    /// 搜尋網址：`/search/<query>`。
    pub fn search_url(query: &str) -> Result<Url, ProviderError> {
        parse_url(&format!(
            "{}/search/{}",
            Self::BASE_URL,
            quote_component(query)
        ))
    }

    async fn parse_movie_page(
        &self,
        movie_url: &Url,
        query: &str,
    ) -> Result<Vec<SubtitleHit>, ProviderError> {
        let Some(downloaded) = fetch(&self.client, movie_url, &BROWSER_HEADERS).await? else {
            return Ok(Vec::new());
        };
        let html = String::from_utf8_lossy(&downloaded.bytes);
        let base = parse_url(Self::BASE_URL)?;
        parse_yts_movie_page(&html, movie_url, query, &base)
    }
}

impl Provider for YtsSubtitles {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    async fn search(
        &self,
        query: &str,
        language: Option<&str>,
    ) -> Result<Vec<SubtitleHit>, ProviderError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let url = Self::search_url(query)?;
        let Some(downloaded) = fetch(&self.client, &url, &BROWSER_HEADERS).await? else {
            return Ok(Vec::new());
        };
        let html = String::from_utf8_lossy(&downloaded.bytes);
        let base = parse_url(Self::BASE_URL)?;
        let movie_links = parse_yts_search_page(&html, &base)?;

        let mut hits = Vec::new();
        let mut failures = Vec::new();
        let mut attempted = 0;
        for movie_url in movie_links.iter().take(2) {
            attempted += 1;
            match self.parse_movie_page(movie_url, query).await {
                Ok(mut movie_hits) => hits.append(&mut movie_hits),
                Err(error) => failures.push(error),
            }
        }
        all_detail_pages_failed(&hits, attempted, failures)?;
        filter_by_language(&mut hits, language);
        Ok(hits)
    }

    async fn download(&self, hit: &SubtitleHit) -> Result<SubtitlePayload, ProviderError> {
        let mut zip_url = None;
        if hit.download_url.contains("/subtitles/") {
            let detail = parse_url(&hit.download_url)?;
            if let Some(downloaded) = fetch(&self.client, &detail, &BROWSER_HEADERS).await? {
                let html = String::from_utf8_lossy(&downloaded.bytes);
                // 原版先找 base64 的 data-link，再退回 .zip 連結。
                let data_link = compile(r#"data-link="([^"]+)""#)?;
                zip_url = capture_one(&data_link, &html)?
                    .and_then(|encoded| decode_base64_text(&encoded));
                if zip_url.is_none() {
                    let zip_link = compile(r#"href="([^"]*subtitle[^"]*\.zip)""#)?;
                    if let Some(path) = capture_one(&zip_link, &html)? {
                        zip_url = Some(join_url(&parse_url(Self::BASE_URL)?, &path)?.to_string());
                    }
                }
            }
        }
        let target = zip_url.as_deref().unwrap_or(hit.download_url.as_str());
        if target.trim().is_empty() {
            return Err(ProviderError::MissingDownloadUrl);
        }
        let url = parse_url(target)?;
        let downloaded = fetch_required(&self.client, &url, &BROWSER_HEADERS).await?;
        if downloaded.bytes.is_empty() {
            return Err(ProviderError::EmptyDownload);
        }
        payload_from_bytes(downloaded.bytes)
    }
}

fn decode_base64_text(encoded: &str) -> Option<String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()?;
    String::from_utf8(bytes).ok()
}

/// 搜尋頁的電影頁連結（去重，保留順序）。
fn parse_yts_search_page(html: &str, base: &Url) -> Result<Vec<Url>, ProviderError> {
    let regex = compile(r#"href="([^"]*movie-imdb/[^"]+)""#)?;
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    for groups in captures_all(&regex, html)? {
        let full = join_url(base, group(&groups, 1))?;
        if seen.insert(full.to_string()) {
            links.push(full);
        }
    }
    Ok(links)
}

/// 電影頁：標題從 `<h1>` 取，語言從 `/subtitles/...-<lang>-yify-<id>` 推測。
fn parse_yts_movie_page(
    html: &str,
    movie_url: &Url,
    query: &str,
    base: &Url,
) -> Result<Vec<SubtitleHit>, ProviderError> {
    let title_regex = compile(r"<h1>([^<]+)</h1>")?;
    let movie_title = capture_one(&title_regex, html)?
        .map(|title| title.trim().to_owned())
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| query.to_owned());

    let subtitle_regex = compile(r#"href="(/subtitles/[^"]+)""#)?;
    let language_regex = compile(r"-([a-zA-Z]+)-yify-\d+$")?;
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    for groups in captures_all(&subtitle_regex, html)? {
        let path = group(&groups, 1);
        let full = join_url(base, path)?;
        if !seen.insert(full.to_string()) {
            continue;
        }
        let raw_language =
            capture_one(&language_regex, path)?.unwrap_or_else(|| "English".to_owned());
        let language_code = normalize_lang_code(&raw_language);
        let language = lang_display_name(&language_code)
            .map(str::to_owned)
            .unwrap_or_else(|| capitalize(&raw_language));
        hits.push(SubtitleHit {
            provider: YtsSubtitles::NAME.to_owned(),
            title: format!("{movie_title} ({language})"),
            language,
            language_code,
            download_url: full.to_string(),
            detail_url: movie_url.to_string(),
            score: None,
        });
    }
    Ok(hits)
}

// ── 下載與解壓縮 ──────────────────────────────────────────────

async fn download_bytes(
    client: &HttpClient,
    hit: &SubtitleHit,
    headers: &[(&str, &str)],
) -> Result<Vec<u8>, ProviderError> {
    if hit.download_url.trim().is_empty() {
        return Err(ProviderError::MissingDownloadUrl);
    }
    let url = parse_url(&hit.download_url)?;
    let downloaded = fetch_required(client, &url, headers).await?;
    if downloaded.bytes.is_empty() {
        return Err(ProviderError::EmptyDownload);
    }
    Ok(downloaded.bytes)
}

/// 把下載的 bytes 轉成文字字幕或原始 bytes。
///
/// 依序處理 gzip 與 ZIP 容器（最多兩層，例如 ZIP 內再 gzip）；
/// ZIP 內優先挑 `.srt`／`.vtt`／`.ass`／`.ssa` 成員。
pub fn payload_from_bytes(bytes: Vec<u8>) -> Result<SubtitlePayload, ProviderError> {
    let mut current = bytes;
    for _ in 0..2 {
        if current.starts_with(b"\x1f\x8b") {
            current = archive::gunzip(&current)?;
            continue;
        }
        if current.starts_with(b"PK\x03\x04") {
            match archive::unzip_first(&current, &[".srt", ".vtt", ".ass", ".ssa"])? {
                Some((_name, content)) => {
                    current = content;
                    continue;
                }
                None => return Ok(SubtitlePayload::Raw(current)),
            }
        }
        break;
    }
    Ok(decode_text_payload(current))
}

fn decode_text_payload(bytes: Vec<u8>) -> SubtitlePayload {
    let trimmed = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let Ok(text) = std::str::from_utf8(trimmed) else {
        return SubtitlePayload::Raw(bytes);
    };
    match detect_format(text) {
        Some(format) => SubtitlePayload::Text {
            format,
            text: text.to_owned(),
        },
        None => SubtitlePayload::Raw(bytes),
    }
}

fn detect_format(text: &str) -> Option<SubtitleFormat> {
    let head = text.trim_start();
    if head.starts_with("[Script Info]") || text.contains("[Events]") {
        return Some(SubtitleFormat::Ass);
    }
    if head.starts_with("WEBVTT") {
        return Some(SubtitleFormat::Vtt);
    }
    if text.contains("-->") {
        return Some(SubtitleFormat::Srt);
    }
    None
}

// ── 聚合 ─────────────────────────────────────────────────────

/// 單一 provider／單一查詢變體的失敗。
#[derive(Debug)]
pub struct ProviderFailure {
    pub provider: String,
    pub query: String,
    pub error: ProviderError,
}

/// 一次聚合搜尋的結果。
#[derive(Debug, Default)]
pub struct SearchReport {
    /// 去重、語言過濾、排序後的結果。
    pub hits: Vec<SubtitleHit>,
    /// 各 provider／查詢變體的失敗，與「查無結果」分開。
    pub failures: Vec<ProviderFailure>,
}

impl SearchReport {
    /// 沒有任何結果，但至少有一個失敗（不是「查無字幕」）。
    pub fn failed_without_results(&self) -> bool {
        self.hits.is_empty() && !self.failures.is_empty()
    }
}

/// 聚合搜尋用的型別抹除 future。
type SearchFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<SubtitleHit>, ProviderError>> + Send + 'a>>;

/// 影片番號的搜尋變體：`JUR-900` → `JUR-900`、`JUR900`、`JUR 900`。
pub fn generate_query_variants(query: &str) -> Vec<String> {
    let query = query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    let mut variants = vec![query.to_owned()];
    if let Some((prefix, number)) = split_video_code(query) {
        let prefix = prefix.to_ascii_uppercase();
        for variant in [
            format!("{prefix}-{number}"),
            format!("{prefix}{number}"),
            format!("{prefix} {number}"),
        ] {
            if !variants
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&variant))
            {
                variants.push(variant);
            }
        }
    }
    variants
}

/// 對照 `^([a-zA-Z]{2,6})[\-_ ]+(\d{3,5})$`。
fn split_video_code(query: &str) -> Option<(&str, &str)> {
    let bytes = query.as_bytes();
    let prefix_len = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_alphabetic())
        .count();
    if !(2..=6).contains(&prefix_len) {
        return None;
    }
    let mut index = prefix_len;
    let mut separators = 0;
    while index < bytes.len() && matches!(bytes[index], b'-' | b'_' | b' ') {
        index += 1;
        separators += 1;
    }
    if separators == 0 {
        return None;
    }
    let digits = query.get(index..)?;
    if !(3..=5).contains(&digits.len()) || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    query.get(..prefix_len).map(|prefix| (prefix, digits))
}

/// 對所有 provider 與查詢變體搜尋，去重、語言過濾、排序。
pub async fn search_all<P: Provider>(
    providers: &[P],
    query: &str,
    language: Option<&str>,
) -> SearchReport {
    let variants = generate_query_variants(query);
    if variants.is_empty() {
        return SearchReport::default();
    }

    let names: Vec<&'static str> = providers.iter().map(|provider| provider.name()).collect();
    let mut metadata = Vec::new();
    let mut futures: Vec<SearchFuture<'_>> = Vec::new();
    for (index, provider) in providers.iter().enumerate() {
        for variant in &variants {
            metadata.push((index, variant.clone()));
            futures.push(Box::pin(provider.search(variant, language)));
        }
    }

    let outcomes = join_all(futures).await;
    let mut report = SearchReport::default();
    let mut seen = HashSet::new();
    for ((index, variant), outcome) in metadata.into_iter().zip(outcomes) {
        match outcome {
            Ok(hits) => {
                for hit in hits {
                    if seen.insert(hit.dedupe_key()) {
                        report.hits.push(hit);
                    }
                }
            }
            Err(error) => report.failures.push(ProviderFailure {
                provider: names.get(index).copied().unwrap_or("unknown").to_owned(),
                query: variant,
                error,
            }),
        }
    }

    filter_by_language(&mut report.hits, language);
    sort_hits(&mut report.hits);
    report
}

/// 固定排序：provider、語言、評分（高到低）、標題、下載網址。
fn sort_hits(hits: &mut [SubtitleHit]) {
    hits.sort_by(|left, right| {
        left.provider
            .cmp(&right.provider)
            .then_with(|| left.language_code.cmp(&right.language_code))
            .then_with(|| {
                right
                    .score
                    .unwrap_or(f64::NEG_INFINITY)
                    .total_cmp(&left.score.unwrap_or(f64::NEG_INFINITY))
            })
            .then_with(|| left.title.cmp(&right.title))
            .then_with(|| left.download_url.cmp(&right.download_url))
    });
}

/// 同時輪詢多個 future 直到全部完成；輸出順序與輸入一致。
///
/// 這是不需要額外依賴的最小 join：所有 future 共用同一個 waker，
/// 任何一個有進展就全部重輪詢一次，適合少量 HTTP 請求。
async fn join_all<F: Future>(futures: Vec<F>) -> Vec<F::Output> {
    let mut slots: Vec<Option<Pin<Box<F>>>> = futures
        .into_iter()
        .map(|future| Some(Box::pin(future)))
        .collect();
    let mut done: Vec<(usize, F::Output)> = Vec::with_capacity(slots.len());
    let mut remaining = slots.len();
    poll_fn(move |context| {
        for (index, slot) in slots.iter_mut().enumerate() {
            let output = match slot.as_mut() {
                Some(future) => future.as_mut().poll(context),
                None => continue,
            };
            if let Poll::Ready(output) = output {
                *slot = None;
                done.push((index, output));
                remaining -= 1;
            }
        }
        if remaining == 0 {
            done.sort_by_key(|(index, _)| *index);
            Poll::Ready(done.drain(..).map(|(_, output)| output).collect())
        } else {
            Poll::Pending
        }
    })
    .await
}

// ── 內建 provider 集合 ──────────────────────────────────────

/// 內建 provider 的列舉，讓不同 provider 能放進同一個 `Vec`。
#[derive(Clone)]
pub enum BuiltinProvider {
    OpenSubtitles(OpenSubtitles),
    Podnapisi(Podnapisi),
    SubDl(SubDl),
    SubtitleCat(SubtitleCat),
    YtsSubtitles(YtsSubtitles),
}

impl Provider for BuiltinProvider {
    fn name(&self) -> &'static str {
        match self {
            Self::OpenSubtitles(provider) => provider.name(),
            Self::Podnapisi(provider) => provider.name(),
            Self::SubDl(provider) => provider.name(),
            Self::SubtitleCat(provider) => provider.name(),
            Self::YtsSubtitles(provider) => provider.name(),
        }
    }

    async fn search(
        &self,
        query: &str,
        language: Option<&str>,
    ) -> Result<Vec<SubtitleHit>, ProviderError> {
        match self {
            Self::OpenSubtitles(provider) => provider.search(query, language).await,
            Self::Podnapisi(provider) => provider.search(query, language).await,
            Self::SubDl(provider) => provider.search(query, language).await,
            Self::SubtitleCat(provider) => provider.search(query, language).await,
            Self::YtsSubtitles(provider) => provider.search(query, language).await,
        }
    }

    async fn download(&self, hit: &SubtitleHit) -> Result<SubtitlePayload, ProviderError> {
        match self {
            Self::OpenSubtitles(provider) => provider.download(hit).await,
            Self::Podnapisi(provider) => provider.download(hit).await,
            Self::SubDl(provider) => provider.download(hit).await,
            Self::SubtitleCat(provider) => provider.download(hit).await,
            Self::YtsSubtitles(provider) => provider.download(hit).await,
        }
    }
}

/// 原版 `_DEFAULT_PROVIDERS` 的順序：SubtitleCat、YTS、OpenSubtitles、SubDL、Podnapisi。
pub fn default_providers(client: HttpClient) -> Vec<BuiltinProvider> {
    vec![
        BuiltinProvider::SubtitleCat(SubtitleCat::new(client.clone())),
        BuiltinProvider::YtsSubtitles(YtsSubtitles::new(client.clone())),
        BuiltinProvider::OpenSubtitles(OpenSubtitles::new(client.clone())),
        BuiltinProvider::SubDl(SubDl::new(client.clone())),
        BuiltinProvider::Podnapisi(Podnapisi::new(client)),
    ]
}

/// 依名稱找 provider（不分大小寫）。
pub fn find_provider<'a, P: Provider>(providers: &'a [P], name: &str) -> Option<&'a P> {
    providers
        .iter()
        .find(|provider| provider.name().eq_ignore_ascii_case(name))
}

// ── 壓縮 ─────────────────────────────────────────────────────

/// 極簡 DEFLATE／GZIP／ZIP 讀取（只用標準函式庫）。
///
/// 本 crate 的相依清單沒有 flate2／zip，而線上字幕常常是 gzip 或 ZIP 包裝，
/// 所以自己實作 RFC 1951 的解壓（只需要解，不需要壓）。
mod archive {
    use std::fmt;

    /// 解壓縮輸出的上限，避免壓縮炸彈吃光記憶體。
    pub const MAX_OUTPUT: usize = 64 * 1024 * 1024;

    /// 壓縮資料的錯誤。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ArchiveError {
        /// 資料提前結束。
        UnexpectedEnd,
        /// DEFLATE 區塊型別無效。
        InvalidBlockType,
        /// DEFLATE Huffman 表無效。
        InvalidHuffman,
        /// DEFLATE 長度符號無效。
        InvalidLengthSymbol,
        /// DEFLATE 距離無效。
        InvalidDistance,
        /// DEFLATE 未壓縮區塊的長度檢查不符。
        StoredLengthMismatch,
        /// 不支援的壓縮方法。
        UnsupportedCompression(u16),
        /// 不是 gzip 格式。
        NotGzip,
        /// 不是 ZIP 格式。
        NotZip,
        /// ZIP 結構毀損。
        CorruptZip,
        /// 不支援 ZIP64。
        Zip64Unsupported,
        /// ZIP 成員已加密。
        EncryptedZip,
        /// 解壓縮結果超過上限。
        OutputTooLarge,
    }

    impl fmt::Display for ArchiveError {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::UnexpectedEnd => write!(formatter, "壓縮資料提前結束"),
                Self::InvalidBlockType => write!(formatter, "DEFLATE 區塊型別無效"),
                Self::InvalidHuffman => write!(formatter, "DEFLATE Huffman 表無效"),
                Self::InvalidLengthSymbol => write!(formatter, "DEFLATE 長度符號無效"),
                Self::InvalidDistance => write!(formatter, "DEFLATE 距離無效"),
                Self::StoredLengthMismatch => write!(formatter, "DEFLATE 未壓縮區塊長度不符"),
                Self::UnsupportedCompression(method) => {
                    write!(formatter, "不支援的壓縮方法 {method}")
                }
                Self::NotGzip => write!(formatter, "不是 gzip 格式"),
                Self::NotZip => write!(formatter, "不是 ZIP 格式"),
                Self::CorruptZip => write!(formatter, "ZIP 結構毀損"),
                Self::Zip64Unsupported => write!(formatter, "不支援 ZIP64"),
                Self::EncryptedZip => write!(formatter, "ZIP 成員已加密"),
                Self::OutputTooLarge => write!(formatter, "解壓縮結果超過上限"),
            }
        }
    }

    impl std::error::Error for ArchiveError {}

    // ── 位元讀取 ──

    struct BitReader<'a> {
        data: &'a [u8],
        position: usize,
        buffer: u32,
        bits: u32,
    }

    impl<'a> BitReader<'a> {
        fn new(data: &'a [u8]) -> Self {
            Self {
                data,
                position: 0,
                buffer: 0,
                bits: 0,
            }
        }

        fn read_bit(&mut self) -> Result<u32, ArchiveError> {
            if self.bits == 0 {
                let byte = *self
                    .data
                    .get(self.position)
                    .ok_or(ArchiveError::UnexpectedEnd)?;
                self.position += 1;
                self.buffer = u32::from(byte);
                self.bits = 8;
            }
            let bit = self.buffer & 1;
            self.buffer >>= 1;
            self.bits -= 1;
            Ok(bit)
        }

        fn read_bits(&mut self, count: u32) -> Result<u32, ArchiveError> {
            let mut value = 0;
            for index in 0..count {
                value |= self.read_bit()? << index;
            }
            Ok(value)
        }

        /// 丟掉目前位元組剩下的位元（DEFLATE 未壓縮區塊用）。
        fn align_to_byte(&mut self) {
            self.buffer = 0;
            self.bits = 0;
        }

        fn read_byte(&mut self) -> Result<u8, ArchiveError> {
            let byte = *self
                .data
                .get(self.position)
                .ok_or(ArchiveError::UnexpectedEnd)?;
            self.position += 1;
            Ok(byte)
        }

        fn read_u16_le(&mut self) -> Result<u16, ArchiveError> {
            let low = u16::from(self.read_byte()?);
            let high = u16::from(self.read_byte()?);
            Ok(low | (high << 8))
        }
    }

    // ── 霍夫曼表 ──

    const MAX_HUFFMAN_BITS: usize = 15;

    struct Huffman {
        counts: [u16; MAX_HUFFMAN_BITS + 1],
        symbols: Vec<u16>,
    }

    impl Huffman {
        fn new(lengths: &[u8]) -> Result<Self, ArchiveError> {
            let mut counts = [0u16; MAX_HUFFMAN_BITS + 1];
            for &length in lengths {
                let index = usize::from(length);
                if index > MAX_HUFFMAN_BITS {
                    return Err(ArchiveError::InvalidHuffman);
                }
                counts[index] += 1;
            }
            counts[0] = 0;

            // 只拒絕超額的表；不完整的表在 DEFLATE 裡合法。
            let mut left: i32 = 1;
            for count in counts.iter().skip(1) {
                left <<= 1;
                left -= i32::from(*count);
                if left < 0 {
                    return Err(ArchiveError::InvalidHuffman);
                }
            }

            let mut offsets = [0u16; MAX_HUFFMAN_BITS + 1];
            let mut total = 0u16;
            for length in 1..=MAX_HUFFMAN_BITS {
                offsets[length] = total;
                total += counts[length];
            }
            let mut symbols = vec![0u16; usize::from(total)];
            for (symbol, &length) in lengths.iter().enumerate() {
                let index = usize::from(length);
                if index != 0 {
                    let offset = usize::from(offsets[index]);
                    let slot = symbols
                        .get_mut(offset)
                        .ok_or(ArchiveError::InvalidHuffman)?;
                    *slot = u16::try_from(symbol).map_err(|_| ArchiveError::InvalidHuffman)?;
                    offsets[index] += 1;
                }
            }
            Ok(Self { counts, symbols })
        }

        fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, ArchiveError> {
            let mut code: i32 = 0;
            let mut first: i32 = 0;
            let mut index: i32 = 0;
            for length in 1..=MAX_HUFFMAN_BITS {
                code |= reader.read_bit()? as i32;
                let count = i32::from(self.counts[length]);
                if code - first < count {
                    let position = index + (code - first);
                    return self
                        .symbols
                        .get(position as usize)
                        .copied()
                        .ok_or(ArchiveError::InvalidHuffman);
                }
                index += count;
                first = (first + count) << 1;
                code <<= 1;
            }
            Err(ArchiveError::InvalidHuffman)
        }
    }

    // ── DEFLATE ──

    const LENGTH_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LENGTH_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DISTANCE_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DISTANCE_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];

    fn fixed_literal_table() -> Result<Huffman, ArchiveError> {
        let mut lengths = [0u8; 288];
        for (symbol, length) in lengths.iter_mut().enumerate() {
            *length = match symbol {
                0..=143 => 8,
                144..=255 => 9,
                256..=279 => 7,
                _ => 8,
            };
        }
        Huffman::new(&lengths)
    }

    fn fixed_distance_table() -> Result<Huffman, ArchiveError> {
        Huffman::new(&[5u8; 32])
    }

    /// 解 RFC 1951 DEFLATE。
    pub fn inflate(data: &[u8]) -> Result<Vec<u8>, ArchiveError> {
        let mut reader = BitReader::new(data);
        let mut output = Vec::new();
        loop {
            let final_block = reader.read_bit()? == 1;
            match reader.read_bits(2)? {
                0 => inflate_stored(&mut reader, &mut output)?,
                1 => {
                    let literal = fixed_literal_table()?;
                    let distance = fixed_distance_table()?;
                    inflate_codes(&mut reader, &mut output, &literal, &distance)?;
                }
                2 => {
                    let (literal, distance) = dynamic_tables(&mut reader)?;
                    inflate_codes(&mut reader, &mut output, &literal, &distance)?;
                }
                _ => return Err(ArchiveError::InvalidBlockType),
            }
            if final_block {
                return Ok(output);
            }
        }
    }

    fn inflate_stored(
        reader: &mut BitReader<'_>,
        output: &mut Vec<u8>,
    ) -> Result<(), ArchiveError> {
        reader.align_to_byte();
        let length = reader.read_u16_le()?;
        let complement = reader.read_u16_le()?;
        if length != !complement {
            return Err(ArchiveError::StoredLengthMismatch);
        }
        for _ in 0..length {
            output.push(reader.read_byte()?);
        }
        Ok(())
    }

    fn inflate_codes(
        reader: &mut BitReader<'_>,
        output: &mut Vec<u8>,
        literal: &Huffman,
        distance: &Huffman,
    ) -> Result<(), ArchiveError> {
        loop {
            let symbol = literal.decode(reader)?;
            match symbol {
                0..=255 => {
                    if output.len() >= MAX_OUTPUT {
                        return Err(ArchiveError::OutputTooLarge);
                    }
                    output
                        .push(u8::try_from(symbol).map_err(|_| ArchiveError::InvalidLengthSymbol)?);
                }
                256 => return Ok(()),
                257..=285 => {
                    let index = usize::from(symbol - 257);
                    let length_base = *LENGTH_BASE
                        .get(index)
                        .ok_or(ArchiveError::InvalidLengthSymbol)?;
                    let length_extra = *LENGTH_EXTRA
                        .get(index)
                        .ok_or(ArchiveError::InvalidLengthSymbol)?;
                    let length = usize::from(length_base)
                        + reader.read_bits(u32::from(length_extra))? as usize;

                    let distance_symbol = usize::from(distance.decode(reader)?);
                    let distance_base = *DISTANCE_BASE
                        .get(distance_symbol)
                        .ok_or(ArchiveError::InvalidDistance)?;
                    let distance_extra = *DISTANCE_EXTRA
                        .get(distance_symbol)
                        .ok_or(ArchiveError::InvalidDistance)?;
                    let back = usize::from(distance_base)
                        + reader.read_bits(u32::from(distance_extra))? as usize;
                    if back == 0 || back > output.len() {
                        return Err(ArchiveError::InvalidDistance);
                    }
                    if output.len().saturating_add(length) > MAX_OUTPUT {
                        return Err(ArchiveError::OutputTooLarge);
                    }
                    // LZ77 複製允許重疊：逐 byte 往前抓，距離會自然重複。
                    let start = output.len() - back;
                    for offset in 0..length {
                        let byte = output[start + offset];
                        output.push(byte);
                    }
                }
                _ => return Err(ArchiveError::InvalidLengthSymbol),
            }
        }
    }

    fn dynamic_tables(reader: &mut BitReader<'_>) -> Result<(Huffman, Huffman), ArchiveError> {
        let literal_count = reader.read_bits(5)? as usize + 257;
        let distance_count = reader.read_bits(5)? as usize + 1;
        let code_length_count = reader.read_bits(4)? as usize + 4;
        if literal_count > 286 || distance_count > 30 {
            return Err(ArchiveError::InvalidHuffman);
        }

        // 程式碼長度表的傳輸順序（RFC 1951 3.2.7）。
        const ORDER: [usize; 19] = [
            16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
        ];
        let mut code_lengths = [0u8; 19];
        for &index in ORDER.iter().take(code_length_count) {
            if let Some(slot) = code_lengths.get_mut(index) {
                *slot = reader.read_bits(3)? as u8;
            }
        }
        let code_length_table = Huffman::new(&code_lengths)?;

        let total = literal_count + distance_count;
        let mut lengths = vec![0u8; total];
        let mut index = 0;
        while index < total {
            let symbol = code_length_table.decode(reader)?;
            match symbol {
                0..=15 => {
                    if let Some(slot) = lengths.get_mut(index) {
                        *slot = u8::try_from(symbol).map_err(|_| ArchiveError::InvalidHuffman)?;
                    }
                    index += 1;
                }
                16 => {
                    if index == 0 {
                        return Err(ArchiveError::InvalidHuffman);
                    }
                    let previous = *lengths.get(index - 1).ok_or(ArchiveError::InvalidHuffman)?;
                    let repeat = 3 + reader.read_bits(2)? as usize;
                    for _ in 0..repeat {
                        if let Some(slot) = lengths.get_mut(index) {
                            *slot = previous;
                        }
                        index += 1;
                    }
                }
                17 => index += 3 + reader.read_bits(3)? as usize,
                18 => index += 11 + reader.read_bits(7)? as usize,
                _ => return Err(ArchiveError::InvalidHuffman),
            }
            if index > total {
                return Err(ArchiveError::InvalidHuffman);
            }
        }

        let literal = Huffman::new(&lengths[..literal_count])?;
        let distance = Huffman::new(&lengths[literal_count..])?;
        Ok((literal, distance))
    }

    // ── GZIP ──

    /// 解 gzip（RFC 1952）：跳過標頭與可選欄位，主體交給 [`inflate`]。
    pub fn gunzip(data: &[u8]) -> Result<Vec<u8>, ArchiveError> {
        if data.len() < 18 || !data.starts_with(b"\x1f\x8b") {
            return Err(ArchiveError::NotGzip);
        }
        let method = u16::from(*data.get(2).ok_or(ArchiveError::UnexpectedEnd)?);
        if method != 8 {
            return Err(ArchiveError::UnsupportedCompression(method));
        }
        let flags = *data.get(3).ok_or(ArchiveError::UnexpectedEnd)?;
        let mut offset = 10;
        if flags & 0x04 != 0 {
            // FEXTRA：2 bytes 長度 + 內容
            let extra_length = read_u16(data, offset)? as usize;
            offset = offset
                .checked_add(2)
                .and_then(|offset| offset.checked_add(extra_length))
                .ok_or(ArchiveError::UnexpectedEnd)?;
        }
        if flags & 0x08 != 0 {
            // FNAME：以 NUL 結尾
            offset = skip_zero_terminated(data, offset)?;
        }
        if flags & 0x10 != 0 {
            // FCOMMENT：以 NUL 結尾
            offset = skip_zero_terminated(data, offset)?;
        }
        if flags & 0x02 != 0 {
            // FHCRC
            offset = offset.checked_add(2).ok_or(ArchiveError::UnexpectedEnd)?;
        }
        let body = data.get(offset..).ok_or(ArchiveError::UnexpectedEnd)?;
        inflate(body)
    }

    fn skip_zero_terminated(data: &[u8], mut offset: usize) -> Result<usize, ArchiveError> {
        while let Some(byte) = data.get(offset) {
            offset += 1;
            if *byte == 0 {
                return Ok(offset);
            }
        }
        Err(ArchiveError::UnexpectedEnd)
    }

    // ── ZIP ──

    /// 從 ZIP 取出第一個合適的成員：優先 `preferred_extensions`，
    /// 否則第一個不是目錄的檔案。找不到成員時回 `None`。
    pub fn unzip_first(
        data: &[u8],
        preferred_extensions: &[&str],
    ) -> Result<Option<(String, Vec<u8>)>, ArchiveError> {
        let (entries, mut offset) = find_central_directory(data)?;
        let suffixes: Vec<String> = preferred_extensions
            .iter()
            .map(|extension| {
                format!(
                    ".{}",
                    extension.trim_start_matches('.').to_ascii_lowercase()
                )
            })
            .collect();

        let mut preferred = None;
        let mut fallback = None;
        for _ in 0..entries {
            if read_u32(data, offset)? != 0x0201_4b50 {
                return Err(ArchiveError::CorruptZip);
            }
            let flags = read_u16(data, offset + 8)?;
            let method = read_u16(data, offset + 10)?;
            let compressed_size = read_u32(data, offset + 20)?;
            let name_length = read_u16(data, offset + 28)? as usize;
            let extra_length = read_u16(data, offset + 30)? as usize;
            let comment_length = read_u16(data, offset + 32)? as usize;
            let local_offset = read_u32(data, offset + 42)?;

            let name_bytes = data
                .get(offset + 46..offset + 46 + name_length)
                .ok_or(ArchiveError::UnexpectedEnd)?;
            let name = String::from_utf8_lossy(name_bytes).into_owned();
            offset += 46 + name_length + extra_length + comment_length;

            if compressed_size == u32::MAX || local_offset == u32::MAX {
                return Err(ArchiveError::Zip64Unsupported);
            }
            let entry = (
                name.clone(),
                method,
                local_offset as usize,
                compressed_size as usize,
                flags & 1 != 0,
            );
            let lower = name.to_ascii_lowercase();
            if !name.ends_with('/') {
                if fallback.is_none() {
                    fallback = Some(entry.clone());
                }
                if preferred.is_none() && suffixes.iter().any(|suffix| lower.ends_with(suffix)) {
                    preferred = Some(entry);
                }
            }
        }

        let Some((name, method, local_offset, compressed_size, encrypted)) = preferred.or(fallback)
        else {
            return Ok(None);
        };
        if encrypted {
            return Err(ArchiveError::EncryptedZip);
        }
        if read_u32(data, local_offset)? != 0x0403_4b50 {
            return Err(ArchiveError::CorruptZip);
        }
        let local_name_length = read_u16(data, local_offset + 26)? as usize;
        let local_extra_length = read_u16(data, local_offset + 28)? as usize;
        let start = local_offset
            .checked_add(30)
            .and_then(|offset| offset.checked_add(local_name_length))
            .and_then(|offset| offset.checked_add(local_extra_length))
            .ok_or(ArchiveError::UnexpectedEnd)?;
        let end = start
            .checked_add(compressed_size)
            .ok_or(ArchiveError::UnexpectedEnd)?;
        let compressed = data.get(start..end).ok_or(ArchiveError::UnexpectedEnd)?;
        let content = match method {
            0 => compressed.to_vec(),
            8 => inflate(compressed)?,
            other => return Err(ArchiveError::UnsupportedCompression(other)),
        };
        Ok(Some((name, content)))
    }

    /// 找到 EOCD（中央目錄結尾），回傳（項目數, 中央目錄偏移）。
    fn find_central_directory(data: &[u8]) -> Result<(usize, usize), ArchiveError> {
        if data.len() < 22 {
            return Err(ArchiveError::NotZip);
        }
        // 註解最多 65535 bytes，所以 EOCD 一定在最後 22 + 65535 bytes 內。
        let lowest = data.len().saturating_sub(22 + 65535);
        let mut position = data.len() - 22;
        loop {
            if data
                .get(position..)
                .is_some_and(|rest| rest.starts_with(b"PK\x05\x06"))
            {
                let comment_length = read_u16(data, position + 20)? as usize;
                if position + 22 + comment_length <= data.len() {
                    let entries = read_u16(data, position + 10)? as usize;
                    let offset = read_u32(data, position + 16)? as usize;
                    if entries == usize::from(u16::MAX) || offset == u32::MAX as usize {
                        return Err(ArchiveError::Zip64Unsupported);
                    }
                    return Ok((entries, offset));
                }
            }
            if position == lowest {
                break;
            }
            position -= 1;
        }
        Err(ArchiveError::NotZip)
    }

    fn read_u16(data: &[u8], offset: usize) -> Result<u16, ArchiveError> {
        let bytes: [u8; 2] = data
            .get(offset..offset + 2)
            .and_then(|slice| slice.try_into().ok())
            .ok_or(ArchiveError::UnexpectedEnd)?;
        Ok(u16::from_le_bytes(bytes))
    }

    fn read_u32(data: &[u8], offset: usize) -> Result<u32, ArchiveError> {
        let bytes: [u8; 4] = data
            .get(offset..offset + 4)
            .and_then(|slice| slice.try_into().ok())
            .ok_or(ArchiveError::UnexpectedEnd)?;
        Ok(u32::from_le_bytes(bytes))
    }
}

// ── 測試 ─────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use std::task::Context;

    use super::*;

    // ── 測試資料 ──

    const SHORT_TEXT: &str = "1\r\n00:00:01,000 --> 00:00:02,000\r\nHello, subtitle!\r\n";

    /// `SHORT_TEXT` 的 raw DEFLATE。
    const SHORT_DEFLATE: [u8; 44] = [
        0x33, 0xe4, 0xe5, 0x32, 0x30, 0xb0, 0x02, 0x21, 0x43, 0x1d, 0x03, 0x03, 0x03, 0x05, 0x5d,
        0x5d, 0x3b, 0x05, 0xa8, 0x80, 0x11, 0x48, 0x80, 0x97, 0xcb, 0x23, 0x35, 0x27, 0x27, 0x5f,
        0x47, 0xa1, 0xb8, 0x34, 0xa9, 0x24, 0xb3, 0x24, 0x27, 0x55, 0x91, 0x97, 0x0b, 0x00,
    ];

    /// `SHORT_TEXT` 的 gzip。
    const SHORT_GZIP: [u8; 62] = [
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0a, 0x33, 0xe4, 0xe5, 0x32, 0x30,
        0xb0, 0x02, 0x21, 0x43, 0x1d, 0x03, 0x03, 0x03, 0x05, 0x5d, 0x5d, 0x3b, 0x05, 0xa8, 0x80,
        0x11, 0x48, 0x80, 0x97, 0xcb, 0x23, 0x35, 0x27, 0x27, 0x5f, 0x47, 0xa1, 0xb8, 0x34, 0xa9,
        0x24, 0xb3, 0x24, 0x27, 0x55, 0x91, 0x97, 0x0b, 0x00, 0x0c, 0xc5, 0xbf, 0x52, 0x34, 0x00,
        0x00, 0x00,
    ];

    /// `dynamic_text()` 的 raw DEFLATE（動態霍夫曼表）。
    const DYNAMIC_DEFLATE: [u8; 255] = [
        0x5d, 0x91, 0x5b, 0x6e, 0xc4, 0x20, 0x0c, 0x45, 0xff, 0x23, 0x65, 0x0f, 0x5e, 0xc0, 0x8c,
        0x04, 0x79, 0xa7, 0x1f, 0xdd, 0x0b, 0x1d, 0x3c, 0xa9, 0x5b, 0x62, 0xa2, 0x40, 0xd4, 0xed,
        0x57, 0x94, 0xc7, 0x54, 0x48, 0x88, 0x0f, 0xe4, 0x73, 0x6c, 0x5f, 0x64, 0xdb, 0x08, 0xf1,
        0xf6, 0x77, 0x6e, 0x42, 0x08, 0xb8, 0xdf, 0xdf, 0x21, 0x3d, 0xc8, 0xdb, 0x28, 0x44, 0xdb,
        0xb8, 0xeb, 0xc3, 0x93, 0x37, 0x08, 0x78, 0x90, 0xb3, 0x1a, 0x41, 0x93, 0x32, 0x76, 0xbb,
        0x10, 0x44, 0xdb, 0xb4, 0x4d, 0x57, 0x04, 0xb2, 0x16, 0x74, 0x51, 0x60, 0x14, 0x6f, 0x97,
        0xda, 0x10, 0xfc, 0xa9, 0x34, 0x79, 0xb2, 0xac, 0x0c, 0x38, 0x7c, 0x58, 0xd6, 0x20, 0x83,
        0xa2, 0x2f, 0x8a, 0xae, 0x56, 0xf4, 0x51, 0xa1, 0xed, 0x0f, 0x1b, 0xab, 0x34, 0x3c, 0xed,
        0xb9, 0x2b, 0x0f, 0x8e, 0xf6, 0xc3, 0xd0, 0x93, 0x50, 0x43, 0x17, 0x0c, 0x43, 0x31, 0xf4,
        0xb5, 0x61, 0x88, 0x86, 0x3c, 0xbc, 0x7b, 0x20, 0xe7, 0xbb, 0x0f, 0xe8, 0x58, 0xd0, 0xa1,
        0x46, 0xc7, 0x14, 0x40, 0x44, 0x5e, 0x2d, 0xd3, 0x10, 0x43, 0xc0, 0xa7, 0x82, 0x8f, 0x35,
        0x3e, 0xa5, 0xd9, 0x73, 0x5c, 0x69, 0xe5, 0xff, 0x29, 0x8c, 0x41, 0x31, 0x17, 0xc5, 0x54,
        0x2b, 0xe6, 0xa8, 0xf0, 0xb4, 0x13, 0x6f, 0xaf, 0xe0, 0xf3, 0x32, 0x53, 0xc0, 0x97, 0x82,
        0xcf, 0x35, 0xbe, 0xa4, 0xdd, 0xf9, 0x11, 0xaa, 0xbf, 0xed, 0x89, 0x8a, 0xe1, 0x44, 0x77,
        0x19, 0x0f, 0x73, 0x60, 0xd7, 0xc2, 0x2e, 0x35, 0xbb, 0x46, 0xf6, 0x4b, 0x1d, 0x8a, 0xd1,
        0x21, 0xec, 0xc4, 0x97, 0x47, 0x40, 0xde, 0x0c, 0xb9, 0x4f, 0x58, 0x02, 0x2e, 0x45, 0xe1,
        0xd7, 0x8a, 0x97, 0x22, 0xf7, 0x8e, 0xf5, 0x79, 0x85, 0xfc, 0x91, 0x6b, 0xe0, 0x7f, 0x01,
    ];

    /// 產生 `DYNAMIC_DEFLATE` 對應的原文（10 行）。
    fn dynamic_text() -> String {
        const WORDS: [&str; 20] = [
            "subtitle",
            "language",
            "download",
            "episode",
            "scene",
            "dialogue",
            "timing",
            "encode",
            "japanese",
            "english",
            "traditional",
            "simplified",
            "korean",
            "archive",
            "provider",
            "search",
            "result",
            "format",
            "second",
            "minute",
        ];
        let mut text = String::new();
        for index in 0..10usize {
            let first = WORDS[index % WORDS.len()];
            let second = WORDS[(index * 7 + 3) % WORDS.len()];
            let third = WORDS[(index * 13 + 5) % WORDS.len()];
            text.push_str(&format!(
                "{}\r\n00:00:{:02},000 --> 00:00:{:02},500\r\n{} {} {} {}\r\n\r\n",
                index + 1,
                index % 60,
                (index + 1) % 60,
                first,
                second,
                third,
                index
            ));
        }
        text
    }

    fn hit(provider: &str, language_code: &str, title: &str, download_url: &str) -> SubtitleHit {
        SubtitleHit::new(
            provider,
            title,
            lang_display_name(language_code).unwrap_or(language_code),
            language_code,
            download_url,
        )
    }

    /// 組一個最小 ZIP（method 0 = stored、8 = deflate；CRC 不驗證所以填 0）。
    fn zip_bytes(members: &[(&str, u16, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for &(name, method, payload) in members {
            let local_offset = out.len() as u32;
            let name_bytes = name.as_bytes();
            let size = payload.len() as u32;
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(payload);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&size.to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let central_offset = out.len() as u32;
        let central_size = central.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(members.len() as u16).to_le_bytes());
        out.extend_from_slice(&(members.len() as u16).to_le_bytes());
        out.extend_from_slice(&central_size.to_le_bytes());
        out.extend_from_slice(&central_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    // ── 語言 ──

    #[test]
    fn normalizes_language_aliases() {
        assert_eq!(normalize_lang_code("English"), "en");
        assert_eq!(normalize_lang_code("JP"), "ja");
        assert_eq!(normalize_lang_code("Traditional Chinese"), "zh-TW");
        assert_eq!(normalize_lang_code("ZH-CN"), "zh-CN");
        assert_eq!(normalize_lang_code("Korean"), "ko");
        assert_eq!(normalize_lang_code(""), "unknown");
        assert_eq!(normalize_lang_code("Klingon"), "klingon");
    }

    #[test]
    fn displays_known_languages() {
        assert_eq!(
            lang_display_name("zh-TW"),
            Some("繁體中文 (Traditional Chinese)")
        );
        assert_eq!(lang_display_name("xx"), None);
        assert_eq!(capitalize("ENGLISH"), "English");
    }

    #[test]
    fn filters_hits_by_language() {
        let mut hits = vec![
            hit("P", "ja", "a", "https://x/1"),
            hit("P", "en", "b", "https://x/2"),
        ];
        filter_by_language(&mut hits, Some("Japanese"));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].language_code, "ja");

        filter_by_language(&mut hits, Some("all"));
        assert_eq!(hits.len(), 1);
    }

    // ── 查詢變體 ──

    #[test]
    fn expands_video_code_variants() {
        assert_eq!(
            generate_query_variants("JUR-900"),
            vec!["JUR-900", "JUR900", "JUR 900"]
        );
        assert_eq!(
            generate_query_variants("jur_900"),
            vec!["jur_900", "JUR-900", "JUR900", "JUR 900"]
        );
        assert_eq!(generate_query_variants("plain title"), vec!["plain title"]);
        assert!(generate_query_variants("  ").is_empty());
    }

    #[test]
    fn percent_encodes_query_components() {
        assert_eq!(quote_component("JUR-900"), "JUR-900");
        assert_eq!(quote_component("JUR 900"), "JUR%20900");
        assert_eq!(quote_component("a/b&c"), "a%2Fb%26c");
        assert_eq!(quote_component("字幕"), "%E5%AD%97%E5%B9%95");
    }

    // ── HTTP 分類 ──

    #[test]
    fn treats_404_as_no_results() {
        let outcome: Result<Option<()>, ProviderError> = fetch_outcome(Err(HttpError::Status(404)));
        assert!(matches!(outcome, Ok(None)));
    }

    #[test]
    fn keeps_server_errors() {
        let outcome: Result<Option<()>, ProviderError> = fetch_outcome(Err(HttpError::Status(500)));
        assert!(matches!(
            outcome,
            Err(ProviderError::Http(HttpError::Status(500)))
        ));
    }

    // ── OpenSubtitles ──

    #[test]
    fn builds_opensubtitles_search_url() {
        assert_eq!(
            OpenSubtitles::search_url("JUR-900").unwrap().as_str(),
            "https://rest.opensubtitles.org/search/query-JUR-900"
        );
        assert_eq!(
            OpenSubtitles::search_url("JUR 900").unwrap().as_str(),
            "https://rest.opensubtitles.org/search/query-JUR%20900"
        );
    }

    #[test]
    fn parses_opensubtitles_json() {
        let json = r#"[
            {"SubFileName":"JUR-900.en.srt","SubLanguageID":"eng",
             "SubDownloadLink":"https://example.test/1.gz","SubtitlesLink":"https://example.test/d/1","SubRating":"8.5"},
            {"MovieTitle":"JUR-900","ISO639":"ja","ZipDownloadLink":"https://example.test/2.zip"},
            {"SubFileName":"no-link.srt","SubLanguageID":"en"}
        ]"#;
        let hits = parse_opensubtitles_json(json, "JUR-900").unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "JUR-900.en.srt (English)");
        assert_eq!(hits[0].language_code, "en");
        assert_eq!(hits[0].download_url, "https://example.test/1.gz");
        assert_eq!(hits[0].detail_url, "https://example.test/d/1");
        assert_eq!(hits[0].score, Some(8.5));
        assert_eq!(hits[1].title, "JUR-900 (Japanese)");
        assert_eq!(hits[1].language_code, "ja");
    }

    #[test]
    fn limits_opensubtitles_json_to_ten() {
        let items: Vec<String> = (0..12)
            .map(|index| {
                format!(
                    r#"{{"SubFileName":"s{index}.srt","SubLanguageID":"en","SubDownloadLink":"https://example.test/{index}.gz"}}"#
                )
            })
            .collect();
        let json = format!("[{}]", items.join(","));
        assert_eq!(parse_opensubtitles_json(&json, "q").unwrap().len(), 10);
    }

    #[test]
    fn rejects_non_array_opensubtitles_json() {
        assert!(matches!(
            parse_opensubtitles_json("{}", "q"),
            Err(ProviderError::InvalidResponse { .. })
        ));
        assert!(matches!(
            parse_opensubtitles_json("not json", "q"),
            Err(ProviderError::InvalidResponse { .. })
        ));
    }

    // ── Podnapisi ──

    #[test]
    fn builds_podnapisi_search_url() {
        assert_eq!(
            Podnapisi::search_url("JUR 900").unwrap().as_str(),
            "https://www.podnapisi.net/subtitles/search/?keywords=JUR%20900"
        );
    }

    #[test]
    fn parses_podnapisi_html() {
        let html = r#"
            <a href="/subtitles/en-movie-title-2025/abc1">Movie Title</a>
            <a href="/subtitles/ja-another/xyz2">Another</a>
            <a href="/subtitles/en-movie-title-2025/abc1">Movie Title</a>
            <a href="/subtitles/search/en/abc">Search page</a>
            <a href="/user/profile">User</a>
            <a href="/subtitles/en-detail-only/def3">download</a>
        "#;
        let base = parse_url(Podnapisi::BASE_URL).unwrap();
        let hits = parse_podnapisi_html(html, &base).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "Movie Title (English)");
        assert_eq!(
            hits[0].download_url,
            "https://www.podnapisi.net/subtitles/en-movie-title-2025/abc1/download"
        );
        assert_eq!(hits[1].language_code, "ja");
    }

    // ── SubDL ──

    #[test]
    fn parses_subdl_search_and_detail() {
        let search_html = r#"
            <a href="/subtitle/sd123/en-title">One</a>
            <a href="/subtitle/sd123/en-title">One again</a>
            <a href="/search?query=x">Search</a>
        "#;
        let base = parse_url(SubDl::BASE_URL).unwrap();
        let links = parse_subdl_search_page(search_html, &base).unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(
            links[0].as_str(),
            "https://subdl.com/subtitle/sd123/en-title"
        );

        let detail_html = r#"
            <h1 class="title">Movie  Title</h1>
            <a href="/dl/sd123/en">EN</a>
            <a href="/dl/sd123/en">EN again</a>
            <a href="/subtitle/download/sd123/ja">JA</a>
        "#;
        let hits = parse_subdl_detail_page(detail_html, &links[0], "query").unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "Movie  Title (English)");
        assert_eq!(hits[0].download_url, "https://subdl.com/dl/sd123/en");
        assert_eq!(hits[1].language_code, "ja");
    }

    // ── SubtitleCat ──

    #[test]
    fn parses_subtitlecat_detail_blocks() {
        let html = r#"
            <div class="sub-single">
                <span>English</span>
                <a href="/subs/1634/JUR-792-en.srt">Download</a>
            </div>
            <!-- ./Sub single -->
            <div class="sub-single">
                <span>Japanese</span>
                <a href="/subs/1634/JUR-792-ja.srt">Download</a>
            </div>
            <!-- ./Sub single -->
            <div class="sub-single">
                <span>Download</span>
                <a href="/subs/1634/JUR-792-x.srt">Download</a>
            </div>
            <!-- ./Sub single -->
        "#;
        let base = parse_url(SubtitleCat::BASE_URL).unwrap();
        let detail = join_url(&base, "/subs/1634/JUR-792.html").unwrap();
        let hits = parse_subtitlecat_detail_page(html, &detail, "JUR-792", &base).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].language_code, "en");
        assert_eq!(
            hits[0].download_url,
            "https://www.subtitlecat.com/subs/1634/JUR-792-en.srt"
        );
        assert_eq!(hits[1].language_code, "ja");
        assert_eq!(hits[1].detail_url, detail.as_str());
    }

    #[test]
    fn parses_subtitlecat_search_page() {
        let html = r#"
            <a href="subs/1634/JUR-792.html">JUR-792</a>
            <a href="subs/1634/JUR-792.html">JUR-792 again</a>
            <a href="subs/1635/ABC-1.html">ABC-1</a>
        "#;
        let base = parse_url(SubtitleCat::BASE_URL).unwrap();
        let pages = parse_subtitlecat_search_page(html, &base).unwrap();
        assert_eq!(pages.len(), 2);
        assert_eq!(
            pages[0].0.as_str(),
            "https://www.subtitlecat.com/subs/1634/JUR-792.html"
        );
        assert_eq!(pages[0].1, "JUR-792");
    }

    // ── YTS ──

    #[test]
    fn parses_yts_movie_page() {
        let html = r#"
            <h1>Movie Title</h1>
            <a href="/subtitles/avatar-2025-english-yify-2128771">English</a>
            <a href="/subtitles/avatar-2025-japanese-yify-2128772">Japanese</a>
            <a href="/subtitles/avatar-2025-english-yify-2128771">English again</a>
        "#;
        let base = parse_url(YtsSubtitles::BASE_URL).unwrap();
        let movie = join_url(&base, "/movie-imdb/tt123").unwrap();
        let hits = parse_yts_movie_page(html, &movie, "query", &base).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "Movie Title (English)");
        assert_eq!(hits[0].language_code, "en");
        assert_eq!(hits[1].language_code, "ja");
    }

    #[test]
    fn decodes_yts_data_link() {
        let encoded =
            base64::engine::general_purpose::STANDARD.encode("https://example.test/sub.zip");
        assert_eq!(
            decode_base64_text(&encoded).as_deref(),
            Some("https://example.test/sub.zip")
        );
        assert_eq!(decode_base64_text("not base64"), None);
    }

    // ── 聚合 ──

    struct FakeProvider {
        name: &'static str,
        hits: Vec<SubtitleHit>,
        failing: bool,
    }

    impl Provider for FakeProvider {
        fn name(&self) -> &'static str {
            self.name
        }

        async fn search(
            &self,
            _query: &str,
            _language: Option<&str>,
        ) -> Result<Vec<SubtitleHit>, ProviderError> {
            if self.failing {
                return Err(ProviderError::InvalidResponse {
                    provider: self.name,
                    detail: "假失敗".to_owned(),
                });
            }
            Ok(self.hits.clone())
        }

        async fn download(&self, _hit: &SubtitleHit) -> Result<SubtitlePayload, ProviderError> {
            Err(ProviderError::MissingDownloadUrl)
        }
    }

    #[tokio::test]
    async fn aggregates_deduplicates_filters_and_sorts() {
        let first = FakeProvider {
            name: "A",
            hits: vec![
                hit("A", "ja", "same", "https://x/1"),
                hit("A", "en", "same", "https://x/1"),
            ],
            failing: false,
        };
        let second = FakeProvider {
            name: "B",
            hits: vec![hit("B", "ja", "other", "https://x/2")],
            failing: false,
        };
        // 每個 provider 會被三種查詢變體各搜一次，重複結果只留一份。
        let report = search_all(&[first, second], "JUR-900", Some("ja")).await;
        assert_eq!(report.hits.len(), 2);
        assert!(report.hits.iter().all(|hit| hit.language_code == "ja"));
        assert_eq!(report.hits[0].provider, "A");
        assert_eq!(report.hits[1].provider, "B");
        assert!(report.failures.is_empty());
        assert!(!report.failed_without_results());
    }

    #[tokio::test]
    async fn keeps_failures_separate_from_empty_results() {
        let failing = FakeProvider {
            name: "Broken",
            hits: Vec::new(),
            failing: true,
        };
        let empty = FakeProvider {
            name: "Empty",
            hits: Vec::new(),
            failing: false,
        };
        let report = search_all(&[failing, empty], "HELLO", None).await;
        assert!(report.hits.is_empty());
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].provider, "Broken");
        assert!(report.failed_without_results());
    }

    #[tokio::test]
    async fn empty_report_when_query_is_blank() {
        let provider = FakeProvider {
            name: "A",
            hits: vec![hit("A", "en", "x", "https://x/1")],
            failing: false,
        };
        let report = search_all(&[provider], "   ", None).await;
        assert!(report.hits.is_empty());
        assert!(report.failures.is_empty());
        assert!(!report.failed_without_results());
    }

    // ── join_all ──

    struct Countdown {
        label: u32,
        remaining: u32,
    }

    impl Future for Countdown {
        type Output = u32;

        fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<u32> {
            if self.remaining == 0 {
                return Poll::Ready(self.label);
            }
            self.remaining -= 1;
            context.waker().wake_by_ref();
            Poll::Pending
        }
    }

    #[tokio::test]
    async fn join_all_preserves_input_order() {
        let outputs = join_all(vec![
            Countdown {
                label: 7,
                remaining: 1,
            },
            Countdown {
                label: 8,
                remaining: 3,
            },
            Countdown {
                label: 9,
                remaining: 0,
            },
        ])
        .await;
        assert_eq!(outputs, vec![7, 8, 9]);
    }

    // ── 壓縮 ──

    #[test]
    fn inflates_stored_block() {
        // BFINAL=1、BTYPE=00，補到位元組邊界，LEN=3、NLEN=!3，內容 "abc"。
        let data = [0x01, 0x03, 0x00, 0xfc, 0xff, b'a', b'b', b'c'];
        assert_eq!(archive::inflate(&data).unwrap(), b"abc");
    }

    #[test]
    fn inflates_fixed_huffman() {
        assert_eq!(
            archive::inflate(&SHORT_DEFLATE).unwrap(),
            SHORT_TEXT.as_bytes()
        );
    }

    #[test]
    fn inflates_dynamic_huffman() {
        let expected = dynamic_text();
        assert_eq!(expected.len(), 637);
        assert_eq!(
            archive::inflate(&DYNAMIC_DEFLATE).unwrap(),
            expected.as_bytes()
        );
    }

    #[test]
    fn rejects_truncated_deflate() {
        assert!(matches!(
            archive::inflate(&SHORT_DEFLATE[..SHORT_DEFLATE.len() / 2]),
            Err(ArchiveError::UnexpectedEnd)
        ));
    }

    #[test]
    fn decompresses_gzip() {
        assert_eq!(archive::gunzip(&SHORT_GZIP).unwrap(), SHORT_TEXT.as_bytes());
        assert!(matches!(
            archive::gunzip(b"not gzip"),
            Err(ArchiveError::NotGzip)
        ));
    }

    #[test]
    fn extracts_preferred_zip_member() {
        let zip = zip_bytes(&[
            ("readme.txt", 0, b"not a subtitle"),
            ("JUR-900.en.srt", 8, &SHORT_DEFLATE),
        ]);
        let (name, content) = archive::unzip_first(&zip, &[".srt", ".vtt", ".ass", ".ssa"])
            .unwrap()
            .unwrap();
        assert_eq!(name, "JUR-900.en.srt");
        assert_eq!(content, SHORT_TEXT.as_bytes());
    }

    #[test]
    fn falls_back_to_first_zip_file() {
        let zip = zip_bytes(&[("readme.txt", 0, b"hello"), ("image.png", 0, b"png")]);
        let (name, content) = archive::unzip_first(&zip, &[".srt"]).unwrap().unwrap();
        assert_eq!(name, "readme.txt");
        assert_eq!(content, b"hello");
    }

    #[test]
    fn rejects_non_zip() {
        assert!(matches!(
            archive::unzip_first(b"not a zip", &[".srt"]),
            Err(ArchiveError::NotZip)
        ));
    }

    #[test]
    fn payload_decodes_plain_srt() {
        let payload = payload_from_bytes(SHORT_TEXT.as_bytes().to_vec()).unwrap();
        assert_eq!(
            payload,
            SubtitlePayload::Text {
                format: SubtitleFormat::Srt,
                text: SHORT_TEXT.to_owned()
            }
        );
        assert_eq!(payload.text(), Some(SHORT_TEXT));
        assert_eq!(payload.raw(), None);
    }

    #[test]
    fn payload_decodes_gzip_and_zip() {
        assert_eq!(
            payload_from_bytes(SHORT_GZIP.to_vec()).unwrap().text(),
            Some(SHORT_TEXT)
        );
        let zip = zip_bytes(&[("JUR-900.en.srt", 8, &SHORT_DEFLATE)]);
        assert_eq!(payload_from_bytes(zip).unwrap().text(), Some(SHORT_TEXT));
    }

    #[test]
    fn payload_keeps_non_utf8_raw() {
        let bytes = vec![0xff, 0xfe, 0x00, 0x01];
        assert_eq!(
            payload_from_bytes(bytes.clone()).unwrap(),
            SubtitlePayload::Raw(bytes)
        );
    }
}
