//! Metadata 抽取（HTML 解析）與跨站補欄位。
//!
//! 對照：`upstream/FetchJAV_Public/metadata_fetcher.py`。
//!
//! HTML 解析是純函式；跨站補欄位、站內搜尋與演員頭像需要網路，
//! 由 [`MetadataFetcher`] 用 `javdl_http::HttpClient` 抓取，結果進有上限的快取。
//!
//! 未移植：
//! - 鏡像主機輪替（`fetch_with_mirrors`）：只用呼叫端給的 https 網址。
//! - `fetch_tags_for_code`（推薦用的輕量標籤查詢）。
//! - JableTV 的語言切換與 Cloudflare clearance 流程。
//!
//! 站點差異：`metadata_fetcher.py` 只有 JableTV／MissAV／SupJav。
//! Hanime1 的部分取自 `M3U8Sites/SiteHanime1.py`（標題、封面、公開日期）。

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::{Mutex, MutexGuard};

use html_escape::decode_html_entities;
use javdl_core::identity::{Site, site_from_url};
use javdl_http::HttpClient;
use scraper::{ElementRef, Html, Selector};
use url::Url;

// ── 資料模型 ──────────────────────────────────────────────────

/// 一個影片頁抽出的 metadata。
///
/// 對照 Python 的 metadata dict；原版用空字串／空 list 表示缺值，
/// 這裡純量欄位用 `Option`，列表欄位用空 `Vec`。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoMetadata {
    /// 番號（原版 `code`）。
    pub code: Option<String>,
    /// 標題（原版 `title`）。
    pub title: Option<String>,
    /// 封面圖網址（原版 `thumbnail`）。
    pub cover: Option<String>,
    /// 女優名稱（原版 `actress`）。
    pub actresses: Vec<String>,
    /// 女優頁網址（原版 `actress_urls`）。
    pub actress_urls: Vec<String>,
    /// 片商／發行商（原版 `studio`）。
    pub studio: Option<String>,
    /// 導演（原版 `director`）。
    pub director: Option<String>,
    /// 發行日期（原版 `release_date`）。
    pub release_date: Option<String>,
    /// 系列（原版 `series`）。
    pub series: Option<String>,
    /// 標籤／類型（原版 `tags`）。
    pub tags: Vec<String>,
    /// 片長字串，例如 `1:02:03`（原版 `duration`）。
    pub duration: Option<String>,
    /// 女優頭像網址（原版 `actress_photos`）。
    pub actress_photos: Vec<String>,
}

impl VideoMetadata {
    /// 對照 `_merge_missing`：只補缺值；列表可選擇是否附加去重。
    pub fn merge_missing(&mut self, other: &Self, append_lists: bool) {
        merge_option(&mut self.code, &other.code);
        merge_option(&mut self.title, &other.title);
        merge_option(&mut self.cover, &other.cover);
        merge_option(&mut self.studio, &other.studio);
        merge_option(&mut self.director, &other.director);
        merge_option(&mut self.release_date, &other.release_date);
        merge_option(&mut self.series, &other.series);
        merge_option(&mut self.duration, &other.duration);
        merge_list(&mut self.actresses, &other.actresses, append_lists);
        merge_list(&mut self.actress_urls, &other.actress_urls, append_lists);
        merge_list(&mut self.tags, &other.tags, append_lists);
        merge_list(
            &mut self.actress_photos,
            &other.actress_photos,
            append_lists,
        );
    }

    /// 第一張女優頭像（原版結果另外存的 `actress_photo`）。
    pub fn actress_photo(&self) -> Option<&str> {
        self.actress_photos.first().map(String::as_str)
    }

    /// 是否全部欄位都空（對照 Python 對 dict 的真值判斷）。
    pub fn is_empty(&self) -> bool {
        option_is_empty(&self.code)
            && option_is_empty(&self.title)
            && option_is_empty(&self.cover)
            && option_is_empty(&self.studio)
            && option_is_empty(&self.director)
            && option_is_empty(&self.release_date)
            && option_is_empty(&self.series)
            && option_is_empty(&self.duration)
            && self.actresses.is_empty()
            && self.actress_urls.is_empty()
            && self.tags.is_empty()
            && self.actress_photos.is_empty()
    }
}

/// `None` 或空字串都算缺值（Python 的空字串是 falsy）。
fn option_is_empty(value: &Option<String>) -> bool {
    value.as_deref().is_none_or(str::is_empty)
}

fn merge_option(target: &mut Option<String>, source: &Option<String>) {
    if target.as_deref().is_none_or(str::is_empty)
        && let Some(value) = source.as_deref().filter(|value| !value.is_empty())
    {
        *target = Some(value.to_owned());
    }
}

fn merge_list(target: &mut Vec<String>, source: &[String], append: bool) {
    if target.is_empty() {
        *target = source.to_vec();
    } else if append {
        for item in source {
            if !target.contains(item) {
                target.push(item.clone());
            }
        }
    }
}

// ── 錯誤 ──────────────────────────────────────────────────────

/// Metadata 解析錯誤。
///
/// 欄位缺漏不是錯誤（回 `None`／空列表）；只有整份輸入無法處理時才回錯。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataError {
    /// 網址不是支援的站點。
    UnsupportedSite,
    /// HTML 是空的。
    EmptyHtml,
}

impl fmt::Display for MetadataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MetadataError::UnsupportedSite => write!(f, "不支援的站點網址"),
            MetadataError::EmptyHtml => write!(f, "HTML 是空的"),
        }
    }
}

impl std::error::Error for MetadataError {}

// ── 快取 ──────────────────────────────────────────────────────

/// 快取上限（對照 `_store` 的 `len(_cache) > 200`）。
pub const CACHE_LIMIT: usize = 200;
/// 超限時一次淘汰的筆數（對照 `list(_cache)[:40]`）。
pub const CACHE_EVICT: usize = 40;

/// 有上限的插入序快取，對照 `metadata_fetcher.py` 的 `_cache`／`_cached`／`_store`。
///
/// 和原版一樣在插入前檢查，所以最多會暫時有 `limit + 1` 筆；
/// 下一次插入才淘汰最舊的 `evict` 筆。覆寫既有 key 不改變它的順序。
#[derive(Debug, Clone)]
pub struct BoundedCache<V> {
    limit: usize,
    evict: usize,
    entries: HashMap<String, V>,
    order: VecDeque<String>,
}

impl<V> Default for BoundedCache<V> {
    fn default() -> Self {
        Self::new(CACHE_LIMIT, CACHE_EVICT)
    }
}

impl<V> BoundedCache<V> {
    pub fn new(limit: usize, evict: usize) -> Self {
        Self {
            limit,
            evict,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn get(&self, key: &str) -> Option<&V> {
        self.entries.get(key)
    }

    pub fn insert(&mut self, key: String, value: V) {
        if self.entries.len() > self.limit {
            let count = self.evict.min(self.order.len());
            for _ in 0..count {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                }
            }
        }
        if self.entries.insert(key.clone(), value).is_none() {
            self.order.push_back(key);
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn lock<V>(mutex: &Mutex<V>) -> MutexGuard<'_, V> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

// ── 入口 ──────────────────────────────────────────────────────

/// 由網址判斷支援的站點。
///
/// 對照 `site_key_from_url`，但只認有 detail 解析器的四站。
pub fn site_key_from_url(raw: &str) -> Option<Site> {
    match site_from_url(raw)? {
        site @ (Site::JableTv | Site::MissAv | Site::SupJav | Site::Hanime1) => Some(site),
        _ => None,
    }
}

/// 依網址選站點並解析 detail 頁。
///
/// 對照 `fetch_video_metadata` 的「本站解析 → 補番號」流程；
/// 跨站補欄位與演員照片需要網路，未移植。
pub fn parse_detail(url: &str, html: &str) -> Result<VideoMetadata, MetadataError> {
    if html.trim().is_empty() {
        return Err(MetadataError::EmptyHtml);
    }
    let site = site_key_from_url(url).ok_or(MetadataError::UnsupportedSite)?;
    let mut metadata = match site {
        Site::JableTv => parse_jable(html),
        Site::MissAv => parse_missav(html),
        Site::SupJav => parse_supjav(html),
        Site::Hanime1 => parse_hanime1(html),
        _ => return Err(MetadataError::UnsupportedSite),
    };
    if metadata.code.is_none() {
        // 原版：extract_video_code(f"{title} {url} {video title}")。
        // 呼叫端沒有影片標題，這裡只用解析出的標題與網址。
        let source = format!("{} {url}", metadata.title.as_deref().unwrap_or(""));
        metadata.code = extract_video_code(&source);
    }
    if metadata.release_date.is_none() && matches!(site, Site::MissAv | Site::Hanime1) {
        // 對照 `_fetch_missav_video_date` 與 `_extract_published_date`：
        // og 與站內欄位都沒有日期時，才回頭掃頁面文字／meta／<time>。
        metadata.release_date = extract_release_date(html);
    }
    Ok(metadata)
}

// ── 共用小工具 ────────────────────────────────────────────────

/// 解析 selector；固定字串不應該失敗，失敗時當作「選不到」而不是 panic。
fn select_all<'a>(root: ElementRef<'a>, css: &str) -> Vec<ElementRef<'a>> {
    match Selector::parse(css) {
        Ok(selector) => root.select(&selector).collect(),
        Err(_) => Vec::new(),
    }
}

/// 對照 BeautifulSoup 的 `get_text(separator, strip=True)`。
fn text_content(element: ElementRef<'_>, separator: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for piece in element.text() {
        let piece = piece.trim();
        if !piece.is_empty() {
            parts.push(piece);
        }
    }
    parts.join(separator)
}

/// 對照 `_norm_list`：去除空白、略過空字串、保留順序去重。
fn normalize_list(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for value in values {
        let value = value.trim().to_owned();
        if !value.is_empty() && !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

/// 以逗號切列表，逐項 trim、略過空字串（對照 `[x.strip() for x in s.split(',') if x.strip()]`）。
fn split_comma(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(str::to_owned)
        .collect()
}

/// 讀取 meta 內容；`property`／`name`／`itemprop` 任一符合即可。
fn meta_contents(root: ElementRef<'_>, key: &str) -> Vec<String> {
    select_all(root, "meta[content]")
        .into_iter()
        .filter(|meta| {
            let value = meta.value();
            ["property", "name", "itemprop"]
                .iter()
                .any(|attribute| value.attr(attribute) == Some(key))
        })
        .filter_map(|meta| meta.value().attr("content").map(str::to_owned))
        .collect()
}

/// 第一個非空 meta 內容。
fn meta_content(root: ElementRef<'_>, key: &str) -> Option<String> {
    meta_contents(root, key)
        .into_iter()
        .find(|value| !value.trim().is_empty())
}

/// 對照 `urlsplit(href).path`，也接受相對網址。
fn url_path(raw: &str) -> String {
    if let Ok(url) = Url::parse(raw) {
        return url.path().to_owned();
    }
    let raw = raw.split(['?', '#']).next().unwrap_or("");
    if let Some(rest) = raw.strip_prefix("//") {
        return rest
            .find('/')
            .map(|index| rest[index..].to_owned())
            .unwrap_or_default();
    }
    raw.to_owned()
}

/// 對照 `_is_logo_like`：網站 logo、favicon、icon 與佔位圖不算頭像／封面。
pub fn is_logo_like(url: &str) -> bool {
    let lower = url.to_lowercase();
    ["logo", "favicon", "/icon.", "placeholder"]
        .iter()
        .any(|token| lower.contains(token))
}

/// 依序取圖片的第一個非空屬性（`src`、`data-src`、`data-lazy-src` 等）。
fn image_source(image: ElementRef<'_>, attributes: &[&str]) -> Option<String> {
    attributes.iter().find_map(|attribute| {
        image
            .value()
            .attr(attribute)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    })
}

/// 對照 `text.split(':', 1)[-1].strip()`（只切 ASCII 冒號）。
fn value_after_colon(text: &str) -> &str {
    text.split_once(':')
        .map(|(_, value)| value)
        .unwrap_or(text)
        .trim()
}

/// https 且主機符合（含子網域）。
fn is_https_host(url: &Url, domain: &str) -> bool {
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|host| host == domain || host.ends_with(&format!(".{domain}")))
}

// ── 番號 ──────────────────────────────────────────────────────

/// 對照 `_CODE_RE` 的搜尋與 `extract_video_code` 的正規化。
///
/// 規則：2-6 個 ASCII 字母、可選一個空白／底線／連字號、3-6 個數字。
/// 沒有 regex 依賴，這裡用字元掃描重現 regex 的 leftmost、貪婪與回溯行為。
pub fn extract_video_code(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    for start in 0..chars.len() {
        if !chars[start].is_ascii_alphabetic() {
            continue;
        }
        // 字母數貪婪：6 → 2。
        for letters in (2..=6).rev() {
            let letters_end = start + letters;
            let Some(run) = chars.get(start..letters_end) else {
                continue;
            };
            if !run.iter().all(char::is_ascii_alphabetic) {
                continue;
            }
            // 分隔符可有可無：先試有，再回溯成沒有。
            for has_separator in [true, false] {
                let digits_start = if has_separator {
                    if !chars
                        .get(letters_end)
                        .is_some_and(|c| matches!(c, ' ' | '_' | '-'))
                    {
                        continue;
                    }
                    letters_end + 1
                } else {
                    letters_end
                };
                let digits = chars
                    .get(digits_start..)
                    .map(|rest| {
                        rest.iter()
                            .take(6)
                            .take_while(|c| c.is_ascii_digit())
                            .count()
                    })
                    .unwrap_or(0);
                if digits >= 3 {
                    let matched: String = chars[start..digits_start + digits].iter().collect();
                    return Some(normalize_code(&matched));
                }
            }
        }
    }
    None
}

/// 對照 `extract_video_code` 的 `.upper().replace(' ', '').replace('_', '-')`。
fn normalize_code(text: &str) -> String {
    text.to_uppercase().replace(' ', "").replace('_', "-")
}

// ── 片長 ──────────────────────────────────────────────────────

/// 對照 `_fmt_duration`：秒數轉 `H:MM:SS` 或 `M:SS`；非正數回 `None`。
pub fn format_duration(seconds: i64) -> Option<String> {
    if seconds <= 0 {
        return None;
    }
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;
    if hours > 0 {
        Some(format!("{hours}:{minutes:02}:{secs:02}"))
    } else {
        Some(format!("{minutes}:{secs:02}"))
    }
}

/// 字串版：`int()` 失敗或非正數回 `None`。
fn format_duration_text(raw: &str) -> Option<String> {
    let seconds = raw.trim().parse::<i64>().ok()?;
    format_duration(seconds)
}

// ── 標籤清理 ──────────────────────────────────────────────────

/// 對照 `_clean_tags`：去掉與女優／導演／片商／系列／番號同名、
/// 空字串、長度超過 40 與重複的標籤。
pub fn clean_tags(tags: &[String], metadata: &VideoMetadata) -> Vec<String> {
    let mut exclude: HashSet<String> = HashSet::new();
    for actress in &metadata.actresses {
        exclude.insert(actress.trim().to_lowercase());
    }
    for value in [
        &metadata.director,
        &metadata.studio,
        &metadata.series,
        &metadata.code,
    ]
    .into_iter()
    .flatten()
    {
        exclude.insert(value.trim().to_lowercase());
    }
    let mut out: Vec<String> = Vec::new();
    for tag in tags {
        let tag = tag.trim();
        if tag.is_empty() || exclude.contains(&tag.to_lowercase()) || tag.chars().count() > 40 {
            continue;
        }
        if !out.iter().any(|existing| existing == tag) {
            out.push(tag.to_owned());
        }
    }
    out
}

// ── 日期 ──────────────────────────────────────────────────────

/// 一次日期比對的結果。
struct ParsedDate {
    year: u32,
    month: u32,
    day: u32,
    /// 比對結束的位元組位移。
    end: usize,
    first_separator: u8,
    second_separator: u8,
}

/// 從 `start` 解析 `\d{4}[/-]\d{1,2}[/-]\d{1,2}`，重現 regex 的貪婪與回溯。
fn parse_date_core(text: &str, start: usize) -> Option<ParsedDate> {
    let bytes = text.as_bytes();
    let year_text = text.get(start..start + 4)?;
    if !year_text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let year = year_text.parse::<u32>().ok()?;
    let first_separator = *bytes.get(start + 4)?;
    if first_separator != b'/' && first_separator != b'-' {
        return None;
    }
    // 月、日都是 1-2 位數：先試 2 位，不行再退回 1 位。
    for month_len in [2usize, 1] {
        let month_start = start + 5;
        let Some(month_text) = text.get(month_start..month_start + month_len) else {
            continue;
        };
        if !month_text.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }
        let Ok(month) = month_text.parse::<u32>() else {
            continue;
        };
        let second_separator = *bytes.get(month_start + month_len)?;
        if second_separator != b'/' && second_separator != b'-' {
            continue;
        }
        for day_len in [2usize, 1] {
            let day_start = month_start + month_len + 1;
            let Some(day_text) = text.get(day_start..day_start + day_len) else {
                continue;
            };
            if !day_text.bytes().all(|byte| byte.is_ascii_digit()) {
                continue;
            }
            let Ok(day) = day_text.parse::<u32>() else {
                continue;
            };
            return Some(ParsedDate {
                year,
                month,
                day,
                end: day_start + day_len,
                first_separator,
                second_separator,
            });
        }
    }
    None
}

/// 日期是否真的存在（含閏年）。
fn valid_date(year: u32, month: u32, day: u32) -> bool {
    let leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=max_day).contains(&day)
}

/// 對照 watch.py 方法 1 的關鍵字清單。
const DATE_KEYWORDS: &[&str] = &[
    "発売日",
    "發售日",
    "配信開始日",
    "Release Date",
    "上架日期",
    "更新",
];

fn skip_whitespace(text: &str, mut position: usize) -> usize {
    while let Some(character) = text.get(position..).and_then(|rest| rest.chars().next()) {
        if !character.is_whitespace() {
            break;
        }
        position += character.len_utf8();
    }
    position
}

/// ASCII 不分大小寫的搜尋，回傳位元組位移。
fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    haystack.char_indices().find_map(|(index, _)| {
        let slice = haystack.get(index..)?;
        let mut chars = slice.chars();
        let matched = needle.chars().all(|expected| {
            chars
                .next()
                .is_some_and(|actual| actual.eq_ignore_ascii_case(&expected))
        });
        matched.then_some(index)
    })
}

fn starts_with_ascii_ci(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// 對照 watch.py 方法 1：關鍵字後面接日期。
fn date_after_keyword(text: &str) -> Option<String> {
    for keyword in DATE_KEYWORDS {
        let mut offset = 0;
        while offset < text.len() {
            let Some(found) = find_ascii_case_insensitive(&text[offset..], keyword) else {
                break;
            };
            let keyword_end = offset + found + keyword.len();
            let mut position = skip_whitespace(text, keyword_end);
            if let Some(rest) = text.get(position..)
                && (rest.starts_with(':') || rest.starts_with('：'))
            {
                position += rest.chars().next().map(char::len_utf8).unwrap_or(0);
            }
            position = skip_whitespace(text, position);
            if let Some(parsed) = parse_date_core(text, position)
                && (2000..=2099).contains(&parsed.year)
                && valid_date(parsed.year, parsed.month, parsed.day)
            {
                return Some(format!(
                    "{}-{:02}-{:02}",
                    parsed.year, parsed.month, parsed.day
                ));
            }
            offset = keyword_end;
        }
    }
    None
}

/// 對照 watch.py 方法 1 的第二種樣式：日期後面接「発売／release／上架」。
fn date_before_keyword(text: &str) -> Option<String> {
    for (index, _) in text.char_indices() {
        let Some(parsed) = parse_date_core(text, index) else {
            continue;
        };
        if !(2000..=2099).contains(&parsed.year)
            || !valid_date(parsed.year, parsed.month, parsed.day)
        {
            continue;
        }
        let rest = text[parsed.end..].trim_start();
        if rest.starts_with("発売")
            || rest.starts_with("上架")
            || starts_with_ascii_ci(rest, "release")
        {
            return Some(format!(
                "{}-{:02}-{:02}",
                parsed.year, parsed.month, parsed.day
            ));
        }
    }
    None
}

/// `YYYY-MM-DD` 前綴（meta 與 `<time>` 用）。
fn date_prefix(text: &str) -> Option<String> {
    let candidate = text.get(..10)?;
    let bytes = candidate.as_bytes();
    if bytes.get(4) != Some(&b'-') || bytes.get(7) != Some(&b'-') {
        return None;
    }
    if !bytes[..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let year = candidate[..4].parse::<u32>().ok()?;
    let month = candidate[5..7].parse::<u32>().ok()?;
    let day = candidate[8..10].parse::<u32>().ok()?;
    valid_date(year, month, day).then(|| candidate.to_owned())
}

/// 對照 watch.py 方法 2：property／name 含 release、date、published 的 meta。
fn date_from_meta(root: ElementRef<'_>) -> Option<String> {
    for meta in select_all(root, "meta[content]") {
        let value = meta.value();
        let property = value
            .attr("property")
            .or_else(|| value.attr("name"))
            .unwrap_or("")
            .to_lowercase();
        if !(property.contains("release")
            || property.contains("date")
            || property.contains("published"))
        {
            continue;
        }
        if let Some(found) = value.attr("content").and_then(date_prefix) {
            return Some(found);
        }
    }
    None
}

/// 對照 watch.py 方法 3：`<time datetime="YYYY-MM-DD...">`。
fn date_from_time(root: ElementRef<'_>) -> Option<String> {
    select_all(root, "time[datetime]")
        .into_iter()
        .find_map(|element| element.value().attr("datetime").and_then(date_prefix))
}

/// 頁面文字 → meta → `<time>`，對照 `_fetch_missav_video_date`。
pub fn extract_release_date(html: &str) -> Option<String> {
    let document = Html::parse_document(html);
    let root = document.root_element();
    let page_text = text_content(root, " ");
    date_after_keyword(&page_text)
        .or_else(|| date_before_keyword(&page_text))
        .or_else(|| date_from_meta(root))
        .or_else(|| date_from_time(root))
}

/// 在文字中找 `20\d{2}-\d{2}-\d{2}`（Hanime1 的 `_extract_published_date`）。
fn find_iso_date(text: &str) -> Option<String> {
    for (index, _) in text.char_indices() {
        if index > 0
            && text[..index]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_digit())
        {
            continue;
        }
        let Some(parsed) = parse_date_core(text, index) else {
            continue;
        };
        if parsed.first_separator != b'-'
            || parsed.second_separator != b'-'
            || parsed.end - index != 10
        {
            continue;
        }
        if text[parsed.end..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
        {
            continue;
        }
        if (2000..=2099).contains(&parsed.year) && valid_date(parsed.year, parsed.month, parsed.day)
        {
            return Some(text[index..parsed.end].to_owned());
        }
    }
    None
}

// ── MissAV ───────────────────────────────────────────────────

/// 解析 MissAV detail 頁，對照 `_fetch_missav`。
pub fn parse_missav(html: &str) -> VideoMetadata {
    let document = Html::parse_document(html);
    let root = document.root_element();

    let mut actresses = normalize_list(meta_contents(root, "og:video:actor"));
    let mut actress_urls: Vec<String> = Vec::new();
    for anchor in select_all(root, r#"a[href*="/actresses/"]"#) {
        let Some(href) = anchor
            .value()
            .attr("href")
            .map(str::trim)
            .filter(|href| !href.is_empty())
        else {
            continue;
        };
        let path = url_path(href);
        let path = path.trim_end_matches('/');
        let Some(segment) = path.strip_prefix("/actresses/") else {
            continue;
        };
        // 只收 /actresses/<單段>；分類節點與多層路徑跳過。
        if segment.is_empty() || segment.contains('/') {
            continue;
        }
        if matches!(
            segment.to_lowercase().as_str(),
            "ranking" | "saved" | "actresses"
        ) {
            continue;
        }
        let name = text_content(anchor, " ");
        if !name.is_empty() && !actresses.contains(&name) {
            actresses.push(name);
        }
        if !actress_urls
            .iter()
            .any(|existing| existing.as_str() == href)
        {
            actress_urls.push(href.to_owned());
        }
    }

    let rows = text_secondary_rows(root);
    let mut metadata = VideoMetadata {
        title: meta_content(root, "og:title"),
        cover: meta_content(root, "og:image"),
        duration: meta_content(root, "og:video:duration")
            .as_deref()
            .and_then(format_duration_text),
        release_date: meta_content(root, "og:video:release_date"),
        director: meta_content(root, "og:video:director"),
        code: rows.get("番號").map(|value| value.trim().to_uppercase()),
        actresses,
        actress_urls,
        ..VideoMetadata::default()
    };

    if metadata.title.is_none() {
        metadata.title = rows.get("標題").cloned();
    }
    if metadata.actresses.is_empty()
        && let Some(value) = rows.get("女優")
    {
        metadata.actresses = split_comma(value);
    }
    if metadata.director.is_none() {
        metadata.director = rows.get("導演").cloned();
    }
    if let Some(value) = rows.get("發行商") {
        metadata.studio = Some(value.clone());
    }
    if metadata.release_date.is_none() {
        metadata.release_date = rows.get("發行日期").cloned();
    }
    if let Some(value) = rows.get("系列") {
        metadata.series = Some(value.clone());
    }

    let mut tags = split_comma(rows.get("類型").map(String::as_str).unwrap_or(""));
    tags.extend(split_comma(
        rows.get("標籤").map(String::as_str).unwrap_or(""),
    ));
    metadata.tags = clean_tags(&tags, &metadata);
    metadata
}

/// 收集 `div.text-secondary` 的「標籤：值」列。
fn text_secondary_rows(root: ElementRef<'_>) -> HashMap<String, String> {
    let mut rows: HashMap<String, String> = HashMap::new();
    for div in select_all(root, "div.text-secondary") {
        let Some(span) = select_all(div, "span").into_iter().next() else {
            continue;
        };
        let label = text_content(span, " ");
        let label = label.trim_end_matches(['：', ':']).trim();
        if label.is_empty() {
            continue;
        }
        let value = text_content(div, " ");
        let value = strip_label_prefix(&value).trim();
        if !value.is_empty() {
            rows.insert(label.to_owned(), value.to_owned());
        }
    }
    rows
}

/// 去掉第一個冒號前的標籤，對照 `re.sub(r'^\s*[^:：]*[：:]\s*', '', val)`。
fn strip_label_prefix(value: &str) -> &str {
    match value.find([':', '：']) {
        Some(index) => {
            // 全形冒號是 3 個位元組，不能只加 1。
            let colon_len = value[index..]
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(0);
            value[index + colon_len..].trim_start()
        }
        None => value,
    }
}

// ── JableTV ──────────────────────────────────────────────────

/// 解析 JableTV detail 頁，對照 `_fetch_jable`。
///
/// 原版只抽 og:title、og:image 與 `.models` 女優連結；日期由呼叫端處理。
pub fn parse_jable(html: &str) -> VideoMetadata {
    let document = Html::parse_document(html);
    let root = document.root_element();

    let mut models: Vec<String> = Vec::new();
    for anchor in select_all(
        root,
        r#".models a[href*="/models/"], a.model[href*="/models/"]"#,
    ) {
        let href = anchor
            .value()
            .attr("href")
            .unwrap_or("")
            .trim_end_matches('/');
        if href.ends_with("/models") {
            continue;
        }
        let mut name = anchor.value().attr("title").unwrap_or("").trim().to_owned();
        if name.is_empty()
            && let Some(span) = select_all(anchor, "span").into_iter().next()
        {
            name = span.value().attr("title").unwrap_or("").trim().to_owned();
        }
        if name.is_empty() {
            name = text_content(anchor, " ");
        }
        if !name.is_empty() && name.chars().count() > 1 && !models.contains(&name) {
            models.push(name);
        }
    }

    VideoMetadata {
        title: meta_content(root, "og:title"),
        cover: meta_content(root, "og:image"),
        actresses: models,
        ..VideoMetadata::default()
    }
}

// ── SupJav ──────────────────────────────────────────────────

/// 解析 SupJav detail 頁，對照 `_fetch_supjav`。
pub fn parse_supjav(html: &str) -> VideoMetadata {
    let document = Html::parse_document(html);
    let root = document.root_element();

    let post_meta = select_all(root, "div.post-meta").into_iter().next();
    let title = post_meta.and_then(|post_meta| {
        select_all(post_meta, "h2")
            .into_iter()
            .chain(select_all(post_meta, "h1"))
            .next()
            .map(|heading| text_content(heading, " "))
            .filter(|text| !text.is_empty())
    });
    let cover = post_meta.and_then(|post_meta| {
        select_all(post_meta, "img")
            .into_iter()
            .next()
            .and_then(|image| image.value().attr("src"))
            .map(str::trim)
            .filter(|source| !source.is_empty())
            .map(str::to_owned)
    });

    let cast: Vec<String> = select_all(root, r#"a[href*="/category/cast/"]"#)
        .into_iter()
        .map(|anchor| text_content(anchor, " "))
        .collect();
    let makers: Vec<String> = select_all(root, r#"a[href*="/category/maker/"]"#)
        .into_iter()
        .map(|anchor| text_content(anchor, " "))
        .collect();
    let tags: Vec<String> = select_all(root, r#"a[href*="/tag/"]"#)
        .into_iter()
        .map(|anchor| text_content(anchor, " "))
        .collect();

    let mut metadata = VideoMetadata {
        title,
        cover,
        actresses: normalize_list(cast),
        tags: normalize_list(tags),
        ..VideoMetadata::default()
    };
    let makers = normalize_list(makers);
    if !makers.is_empty() {
        metadata.studio = Some(makers.join(", "));
    }
    if let Some(meta_box) = select_all(root, "div.meta").into_iter().next() {
        let text = text_content(meta_box, " ");
        metadata.release_date = find_slash_date(&text);
    }
    metadata
}

/// 找 `20\d{2}/\d{1,2}/\d{1,2}`（原版在 `div.meta` 用的樣式）。
fn find_slash_date(text: &str) -> Option<String> {
    for (index, _) in text.char_indices() {
        let Some(parsed) = parse_date_core(text, index) else {
            continue;
        };
        if parsed.first_separator == b'/'
            && parsed.second_separator == b'/'
            && (2000..=2099).contains(&parsed.year)
        {
            return Some(text[index..parsed.end].to_owned());
        }
    }
    None
}

// ── Hanime1 ─────────────────────────────────────────────────

/// 解析 Hanime1 watch 頁。
///
/// 對照 `SiteHanime1._extract_title`、`_extract_image`、`_extract_published_date`。
/// 原版沒有在這頁抽女優或標籤。
pub fn parse_hanime1(html: &str) -> VideoMetadata {
    let document = Html::parse_document(html);
    let root = document.root_element();

    let title = select_all(root, "h3.video-details-wrapper")
        .into_iter()
        .next()
        .map(|heading| text_content(heading, " "))
        .filter(|text| !text.is_empty())
        .or_else(|| {
            meta_content(root, "og:title")
                .map(|title| strip_hanime1_suffix(&title))
                .filter(|title| !title.is_empty())
        })
        .or_else(|| {
            select_all(root, "title")
                .into_iter()
                .next()
                .map(|title| text_content(title, " "))
                .filter(|text| !text.is_empty())
        });

    let cover = meta_content(root, "og:image")
        .or_else(|| {
            select_all(root, "video[poster]")
                .into_iter()
                .next()
                .and_then(|video| video.value().attr("poster"))
                .map(str::to_owned)
        })
        .and_then(|raw| resolve_hanime1_image(&raw));

    let release_date = hanime1_published_date(root).or_else(|| extract_release_date(html));

    VideoMetadata {
        title,
        cover,
        release_date,
        ..VideoMetadata::default()
    }
}

/// 去掉 og:title 結尾的「 - Hanime1.me」，對照
/// `re.sub(r'\s+-\s+Hanime1\.me\s*$', '', title, flags=re.I)`。
fn strip_hanime1_suffix(title: &str) -> String {
    let trimmed = title.trim_end();
    if let Some(index) = trimmed.rfind('-') {
        let (head, tail) = trimmed.split_at(index);
        let site = tail[1..].trim();
        if site.eq_ignore_ascii_case("hanime1.me") && head.ends_with(char::is_whitespace) {
            return head.trim_end().to_owned();
        }
    }
    trimmed.to_owned()
}

/// 相對路徑以 `https://hanime1.me` 為基準，只接受 https。
fn resolve_hanime1_image(raw: &str) -> Option<String> {
    let decoded = decode_html_entities(raw.trim());
    let base = Url::parse("https://hanime1.me").ok()?;
    let image = base.join(decoded.as_ref()).ok()?;
    (image.scheme() == "https").then(|| image.to_string())
}

/// 對照 `_extract_published_date`：`.video-details-wrapper` 或 `time[datetime]` 上的日期。
fn hanime1_published_date(root: ElementRef<'_>) -> Option<String> {
    select_all(root, ".video-details-wrapper, time[datetime]")
        .into_iter()
        .find_map(|element| {
            let value = element
                .value()
                .attr("datetime")
                .filter(|datetime| !datetime.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| text_content(element, " "));
            find_iso_date(&value)
        })
}

// ── jav.guru ─────────────────────────────────────────────────

/// jav.guru 影片頁的解析結果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JavGuruPage {
    pub metadata: VideoMetadata,
    /// 女優名稱與她在 jav.guru 的頁面連結（依出現順序，用來抓頭像）。
    pub actress_links: Vec<(String, String)>,
}

/// 解析 jav.guru 影片頁，對照 `_fetch_jav_guru` 的 HTML 部分。
///
/// 頭像要再抓女優頁，由 [`MetadataFetcher`] 負責。
pub fn parse_jav_guru(html: &str) -> JavGuruPage {
    let document = Html::parse_document(html);
    let root = document.root_element();
    let scope = select_all(root, "article")
        .into_iter()
        .next()
        .unwrap_or(root);

    let mut metadata = VideoMetadata::default();
    if let Some(heading) = select_all(scope, "h1").into_iter().next() {
        let title = text_content(heading, " ");
        if !title.is_empty() {
            metadata.title = Some(title);
        }
    }
    for image in select_all(scope, "img") {
        if let Some(source) = image_source(image, &["src", "data-src", "data-lazy-src"])
            .filter(|source| !is_logo_like(source))
        {
            metadata.cover = Some(source);
            break;
        }
    }

    let mut actress_links: Vec<(String, String)> = Vec::new();
    for item in select_all(scope, "div.infometa li") {
        let Some(strong) = select_all(item, "strong").into_iter().next() else {
            continue;
        };
        let label = text_content(strong, " ");
        let label = label.trim_end_matches(['：', ':']).trim();
        if label.is_empty() {
            continue;
        }
        let text = text_content(item, " ");
        match label {
            "Code" => {
                let value = value_after_colon(&text);
                if !value.is_empty() {
                    metadata.code = Some(value.to_uppercase());
                }
            }
            "Release Date" => {
                let value = value_after_colon(&text);
                if !value.is_empty() {
                    metadata.release_date = Some(value.to_owned());
                }
            }
            "Director" => {
                if let Some(anchor) = select_all(item, "a").into_iter().next() {
                    let name = text_content(anchor, " ");
                    if !name.is_empty() {
                        metadata.director = Some(name);
                    }
                }
            }
            "Studio" => {
                if let Some(anchor) = select_all(item, "a").into_iter().next() {
                    let name = text_content(anchor, " ");
                    if !name.is_empty() {
                        metadata.studio = Some(name);
                    }
                }
            }
            "Tags" => {
                let tags: Vec<String> = select_all(item, "a")
                    .into_iter()
                    .map(|anchor| text_content(anchor, " "))
                    .collect();
                metadata.tags = clean_tags(&tags, &metadata);
            }
            "Actress" => {
                for anchor in select_all(item, "a[href]") {
                    let Some(href) = anchor
                        .value()
                        .attr("href")
                        .map(str::trim)
                        .filter(|href| !href.is_empty())
                    else {
                        continue;
                    };
                    let name = text_content(anchor, " ").trim().to_owned();
                    if !name.is_empty() {
                        actress_links.push((name, href.to_owned()));
                    }
                }
            }
            _ => {}
        }
    }
    metadata.actresses = normalize_list(actress_links.iter().map(|(name, _)| name.clone()));
    JavGuruPage {
        metadata,
        actress_links,
    }
}

/// 解析 jav.guru 女優頁的頭像，對照 `_fetch_jav_guru_actress_photo` 的 HTML 部分。
pub fn parse_jav_guru_actress_photo(html: &str) -> Option<String> {
    let document = Html::parse_document(html);
    let root = document.root_element();
    if let Some(avatar) = select_all(root, "img.cp-avatar").into_iter().next()
        && let Some(photo) = image_source(avatar, &["src", "data-src", "data-lazy-src"])
            .filter(|photo| !is_logo_like(photo))
    {
        return Some(photo);
    }
    select_all(root, "img").into_iter().find_map(|image| {
        image_source(image, &["src", "data-src", "data-lazy-src"])
            .filter(|source| !is_logo_like(source))
    })
}

// ── JAV Database ────────────────────────────────────────────

/// 解析 www.javdatabase.com 影片頁，對照 `_fetch_javdatabase`。
pub fn parse_javdatabase(html: &str) -> VideoMetadata {
    let document = Html::parse_document(html);
    let root = document.root_element();

    let mut metadata = VideoMetadata::default();
    if let Some(heading) = select_all(root, "h1").into_iter().next() {
        let title = text_content(heading, " ");
        if !title.is_empty() {
            metadata.title = Some(title);
        }
    }
    for image in select_all(root, "img") {
        let alt = image
            .value()
            .attr("alt")
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if !alt.contains("movie cover") {
            continue;
        }
        if let Some(source) =
            image_source(image, &["src", "data-src"]).filter(|source| !is_logo_like(source))
        {
            metadata.cover = Some(source);
            break;
        }
    }

    if let Some(row) = movietable_row(root, "Release Date") {
        let text = text_content(row, " ");
        let value = value_after_colon(&text);
        if !value.is_empty() {
            metadata.release_date = Some(value.to_owned());
        }
    }
    if let Some(row) = movietable_row(root, "Runtime")
        && let Some(minutes) = find_minutes(&text_content(row, " "))
        && let Some(duration) = format_duration(minutes * 60)
    {
        metadata.duration = Some(duration);
    }
    if let Some(row) = movietable_row(root, "Studio")
        && let Some(anchor) = select_all(row, "a").into_iter().next()
    {
        let name = text_content(anchor, " ");
        if !name.is_empty() {
            metadata.studio = Some(name);
        }
    }
    if let Some(row) = movietable_row(root, "Director")
        && let Some(anchor) = select_all(row, "a").into_iter().next()
    {
        let name = text_content(anchor, " ");
        if !name.is_empty() {
            metadata.director = Some(name);
        }
    }
    if let Some(row) = movietable_row(root, "Genre(s)") {
        let tags: Vec<String> = select_all(row, "a")
            .into_iter()
            .map(|anchor| text_content(anchor, " "))
            .collect();
        metadata.tags = clean_tags(&tags, &metadata);
    }
    if let Some(row) = movietable_row(root, "Idol(s)/Actress(es)") {
        let names = select_all(row, "a")
            .into_iter()
            .map(|anchor| text_content(anchor, " "));
        metadata.actresses = normalize_list(names);
    }
    if metadata.code.is_none()
        && let Some(row) = movietable_row(root, "DVD ID")
    {
        let text = text_content(row, " ");
        let value = value_after_colon(&text);
        if !value.is_empty() {
            metadata.code = Some(value.to_uppercase());
        }
    }

    let mut photos: Vec<String> = Vec::new();
    for image in select_all(root, "img") {
        let alt = image.value().attr("alt").unwrap_or("").trim();
        let Some(source) = image_source(image, &["src", "data-src"]) else {
            continue;
        };
        if source.contains("/idolimages/")
            && !alt.is_empty()
            && !is_logo_like(&source)
            && !photos.contains(&source)
        {
            photos.push(source);
        }
    }
    if !photos.is_empty() {
        metadata.actress_photos = photos;
    }
    metadata
}

/// 找 `.movietable p.mb-1` 中 `<b>` 標籤等於 `label` 的那一列。
fn movietable_row<'a>(root: ElementRef<'a>, label: &str) -> Option<ElementRef<'a>> {
    select_all(root, ".movietable p.mb-1")
        .into_iter()
        .find(|row| {
            select_all(*row, "b")
                .into_iter()
                .next()
                .map(|bold| text_content(bold, " "))
                .is_some_and(|text| text.trim_end_matches(['：', ':']).trim() == label)
        })
}

/// 找第一個 `(\d+)\s*min`，回傳分鐘數（對照 `re.search(r'(\d+)\s*min', ...)`）。
fn find_minutes(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let mut start = 0;
    while start < bytes.len() {
        if !bytes[start].is_ascii_digit() {
            start += 1;
            continue;
        }
        let mut end = start;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        let mut rest = end;
        while rest < bytes.len() && bytes[rest].is_ascii_whitespace() {
            rest += 1;
        }
        if text.get(rest..).is_some_and(|tail| tail.starts_with("min")) {
            return text.get(start..end)?.parse::<i64>().ok();
        }
        start = end;
    }
    None
}

// ── MissAV 女優頭像 ─────────────────────────────────────────

/// 解析 MissAV 女優頁的頭像，對照 `_fetch_actress_page_photo`。
pub fn parse_missav_actress_photo(html: &str) -> Option<String> {
    let document = Html::parse_document(html);
    let root = document.root_element();
    meta_content(root, "og:image").filter(|photo| !is_logo_like(photo))
}

/// MissAV 女優頁網址：`https://missav.ai/actresses/{name}`。
///
/// 原版用 `quote(name)`（`/` 不編碼）；這裡用 URL 路徑分段，
/// 名稱含 `/` 時會被編成 `%2F` 而不是多一層路徑。
pub fn missav_actress_url(name: &str) -> Option<Url> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let mut url = Url::parse("https://missav.ai/actresses/").ok()?;
    url.path_segments_mut().ok()?.pop_if_empty().push(name);
    Some(url)
}

// ── 站內搜尋 ────────────────────────────────────────────────

/// MissAV 搜尋網址：`https://missav.ai/search/{code}`。
pub fn missav_search_url(code: &str) -> Option<Url> {
    let code = code.trim();
    if code.is_empty() {
        return None;
    }
    let mut url = Url::parse("https://missav.ai/search/").ok()?;
    url.path_segments_mut().ok()?.pop_if_empty().push(code);
    Some(url)
}

/// SupJav 搜尋網址：`https://supjav.com/?s={code}`。
pub fn supjav_search_url(code: &str) -> Option<Url> {
    let code = code.trim();
    if code.is_empty() {
        return None;
    }
    let mut url = Url::parse("https://supjav.com/").ok()?;
    url.query_pairs_mut().append_pair("s", code);
    Some(url)
}

/// 從 MissAV 搜尋結果頁找第一個影片頁網址（對照 `MissAVBrowser.search`）。
pub fn find_missav_video_url(html: &str, base: &Url) -> Option<String> {
    let document = Html::parse_document(html);
    let root = document.root_element();
    let thumbnails = select_all(root, "div.thumbnail");
    let cards = if thumbnails.is_empty() {
        select_all(
            root,
            r#"div.group, article.video-item, div[class*="grid"] > div"#,
        )
    } else {
        thumbnails
    };
    for card in cards {
        let Some(link) = select_all(card, "a[href]").into_iter().next() else {
            continue;
        };
        let Some(href) = link.value().attr("href") else {
            continue;
        };
        let Ok(video_url) = base.join(href) else {
            continue;
        };
        if video_url.as_str().contains("/search/") {
            continue;
        }
        let last_segment = video_url
            .path()
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("");
        if !last_segment.chars().any(|c| c.is_ascii_digit()) {
            continue;
        }
        return Some(video_url.to_string());
    }
    None
}

/// 從 SupJav 搜尋結果頁找第一個影片頁網址（對照 `SiteSupJav.search`）。
pub fn find_supjav_video_url(html: &str, base: &Url) -> Option<String> {
    let document = Html::parse_document(html);
    let root = document.root_element();
    for post in select_all(root, "div.post") {
        let Some(link) = select_all(post, r#"a[href*=".html"]"#).into_iter().next() else {
            continue;
        };
        let Some(href) = link.value().attr("href") else {
            continue;
        };
        if let Ok(video_url) = base.join(href) {
            return Some(video_url.to_string());
        }
    }
    None
}

// ── 跨站補欄位與快取 ────────────────────────────────────────

/// 一個抓回來的頁面。
struct FetchedPage {
    html: String,
    /// 跟隨重導向後的最終網址（相對連結要用它解析）。
    url: Url,
}

/// 用共用的 `HttpClient` 抓一頁 HTML；Cloudflare 攔截頁視為失敗。
async fn fetch_html(client: &HttpClient, url: &Url) -> Option<FetchedPage> {
    let downloaded = client.get_bytes(url, None).await.ok()?;
    if javdl_http::is_cf_interstitial(&downloaded.bytes) {
        return None;
    }
    Some(FetchedPage {
        html: String::from_utf8_lossy(&downloaded.bytes).into_owned(),
        url: downloaded.final_url,
    })
}

/// jav.guru 影片頁網址：`https://jav.guru/{slug}/`。
pub fn jav_guru_url(code: &str) -> Option<Url> {
    code_page_url("https://jav.guru/", code)
}

/// JAV Database 影片頁網址：`https://www.javdatabase.com/movies/{slug}/`。
pub fn javdatabase_url(code: &str) -> Option<Url> {
    code_page_url("https://www.javdatabase.com/movies/", code)
}

/// 番號轉 slug（小寫、空白與底線換連字號）後接在 `base` 路徑下。
fn code_page_url(base: &str, code: &str) -> Option<Url> {
    let slug = code.trim().to_lowercase().replace([' ', '_'], "-");
    if slug.is_empty() {
        return None;
    }
    let mut url = Url::parse(base).ok()?;
    // 尾端空段保留結尾斜線（原版網址是 `.../{slug}/`）。
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .push(&slug)
        .push("");
    Some(url)
}

/// 帶快取的 metadata 抓取器，對照 `fetch_video_metadata` 的模組層級狀態。
///
/// 快取是記憶體內的 [`BoundedCache`]，不是原版的模組 dict；
/// 兩者語意相同（同一個 URL 只抓一次、超過上限淘汰最舊的）。
pub struct MetadataFetcher {
    client: HttpClient,
    cache: Mutex<BoundedCache<VideoMetadata>>,
    photo_cache: Mutex<BoundedCache<String>>,
}

impl MetadataFetcher {
    pub fn new(client: HttpClient) -> Self {
        Self {
            client,
            cache: Mutex::new(BoundedCache::default()),
            photo_cache: Mutex::new(BoundedCache::default()),
        }
    }

    /// 快取命中（不會連網）。
    pub fn cached(&self, url: &str) -> Option<VideoMetadata> {
        lock(&self.cache).get(url.trim()).cloned()
    }

    /// 抓取並補齊 metadata；同一個 URL 只抓一次。
    pub async fn fetch(&self, url: &str) -> VideoMetadata {
        let url = url.trim();
        if url.is_empty() {
            return VideoMetadata::default();
        }
        if let Some(cached) = self.cached(url) {
            return cached;
        }

        let mut result = self.fetch_own_page(url).await;
        let code = result
            .code
            .clone()
            .filter(|code| !code.trim().is_empty())
            .or_else(|| {
                extract_video_code(&format!("{} {url}", result.title.as_deref().unwrap_or("")))
            });
        if let Some(code) = code {
            result.code = Some(code.clone());
            self.fill_from_databases(&mut result, &code, site_key_from_url(url))
                .await;
        }
        if result.actress_photos.is_empty()
            && let Some(photo) = self.resolve_actress_photo(&result, url).await
        {
            result.actress_photos = vec![photo];
        }

        lock(&self.cache).insert(url.to_owned(), result.clone());
        result
    }

    async fn fetch_own_page(&self, url: &str) -> VideoMetadata {
        let Ok(parsed) = Url::parse(url) else {
            return VideoMetadata::default();
        };
        if parsed.scheme() != "https" || site_key_from_url(url).is_none() {
            return VideoMetadata::default();
        }
        let Some(page) = fetch_html(&self.client, &parsed).await else {
            return VideoMetadata::default();
        };
        parse_detail(url, &page.html).unwrap_or_default()
    }

    async fn fill_from_databases(
        &self,
        result: &mut VideoMetadata,
        code: &str,
        own_site: Option<Site>,
    ) {
        let guru = self.fetch_jav_guru(code).await;
        let database = self.fetch_javdatabase(code).await;

        let mut english = VideoMetadata::default();
        english.merge_missing(&guru.metadata, true);
        english.merge_missing(&database, false);
        if !english.is_empty() {
            apply_english_metadata(result, &english);
            merge_actress_photos(result, &guru, &database);
        }

        let need_more = result.actresses.is_empty()
            || option_is_empty(&result.director)
            || option_is_empty(&result.studio)
            || result.tags.is_empty();
        if own_site != Some(Site::MissAv)
            && need_more
            && let Some(html) = self.search_missav(code).await
        {
            result.merge_missing(&parse_missav(&html), false);
        }
        if own_site != Some(Site::SupJav)
            && need_more
            && let Some(html) = self.search_supjav(code).await
        {
            result.merge_missing(&parse_supjav(&html), false);
        }
    }

    async fn fetch_jav_guru(&self, code: &str) -> JavGuruPage {
        let Some(url) = jav_guru_url(code) else {
            return JavGuruPage::default();
        };
        let Some(page) = fetch_html(&self.client, &url).await else {
            return JavGuruPage::default();
        };
        let mut parsed = parse_jav_guru(&page.html);
        let mut photos: Vec<String> = Vec::new();
        for (_name, href) in &parsed.actress_links {
            let Some(link) = page.url.join(href).ok() else {
                continue;
            };
            if let Some(photo) = self.jav_guru_actress_photo(link.as_str()).await
                && !photos.contains(&photo)
            {
                photos.push(photo);
            }
            if photos.len() >= 8 {
                break;
            }
        }
        parsed.metadata.actress_photos = photos;
        parsed
    }

    async fn jav_guru_actress_photo(&self, page_url: &str) -> Option<String> {
        let key = format!("jg-actress:{page_url}");
        if let Some(cached) = lock(&self.photo_cache).get(&key).cloned() {
            return Some(cached);
        }
        let url = Url::parse(page_url).ok()?;
        if !is_https_host(&url, "jav.guru") {
            return None;
        }
        let page = fetch_html(&self.client, &url).await?;
        let photo = parse_jav_guru_actress_photo(&page.html)?;
        lock(&self.photo_cache).insert(key, photo.clone());
        Some(photo)
    }

    async fn fetch_javdatabase(&self, code: &str) -> VideoMetadata {
        let Some(url) = javdatabase_url(code) else {
            return VideoMetadata::default();
        };
        let Some(page) = fetch_html(&self.client, &url).await else {
            return VideoMetadata::default();
        };
        parse_javdatabase(&page.html)
    }

    async fn search_missav(&self, code: &str) -> Option<String> {
        let url = missav_search_url(code)?;
        let page = fetch_html(&self.client, &url).await?;
        let found = find_missav_video_url(&page.html, &page.url)?;
        let video = Url::parse(&found).ok()?;
        if video.scheme() != "https" || site_from_url(video.as_str()) != Some(Site::MissAv) {
            return None;
        }
        fetch_html(&self.client, &video).await.map(|page| page.html)
    }

    async fn search_supjav(&self, code: &str) -> Option<String> {
        let url = supjav_search_url(code)?;
        let page = fetch_html(&self.client, &url).await?;
        let found = find_supjav_video_url(&page.html, &page.url)?;
        let video = Url::parse(&found).ok()?;
        if video.scheme() != "https" || site_from_url(video.as_str()) != Some(Site::SupJav) {
            return None;
        }
        fetch_html(&self.client, &video).await.map(|page| page.html)
    }

    async fn resolve_actress_photo(
        &self,
        result: &VideoMetadata,
        page_url: &str,
    ) -> Option<String> {
        let base = Url::parse(page_url).ok();
        for raw in &result.actress_urls {
            let Some(url) = resolve_actress_url(raw, base.as_ref()) else {
                continue;
            };
            let Some(page) = fetch_html(&self.client, &url).await else {
                continue;
            };
            if let Some(photo) = parse_missav_actress_photo(&page.html) {
                return Some(photo);
            }
        }
        for name in &result.actresses {
            let Some(url) = missav_actress_url(name) else {
                continue;
            };
            let Some(page) = fetch_html(&self.client, &url).await else {
                continue;
            };
            if let Some(photo) = parse_missav_actress_photo(&page.html) {
                return Some(photo);
            }
        }
        None
    }
}

/// https 且站點正確的網址；其他一律拒絕。
fn validated_site_url(raw: &str, site: Site) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https" || site_from_url(url.as_str()) != Some(site) {
        return None;
    }
    Some(url)
}

/// 女優頁連結：相對路徑以影片頁為基準，最後只接受 https 的 MissAV 網址。
fn resolve_actress_url(raw: &str, base: Option<&Url>) -> Option<Url> {
    let url = if raw.starts_with("http") {
        Url::parse(raw).ok()?
    } else {
        base?.join(raw).ok()?
    };
    validated_site_url(url.as_str(), Site::MissAv)
}

/// 對照 English metadata 合併段。
///
/// 刻意與 Python 不同：原版會用 English 值覆蓋 actress／director／studio／
/// tags／release_date；本專案要求「只補缺的，已有值不覆蓋」，所以全部改走
/// `merge_missing`。title／封面／片長兩邊都只在缺值時補。
fn apply_english_metadata(result: &mut VideoMetadata, english: &VideoMetadata) {
    result.merge_missing(english, false);
    result.actresses = normalize_list(std::mem::take(&mut result.actresses));
    result.tags = normalize_list(std::mem::take(&mut result.tags));
}

/// 女優頭像：jav.guru 的照片優先，JAV Database 依女優名稱補缺。
fn merge_actress_photos(result: &mut VideoMetadata, guru: &JavGuruPage, database: &VideoMetadata) {
    let mut photos = guru.metadata.actress_photos.clone();
    let database_photos = database.actress_photos.clone();
    let mut by_name: HashMap<String, String> = HashMap::new();
    for (name, photo) in database.actresses.iter().zip(database_photos.iter()) {
        by_name.insert(name.trim().to_lowercase(), photo.clone());
    }
    for (index, name) in result.actresses.iter().enumerate() {
        if index < photos.len() {
            continue;
        }
        if let Some(photo) = by_name.get(&name.trim().to_lowercase())
            && !photos.contains(photo)
        {
            photos.push(photo.clone());
        }
    }
    if photos.is_empty() && !database_photos.is_empty() {
        photos = database_photos;
    }
    if !photos.is_empty() {
        result.actress_photos = photos;
    }
}

// ── 測試 ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── 通用 ────────────────────────────────────────────────

    #[test]
    fn recognizes_supported_sites() {
        assert_eq!(
            site_key_from_url("https://jable.tv/videos/abc-123/"),
            Some(Site::JableTv)
        );
        assert_eq!(
            site_key_from_url("https://missav.ai/abc-123"),
            Some(Site::MissAv)
        );
        assert_eq!(
            site_key_from_url("https://supjav.com/12345.html"),
            Some(Site::SupJav)
        );
        assert_eq!(
            site_key_from_url("https://hanime1.me/watch?v=1"),
            Some(Site::Hanime1)
        );
        assert_eq!(site_key_from_url("https://example.com/"), None);
        assert_eq!(site_key_from_url("not a url"), None);
    }

    #[test]
    fn extracts_codes_like_the_regex() {
        assert_eq!(
            extract_video_code("SONE-543 標題").as_deref(),
            Some("SONE-543")
        );
        assert_eq!(extract_video_code("abc_123").as_deref(), Some("ABC-123"));
        assert_eq!(extract_video_code("abc 123").as_deref(), Some("ABC123"));
        assert_eq!(extract_video_code("AB123").as_deref(), Some("AB123"));
        assert_eq!(extract_video_code("A123"), None);
        assert_eq!(extract_video_code("沒有番號"), None);
        // 超過 6 個字母時，regex 會從下一個字母重新開始比對。
        assert_eq!(
            extract_video_code("ABCDEFG123").as_deref(),
            Some("BCDEFG123")
        );
        // 數字最多取 6 位。
        assert_eq!(
            extract_video_code("AB12345678").as_deref(),
            Some("AB123456")
        );
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format_duration(0), None);
        assert_eq!(format_duration(-5), None);
        assert_eq!(format_duration(59).as_deref(), Some("0:59"));
        assert_eq!(format_duration(60).as_deref(), Some("1:00"));
        assert_eq!(format_duration(3661).as_deref(), Some("1:01:01"));
        assert_eq!(format_duration(7200).as_deref(), Some("2:00:00"));
    }

    #[test]
    fn cleans_tag_noise() {
        let metadata = VideoMetadata {
            code: Some("ABC-123".to_owned()),
            actresses: vec!["Alice".to_owned()],
            director: Some("Bob".to_owned()),
            studio: Some("Studio".to_owned()),
            series: Some("Series".to_owned()),
            ..VideoMetadata::default()
        };
        let tags = vec![
            " drama ".to_owned(),
            "alice".to_owned(),
            "ALICE".to_owned(),
            "bob".to_owned(),
            "studio".to_owned(),
            "series".to_owned(),
            "abc-123".to_owned(),
            "x".repeat(41),
            "drama".to_owned(),
            String::new(),
        ];
        assert_eq!(clean_tags(&tags, &metadata), vec!["drama"]);
    }

    #[test]
    fn merges_missing_fields() {
        let mut base = VideoMetadata {
            title: Some("原本".to_owned()),
            actresses: vec!["甲".to_owned()],
            tags: vec!["t1".to_owned()],
            ..VideoMetadata::default()
        };
        let other = VideoMetadata {
            title: Some("新的".to_owned()),
            cover: Some("https://img.example/c.jpg".to_owned()),
            actresses: vec!["甲".to_owned(), "乙".to_owned()],
            tags: vec!["t1".to_owned(), "t2".to_owned()],
            ..VideoMetadata::default()
        };
        base.merge_missing(&other, true);
        assert_eq!(base.title.as_deref(), Some("原本"));
        assert_eq!(base.cover.as_deref(), Some("https://img.example/c.jpg"));
        assert_eq!(base.actresses, vec!["甲", "乙"]);
        assert_eq!(base.tags, vec!["t1", "t2"]);

        let mut base = VideoMetadata {
            actresses: vec!["甲".to_owned()],
            ..VideoMetadata::default()
        };
        base.merge_missing(&other, false);
        assert_eq!(base.actresses, vec!["甲"]);
    }

    // ── MissAV ──────────────────────────────────────────────

    const MISSAV: &str = r##"<html><head>
<meta property="og:title" content="ABC-123 標題">
<meta property="og:image" content="https://img.example/abc.jpg">
<meta property="og:video:duration" content="3723">
<meta property="og:video:director" content="Meta 導演">
<meta property="og:video:actor" content="女優甲">
</head><body>
<a href="/actresses/actress-meta">女優甲</a>
<a href="/actresses/ranking">排行</a>
<a href="/actresses/a/b">多層路徑</a>
<a href="/actresses/actress-two/">女優乙</a>
<div class="text-secondary"><span>番號：</span> abc-123 </div>
<div class="text-secondary"><span>發行商：</span> 片商 X</div>
<div class="text-secondary"><span>系列：</span> 系列 Y</div>
<div class="text-secondary"><span>發行日期：</span> 2024-05-06</div>
<div class="text-secondary"><span>類型：</span> Drama, 女優甲, 這是一個超長標籤超長標籤超長標籤超長標籤超長標籤超長標籤超長標籤超長標籤超長標籤超長標籤超長標籤, Drama</div>
<div class="text-secondary"><span>標籤：</span> Tag One, 片商 X</div>
</body></html>"##;

    #[test]
    fn parses_missav_meta_and_rows() {
        let metadata = parse_missav(MISSAV);
        assert_eq!(metadata.title.as_deref(), Some("ABC-123 標題"));
        assert_eq!(
            metadata.cover.as_deref(),
            Some("https://img.example/abc.jpg")
        );
        assert_eq!(metadata.duration.as_deref(), Some("1:02:03"));
        assert_eq!(metadata.director.as_deref(), Some("Meta 導演"));
        assert_eq!(metadata.code.as_deref(), Some("ABC-123"));
        assert_eq!(metadata.studio.as_deref(), Some("片商 X"));
        assert_eq!(metadata.series.as_deref(), Some("系列 Y"));
        assert_eq!(metadata.release_date.as_deref(), Some("2024-05-06"));
        assert_eq!(metadata.actresses, vec!["女優甲", "女優乙"]);
        assert_eq!(
            metadata.actress_urls,
            vec!["/actresses/actress-meta", "/actresses/actress-two/"]
        );
        assert_eq!(metadata.tags, vec!["Drama", "Tag One"]);
    }

    #[test]
    fn missav_rows_fill_missing_fields() {
        let html = r##"<html><body>
<div class="text-secondary"><span>標題：</span> 列標題</div>
<div class="text-secondary"><span>女優：</span> 甲, 乙</div>
<div class="text-secondary"><span>導演：</span> 列導演</div>
<div class="text-secondary"><span>發行日期：</span> 2023-01-02</div>
</body></html>"##;
        let metadata = parse_missav(html);
        assert_eq!(metadata.title.as_deref(), Some("列標題"));
        assert_eq!(metadata.actresses, vec!["甲", "乙"]);
        assert_eq!(metadata.director.as_deref(), Some("列導演"));
        assert_eq!(metadata.release_date.as_deref(), Some("2023-01-02"));
        assert_eq!(metadata.code, None);
    }

    // ── JableTV ─────────────────────────────────────────────

    const JABLE: &str = r##"<html><head>
<meta property="og:title" content="ABC-123 標題">
<meta property="og:image" content="https://img.example/jable.jpg">
</head><body>
<div class="models">
  <a href="/models/actress-one/" title="Actress One">一</a>
  <a href="/models/actress-two/"><span title="Actress Two"></span></a>
  <a href="/models/">全部</a>
  <a href="/models/x/" title="x">x</a>
</div>
<a class="model" href="/models/actress-three/">Actress Three</a>
</body></html>"##;

    #[test]
    fn parses_jable_models() {
        let metadata = parse_jable(JABLE);
        assert_eq!(metadata.title.as_deref(), Some("ABC-123 標題"));
        assert_eq!(
            metadata.cover.as_deref(),
            Some("https://img.example/jable.jpg")
        );
        assert_eq!(
            metadata.actresses,
            vec!["Actress One", "Actress Two", "Actress Three"]
        );
    }

    // ── SupJav ──────────────────────────────────────────────

    const SUPJAV: &str = r##"<html><body>
<div class="post-meta">
  <h2>ABC-123 標題</h2>
  <img src="https://img.example/sup.jpg">
</div>
<a href="/category/cast/alice/">Alice</a>
<a href="/category/cast/bob/">Bob</a>
<a href="/category/maker/maker-a/">Maker A</a>
<a href="/category/maker/maker-b/">Maker B</a>
<a href="/tag/drama/">Drama</a>
<a href="/tag/drama/">Drama</a>
<div class="meta">發布於 2024/1/2 12:00</div>
</body></html>"##;

    #[test]
    fn parses_supjav_detail() {
        let metadata = parse_supjav(SUPJAV);
        assert_eq!(metadata.title.as_deref(), Some("ABC-123 標題"));
        assert_eq!(
            metadata.cover.as_deref(),
            Some("https://img.example/sup.jpg")
        );
        assert_eq!(metadata.actresses, vec!["Alice", "Bob"]);
        assert_eq!(metadata.studio.as_deref(), Some("Maker A, Maker B"));
        assert_eq!(metadata.tags, vec!["Drama"]);
        assert_eq!(metadata.release_date.as_deref(), Some("2024/1/2"));
    }

    #[test]
    fn supjav_missing_fields_are_empty() {
        let metadata = parse_supjav("<html><body></body></html>");
        assert_eq!(metadata, VideoMetadata::default());
    }

    // ── Hanime1 ─────────────────────────────────────────────

    #[test]
    fn parses_hanime1_detail() {
        let html = r##"<html><body>
<h3 class="video-details-wrapper">某標題</h3>
<meta property="og:image" content="https://img.example/h.jpg">
<time datetime="2024-03-04T10:00:00">2024 年 3 月</time>
</body></html>"##;
        let metadata = parse_hanime1(html);
        assert_eq!(metadata.title.as_deref(), Some("某標題"));
        assert_eq!(metadata.cover.as_deref(), Some("https://img.example/h.jpg"));
        assert_eq!(metadata.release_date.as_deref(), Some("2024-03-04"));
    }

    #[test]
    fn hanime1_title_and_date_fallbacks() {
        let html = r##"<html><head>
<meta property="og:title" content="其他標題 - Hanime1.me">
</head><body>
<div class="video-details-wrapper">公開日 2023-05-06</div>
</body></html>"##;
        let metadata = parse_hanime1(html);
        assert_eq!(metadata.title.as_deref(), Some("其他標題"));
        assert_eq!(metadata.cover, None);
        assert_eq!(metadata.release_date.as_deref(), Some("2023-05-06"));
    }

    // ── 日期 ────────────────────────────────────────────────

    #[test]
    fn extracts_date_from_page_text() {
        assert_eq!(
            extract_release_date("<p>Release Date: 2024/1/2</p>").as_deref(),
            Some("2024-01-02")
        );
        assert_eq!(
            extract_release_date("<p>発売日：2023-12-31</p>").as_deref(),
            Some("2023-12-31")
        );
        assert_eq!(
            extract_release_date("<p>2024-06-07 発売</p>").as_deref(),
            Some("2024-06-07")
        );
    }

    #[test]
    fn extracts_date_from_meta_and_time() {
        assert_eq!(
            extract_release_date(
                r#"<meta property="article:published_time" content="2024-02-03T08:00:00Z">"#
            )
            .as_deref(),
            Some("2024-02-03")
        );
        assert_eq!(
            extract_release_date(r#"<time datetime="2023-07-08T12:00:00">七月</time>"#).as_deref(),
            Some("2023-07-08")
        );
    }

    #[test]
    fn rejects_impossible_dates() {
        assert_eq!(
            extract_release_date(r#"<meta property="release_date" content="2024-02-31">"#),
            None
        );
        assert_eq!(
            extract_release_date(r#"<time datetime="2024-13-01">"#),
            None
        );
        assert_eq!(extract_release_date("<p>沒有日期</p>"), None);
    }

    // ── 入口 ────────────────────────────────────────────────

    #[test]
    fn parse_detail_dispatches_and_adds_code() {
        let metadata = parse_detail("https://jable.tv/videos/abc-123/", JABLE).unwrap();
        assert_eq!(metadata.code.as_deref(), Some("ABC-123"));
        assert_eq!(
            metadata.actresses,
            vec!["Actress One", "Actress Two", "Actress Three"]
        );

        let missav = parse_detail("https://missav.ai/abc-123", MISSAV).unwrap();
        assert_eq!(missav.code.as_deref(), Some("ABC-123"));
    }

    #[test]
    fn parse_detail_reports_bad_input() {
        assert_eq!(
            parse_detail("https://example.com/watch", "<html></html>"),
            Err(MetadataError::UnsupportedSite)
        );
        assert_eq!(
            parse_detail("https://missav.ai/abc-123", "  "),
            Err(MetadataError::EmptyHtml)
        );
    }

    // ── jav.guru ────────────────────────────────────────────

    const JAV_GURU: &str = r##"<html><body><article>
<h1>ABC-123 標題</h1>
<img src="https://jav.guru/wp-content/uploads/logo.png">
<img data-src="https://jav.guru/wp-content/uploads/cover.jpg">
<div class="infometa"><ul>
  <li><strong>Code:</strong> abc-123</li>
  <li><strong>Release Date:</strong> 2024-05-06</li>
  <li><strong>Director:</strong> <a href="/director/x/">導演 X</a></li>
  <li><strong>Studio:</strong> <a href="/studio/y/">片商 Y</a></li>
  <li><strong>Tags:</strong> <a>Drama</a> <a>片商 Y</a> <a>導演 X</a> <a>Drama</a></li>
  <li><strong>Actress:</strong>
    <a href="https://jav.guru/actress/alice/">Alice</a>
    <a href="https://jav.guru/actress/bob/">Bob</a>
  </li>
</ul></div>
</article></body></html>"##;

    #[test]
    fn parses_jav_guru_video_page() {
        let page = parse_jav_guru(JAV_GURU);
        assert_eq!(page.metadata.title.as_deref(), Some("ABC-123 標題"));
        assert_eq!(
            page.metadata.cover.as_deref(),
            Some("https://jav.guru/wp-content/uploads/cover.jpg")
        );
        assert_eq!(page.metadata.code.as_deref(), Some("ABC-123"));
        assert_eq!(page.metadata.release_date.as_deref(), Some("2024-05-06"));
        assert_eq!(page.metadata.director.as_deref(), Some("導演 X"));
        assert_eq!(page.metadata.studio.as_deref(), Some("片商 Y"));
        assert_eq!(page.metadata.tags, vec!["Drama"]);
        assert_eq!(page.metadata.actresses, vec!["Alice", "Bob"]);
        assert_eq!(
            page.actress_links,
            vec![
                (
                    "Alice".to_owned(),
                    "https://jav.guru/actress/alice/".to_owned()
                ),
                ("Bob".to_owned(), "https://jav.guru/actress/bob/".to_owned()),
            ]
        );
    }

    #[test]
    fn jav_guru_invalid_html_is_empty() {
        let page = parse_jav_guru("<html><body><p>沒有 infometa</p></body></html>");
        assert_eq!(page, JavGuruPage::default());
        assert_eq!(parse_jav_guru(""), JavGuruPage::default());
    }

    // ── JAV Database ────────────────────────────────────────

    const JAVDATABASE: &str = r##"<html><body>
<h1>ABC-123 資料庫標題</h1>
<img alt="Movie Cover" src="https://www.javdatabase.com/covers/abc.jpg">
<div class="movietable">
  <p class="mb-1"><b>Release Date:</b> 2023-04-05</p>
  <p class="mb-1"><b>Runtime:</b> 125 min</p>
  <p class="mb-1"><b>Studio:</b> <a>資料庫片商</a></p>
  <p class="mb-1"><b>Director:</b> <a>資料庫導演</a></p>
  <p class="mb-1"><b>Genre(s):</b> <a>Drama</a> <a>資料庫片商</a> <a>Romance</a></p>
  <p class="mb-1"><b>Idol(s)/Actress(es):</b> <a>Alice</a> <a>Bob</a></p>
  <p class="mb-1"><b>DVD ID:</b> abc-123</p>
</div>
<img alt="Alice" src="https://www.javdatabase.com/idolimages/alice.jpg">
<img alt="" src="https://www.javdatabase.com/idolimages/noname.jpg">
</body></html>"##;

    #[test]
    fn parses_javdatabase_page() {
        let metadata = parse_javdatabase(JAVDATABASE);
        assert_eq!(metadata.title.as_deref(), Some("ABC-123 資料庫標題"));
        assert_eq!(
            metadata.cover.as_deref(),
            Some("https://www.javdatabase.com/covers/abc.jpg")
        );
        assert_eq!(metadata.release_date.as_deref(), Some("2023-04-05"));
        assert_eq!(metadata.duration.as_deref(), Some("2:05:00"));
        assert_eq!(metadata.studio.as_deref(), Some("資料庫片商"));
        assert_eq!(metadata.director.as_deref(), Some("資料庫導演"));
        assert_eq!(metadata.tags, vec!["Drama", "Romance"]);
        assert_eq!(metadata.actresses, vec!["Alice", "Bob"]);
        assert_eq!(metadata.code.as_deref(), Some("ABC-123"));
        assert_eq!(
            metadata.actress_photos,
            vec!["https://www.javdatabase.com/idolimages/alice.jpg"]
        );
    }

    #[test]
    fn javdatabase_rejects_logo_cover_and_invalid_html() {
        let html = r##"<img alt="Movie Cover" src="https://www.javdatabase.com/logo.png">"##;
        assert_eq!(parse_javdatabase(html).cover, None);
        assert_eq!(parse_javdatabase("<html></html>"), VideoMetadata::default());
        assert_eq!(parse_javdatabase(""), VideoMetadata::default());
    }

    // ── 演員頭像 ────────────────────────────────────────────

    #[test]
    fn parses_jav_guru_actress_photo() {
        let html = r##"<html><body>
<img src="https://jav.guru/logo.png">
<img class="cp-avatar" data-src="https://jav.guru/avatar/alice.jpg">
<img src="https://jav.guru/other.jpg">
</body></html>"##;
        assert_eq!(
            parse_jav_guru_actress_photo(html).as_deref(),
            Some("https://jav.guru/avatar/alice.jpg")
        );

        let fallback = r##"<html><body>
<img src="https://jav.guru/logo.png">
<img data-lazy-src="https://jav.guru/avatar/bob.jpg">
</body></html>"##;
        assert_eq!(
            parse_jav_guru_actress_photo(fallback).as_deref(),
            Some("https://jav.guru/avatar/bob.jpg")
        );
        assert_eq!(
            parse_jav_guru_actress_photo(r#"<img src="https://jav.guru/placeholder.png">"#),
            None
        );
    }

    #[test]
    fn parses_missav_actress_photo_and_rejects_logos() {
        let html = r#"<html><head><meta property="og:image" content="https://missav.ai/actress/alice.jpg"></head></html>"#;
        assert_eq!(
            parse_missav_actress_photo(html).as_deref(),
            Some("https://missav.ai/actress/alice.jpg")
        );
        let logo = r#"<meta property="og:image" content="https://missav.ai/favicon.ico">"#;
        assert_eq!(parse_missav_actress_photo(logo), None);
        assert_eq!(parse_missav_actress_photo("<html></html>"), None);
    }

    #[test]
    fn builds_strict_actress_and_search_urls() {
        assert_eq!(
            missav_actress_url("Alice Chen").unwrap().as_str(),
            "https://missav.ai/actresses/Alice%20Chen"
        );
        assert_eq!(missav_actress_url("  "), None);
        assert_eq!(
            missav_search_url("ABC-123").unwrap().as_str(),
            "https://missav.ai/search/ABC-123"
        );
        assert_eq!(
            supjav_search_url("ABC-123").unwrap().as_str(),
            "https://supjav.com/?s=ABC-123"
        );
        assert_eq!(
            jav_guru_url("ABC_123").unwrap().as_str(),
            "https://jav.guru/abc-123/"
        );
        assert_eq!(
            javdatabase_url("ABC 123").unwrap().as_str(),
            "https://www.javdatabase.com/movies/abc-123/"
        );
    }

    // ── 站內搜尋 ────────────────────────────────────────────

    #[test]
    fn validates_actress_urls() {
        let base = Url::parse("https://missav.ai/abc-123").unwrap();
        assert_eq!(
            resolve_actress_url("/actresses/alice", Some(&base))
                .unwrap()
                .as_str(),
            "https://missav.ai/actresses/alice"
        );
        assert_eq!(
            resolve_actress_url("https://missav.ai/actresses/bob", None)
                .unwrap()
                .as_str(),
            "https://missav.ai/actresses/bob"
        );
        // 非 https、非 MissAV 主機一律拒絕。
        assert_eq!(
            resolve_actress_url("http://missav.ai/actresses/alice", Some(&base)),
            None
        );
        assert_eq!(
            resolve_actress_url("https://evil.example/actresses/alice", Some(&base)),
            None
        );
        assert_eq!(resolve_actress_url("/actresses/alice", None), None);
    }

    #[test]
    fn finds_first_missav_video_url() {
        let html = r##"<html><body>
<div class="thumbnail"><a href="/search/abc-123">搜尋頁</a></div>
<div class="thumbnail"><a href="/dm1/new">沒有數字</a></div>
<div class="thumbnail"><a href="/abc-123">影片</a></div>
</body></html>"##;
        let base = Url::parse("https://missav.ai/search/abc-123").unwrap();
        assert_eq!(
            find_missav_video_url(html, &base).as_deref(),
            Some("https://missav.ai/abc-123")
        );
        assert_eq!(find_missav_video_url("<html></html>", &base), None);
    }

    #[test]
    fn finds_first_supjav_video_url() {
        let html = r##"<html><body>
<div class="post"><a href="/12345.html" title="影片">影片</a></div>
</body></html>"##;
        let base = Url::parse("https://supjav.com/?s=123").unwrap();
        assert_eq!(
            find_supjav_video_url(html, &base).as_deref(),
            Some("https://supjav.com/12345.html")
        );
        assert_eq!(find_supjav_video_url("<html></html>", &base), None);
    }

    // ── 跨站合併與照片 ─────────────────────────────────────

    #[test]
    fn english_metadata_only_fills_missing_fields() {
        let mut result = VideoMetadata {
            code: Some("ABC-123".to_owned()),
            title: Some("原標題".to_owned()),
            studio: Some("原片商".to_owned()),
            director: Some("原導演".to_owned()),
            actresses: vec!["原本女優".to_owned()],
            tags: vec!["原標籤".to_owned()],
            release_date: Some("2020-01-01".to_owned()),
            ..VideoMetadata::default()
        };
        let english = VideoMetadata {
            title: Some("英文標題".to_owned()),
            cover: Some("https://img.example/cover.jpg".to_owned()),
            duration: Some("1:00:00".to_owned()),
            studio: Some("英文片商".to_owned()),
            director: Some("英文導演".to_owned()),
            actresses: vec!["Alice".to_owned()],
            tags: vec!["English".to_owned()],
            release_date: Some("2024-05-06".to_owned()),
            ..VideoMetadata::default()
        };
        apply_english_metadata(&mut result, &english);
        assert_eq!(result.title.as_deref(), Some("原標題"));
        assert_eq!(result.studio.as_deref(), Some("原片商"));
        assert_eq!(result.director.as_deref(), Some("原導演"));
        assert_eq!(result.actresses, vec!["原本女優"]);
        assert_eq!(result.tags, vec!["原標籤"]);
        assert_eq!(result.release_date.as_deref(), Some("2020-01-01"));
        assert_eq!(
            result.cover.as_deref(),
            Some("https://img.example/cover.jpg")
        );
        assert_eq!(result.duration.as_deref(), Some("1:00:00"));
    }

    #[test]
    fn english_metadata_fills_empty_result() {
        let mut result = VideoMetadata {
            code: Some("ABC-123".to_owned()),
            ..VideoMetadata::default()
        };
        let english = VideoMetadata {
            title: Some("英文標題".to_owned()),
            actresses: vec!["Alice".to_owned(), "Alice".to_owned(), " Bob ".to_owned()],
            tags: vec!["Tag".to_owned(), "Tag".to_owned()],
            ..VideoMetadata::default()
        };
        apply_english_metadata(&mut result, &english);
        assert_eq!(result.title.as_deref(), Some("英文標題"));
        assert_eq!(result.actresses, vec!["Alice", "Bob"]);
        assert_eq!(result.tags, vec!["Tag"]);
    }

    #[test]
    fn merges_actress_photos_by_name() {
        let guru = JavGuruPage {
            metadata: VideoMetadata {
                actress_photos: vec!["https://jav.guru/g1.jpg".to_owned()],
                ..VideoMetadata::default()
            },
            actress_links: Vec::new(),
        };
        let database = VideoMetadata {
            actresses: vec!["Bob".to_owned(), "Carol".to_owned()],
            actress_photos: vec![
                "https://www.javdatabase.com/d1.jpg".to_owned(),
                "https://www.javdatabase.com/d2.jpg".to_owned(),
            ],
            ..VideoMetadata::default()
        };
        let mut result = VideoMetadata {
            actresses: vec!["Alice".to_owned(), "Bob".to_owned()],
            ..VideoMetadata::default()
        };
        merge_actress_photos(&mut result, &guru, &database);
        assert_eq!(
            result.actress_photos,
            vec![
                "https://jav.guru/g1.jpg",
                "https://www.javdatabase.com/d1.jpg"
            ]
        );
        assert_eq!(result.actress_photo(), Some("https://jav.guru/g1.jpg"));
    }

    // ── 快取 ────────────────────────────────────────────────

    #[test]
    fn cache_hits_and_evicts_oldest() {
        let mut cache = BoundedCache::new(4, 2);
        for index in 0..5 {
            cache.insert(format!("k{index}"), index);
        }
        // 對照原版：插入前才檢查，所以第 5 筆後有 5 筆。
        assert_eq!(cache.len(), 5);
        assert_eq!(cache.get("k0"), Some(&0));

        cache.insert("k5".to_owned(), 5);
        assert_eq!(cache.len(), 4);
        assert_eq!(cache.get("k0"), None);
        assert_eq!(cache.get("k1"), None);
        assert_eq!(cache.get("k2"), Some(&2));
        assert_eq!(cache.get("k5"), Some(&5));
        assert!(!cache.is_empty());
    }

    #[test]
    fn cache_overwrite_keeps_position() {
        let mut cache = BoundedCache::new(2, 1);
        cache.insert("a".to_owned(), 1);
        cache.insert("b".to_owned(), 2);
        cache.insert("a".to_owned(), 10);
        assert_eq!(cache.get("a"), Some(&10));
        // a 仍是第一筆，超限時先被淘汰。
        cache.insert("c".to_owned(), 3);
        cache.insert("d".to_owned(), 4);
        assert_eq!(cache.get("a"), None);
        assert_eq!(cache.get("b"), Some(&2));
    }

    #[test]
    fn metadata_fetcher_cache_hit() {
        let client = HttpClient::new(javdl_http::ClientOptions::default()).unwrap();
        let fetcher = MetadataFetcher::new(client);
        let metadata = VideoMetadata {
            title: Some("快取標題".to_owned()),
            ..VideoMetadata::default()
        };
        lock(&fetcher.cache).insert("https://missav.ai/abc-123".to_owned(), metadata.clone());
        assert_eq!(fetcher.cached("https://missav.ai/abc-123"), Some(metadata));
        assert_eq!(fetcher.cached("https://missav.ai/other"), None);
    }
}
