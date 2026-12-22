//! Metadata 抽取（HTML 解析）。
//!
//! 對照：`upstream/FetchJAV_Public/metadata_fetcher.py`。
//! 只做 HTML 解析，網路抓取由呼叫端負責。
//!
//! 未移植（都需要第二層網路請求，或原版由呼叫端另行搜尋）：
//! - 演員頭像頁（`_fetch_actress_page_photo`、`_resolve_actress_photo`）
//! - jav.guru／JAV Database 的跨站補欄位與演員照片
//! - `_find_missav_url`／`_find_supjav_url` 的站內搜尋
//!
//! 站點差異：`metadata_fetcher.py` 只有 JableTV／MissAV／SupJav。
//! Hanime1 的部分取自 `M3U8Sites/SiteHanime1.py`（標題、封面、公開日期）。

use std::collections::{HashMap, HashSet};
use std::fmt;

use html_escape::decode_html_entities;
use javdl_core::identity::{Site, site_from_url};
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
    }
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
}
