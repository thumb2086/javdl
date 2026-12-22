//! Huangguo（黃果短劇）adapter。
//!
//! 對照 `upstream/UAV-Downloader/src/uav_downloader/sites/huangguo.py`：
//! - URL 身分：`_parts`／`_video_parts` 與 `core/video_identity.huangguo_video_code`
//! - 頁面 metadata：`_initial_data`
//! - 集數展開：`HuangguoBrowser._fetch_episodes_uncached`
//! - 匿名播放：`_playback_data`
//! - 列表頁：`is_listing_url`／`page_url`／`_parse_videos`
//!
//! 調查：`rust/research/sites/huangguo.md`。合集與 HLS 下載流程不在本檔範圍。

use std::collections::HashSet;
use std::net::IpAddr;

use javdl_core::identity::Site;
use javdl_http::HttpClient;
use scraper::{Html, Selector};
use serde_json::Value;
use url::Url;

use crate::{ListingItem, PlaybackSource, SiteAdapter, SiteError, SiteFuture, VideoPage};

/// 站點根網址。
pub const HUANGGUO_ROOT: &str = "https://huangguoai.com";

const HOSTS: &[&str] = &["huangguoai.com", "www.huangguoai.com"];
/// 對照 `video_identity.huangguo_video_code` 的 2048 字元上限。
const MAX_URL_CHARS: usize = 2048;
/// 對照 `_initial_data`：內嵌 JSON 上限 1 MiB。
const MAX_INITIAL_JSON_CHARS: usize = 1024 * 1024;
/// 對照 `_MAX_EPISODES_PER_SERIES`。
const MAX_EPISODES: usize = 1000;
/// 對照 `_playback_data`：回應上限 256 KiB。
const MAX_PLAYBACK_BYTES: usize = 256 * 1024;
/// 對照 `core/config.py` 的預設 User-Agent。
const DEFAULT_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
     (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Huangguo adapter。
pub struct Huangguo;

// ── URL 身分 ────────────────────────────────────────────────────

/// 解析後的影片身分：作品 id 與集數。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoId {
    /// 正整數字串（不含前導 0）。
    pub series: String,
    /// 正整數字串（不含前導 0）；作品根頁代表第 1 集。
    pub episode: String,
}

impl VideoId {
    /// 對照 `huangguo_video_code`：`huangguo-{series}-ep-{episode}`。
    pub fn code(&self) -> String {
        format!("huangguo-{}-ep-{}", self.series, self.episode)
    }

    /// 播放 API 使用的 `id:ep` token。
    pub fn token(&self) -> String {
        format!("{}:{}", self.series, self.episode)
    }

    /// 對照 `canonical_url`：非 www 根網域，且 `ep-1` 正規化回作品根頁。
    pub fn canonical_url(&self) -> Option<Url> {
        let path = if self.episode == "1" {
            format!("/video/{}/", self.series)
        } else {
            format!("/video/{}/ep-{}/", self.series, self.episode)
        };
        Url::parse(&format!("{HUANGGUO_ROOT}{path}")).ok()
    }
}

fn positive_number(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_digit() && c != '0')
        && chars.all(|c| c.is_ascii_digit())
}

/// 對照 `_parts` 與 `huangguo_video_code`：先檢查原始字串，再解析網址。
pub fn video_id(raw: &str) -> Option<VideoId> {
    if raw.chars().count() > MAX_URL_CHARS {
        return None;
    }
    // 先拒絕 urlsplit／url 會默默清理或正規化的字元。
    if raw.chars().any(|c| {
        c.is_whitespace() || c == '\\' || c == '?' || c == '#' || (c as u32) < 0x20 || c == '\u{7f}'
    }) {
        return None;
    }
    // urlsplit 會保留空的 userinfo（`https://@host/`），但 url crate 解析後會丟掉，
    // 所以在解析前先檢查 authority 是否含 `@`。
    let authority = raw
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(raw)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    if authority.contains('@') {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    video_id_from_url(&url)
}

/// authority 是否含 `@`。
///
/// `urlsplit` 會保留空的 userinfo（`https://@host/`），但 url crate 解析後會丟掉，
/// 所以必須檢查原始字串的 authority。
fn authority_has_at(url: &Url) -> bool {
    url.as_str()
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url.as_str())
        .split(['/', '?', '#'])
        .next()
        .is_some_and(|authority| authority.contains('@'))
}

/// 從已解析的網址取出作品 id 與集數。
pub fn video_id_from_url(url: &Url) -> Option<VideoId> {
    if url.scheme() != "https"
        || !HOSTS.contains(&url.host_str()?)
        || !url.username().is_empty()
        || url.password().is_some()
        || authority_has_at(url)
        || !matches!(url.port(), None | Some(443))
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path().strip_suffix('/').unwrap_or(url.path());
    let rest = path.strip_prefix("/video/")?;
    let mut parts = rest.split('/');
    let series = parts.next()?;
    if !positive_number(series) {
        return None;
    }
    let episode = match parts.next() {
        None => "1".to_owned(),
        Some(part) => {
            let number = part.strip_prefix("ep-")?;
            if !positive_number(number) {
                return None;
            }
            number.to_owned()
        }
    };
    if parts.next().is_some() {
        return None;
    }
    Some(VideoId {
        series: series.to_owned(),
        episode,
    })
}

// ── 頁面 JSON ──────────────────────────────────────────────────

fn selector(css: &str) -> Result<Selector, SiteError> {
    Selector::parse(css).map_err(|_| SiteError::Parse(format!("Huangguo 選擇器無效: {css}")))
}

fn invalid_metadata() -> SiteError {
    SiteError::Parse("Huangguo 公開分集 metadata 無效".to_owned())
}

/// 對照 Python `str(value)` 的純量轉字串（只接受字串與數字）。
fn scalar_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// 抽出並驗證 `script#videoInitialData[type="application/json"]`。
///
/// 內嵌 script 只當 JSON 解析，絕不執行。
pub fn initial_data(html: &str, video: &VideoId) -> Result<Value, SiteError> {
    let document = Html::parse_document(html);
    let script_selector = selector(r#"script#videoInitialData[type="application/json"]"#)?;
    let script = document
        .select(&script_selector)
        .next()
        .ok_or_else(|| SiteError::Parse("Huangguo 分集頁缺少 videoInitialData".to_owned()))?;
    let text: String = script.text().collect();
    if text.chars().count() > MAX_INITIAL_JSON_CHARS {
        return Err(SiteError::Parse(
            "Huangguo videoInitialData 超過 1 MiB".to_owned(),
        ));
    }
    let data: Value = serde_json::from_str(&text).map_err(|_| invalid_metadata())?;
    let object = data.as_object().ok_or_else(invalid_metadata)?;
    if scalar_text(object.get("id")).as_deref() != Some(video.series.as_str())
        || scalar_text(object.get("ep")).as_deref() != Some(video.episode.as_str())
    {
        return Err(invalid_metadata());
    }
    Ok(data)
}

/// 對照 `_clean`：壓縮空白並截斷 1000 字。
fn clean_str(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(1000)
        .collect()
}

/// 對照 `_clean`：把 JSON 純量轉字串後再壓縮空白。
fn clean_text(value: Option<&Value>) -> String {
    let text = match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    };
    clean_str(&text)
}

/// 對照 Python 的真值判斷（用於私密播放器欄位）。
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}

// ── 集數清單 ──────────────────────────────────────────────────

/// 作品頁上的一個公開分集連結。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeLink {
    /// 正規化後的分集網址。
    pub url: Url,
    /// 正整數字串集數。
    pub episode: String,
}

/// 對照 `HuangguoBrowser._fetch_episodes_uncached`：
/// 只接受 `[data-web-play] a.hg-web-play__ep[data-ep-id][href]`，
/// 且 href 必須是同一作品、集數與 `data-ep-id` 一致的有效分集。
pub fn parse_episode_links(page_url: &Url, html: &str) -> Result<Vec<EpisodeLink>, SiteError> {
    let page = video_id_from_url(page_url).ok_or(SiteError::UnsupportedUrl)?;
    let document = Html::parse_document(html);
    let anchor_selector = selector(r#"[data-web-play] a.hg-web-play__ep[data-ep-id][href]"#)?;
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    for anchor in document.select(&anchor_selector) {
        let (Some(href), Some(episode_id)) = (
            anchor.value().attr("href"),
            anchor.value().attr("data-ep-id"),
        ) else {
            continue;
        };
        let Ok(url) = page_url.join(href) else {
            continue;
        };
        let Some(video) = video_id_from_url(&url) else {
            continue;
        };
        if video.series != page.series || video.episode != episode_id {
            continue;
        }
        let Some(canonical) = video.canonical_url() else {
            continue;
        };
        if !seen.insert(canonical.as_str().to_owned()) {
            continue;
        }
        links.push(EpisodeLink {
            url: canonical,
            episode: video.episode,
        });
        if links.len() > MAX_EPISODES {
            return Err(SiteError::Parse(
                "Huangguo 集數清單超過 1000 集上限".to_owned(),
            ));
        }
    }
    if links.is_empty() {
        return Err(SiteError::Parse(
            "Huangguo 沒有公開可播的分集連結".to_owned(),
        ));
    }
    // 依數值排序（Python 原版是字串排序，會得到 1, 10, 2…）。
    links.sort_by(|left, right| {
        left.episode
            .len()
            .cmp(&right.episode.len())
            .then_with(|| left.episode.cmp(&right.episode))
    });
    Ok(links)
}

// ── 列表頁 ────────────────────────────────────────────────────

/// 對照 `_MAX_SERIES_PER_PAGE`。
const MAX_SERIES_PER_PAGE: usize = 100;
/// 對照 `_parts`：列表頁原始網址長度上限。
const MAX_LISTING_URL_CHARS: usize = 8192;

/// 對照 `_LIST_PATH`：頻道、搜尋與可選頁碼。
fn is_listing_path(path: &str) -> bool {
    if !path.starts_with('/') {
        return false;
    }
    let trimmed = path.strip_suffix('/').unwrap_or(path);
    // 只允許一個結尾斜線，對照 `_LIST_PATH` 的 `/?$`。
    if trimmed.ends_with('/') {
        return false;
    }
    let mut parts = trimmed.split('/');
    if parts.next() != Some("") {
        return false;
    }
    match parts.next() {
        Some("ai-duanju" | "ai-manju") => match parts.next() {
            None => true,
            Some(page) => positive_number(page) && parts.next().is_none(),
        },
        Some("search") => {
            if parts.next() != Some("video") {
                return false;
            }
            let Some(term) = parts.next() else {
                return false;
            };
            if term.is_empty() {
                return false;
            }
            match parts.next() {
                None => true,
                Some(page) => positive_number(page) && parts.next().is_none(),
            }
        }
        _ => false,
    }
}

/// 對照 `_parts` 加上 `is_listing_url` 的主機／query／fragment 檢查。
fn listing_path(url: &Url) -> Option<&str> {
    if url.as_str().chars().count() > MAX_LISTING_URL_CHARS
        || url.scheme() != "https"
        || !HOSTS.contains(&url.host_str()?)
        || !url.username().is_empty()
        || url.password().is_some()
        || authority_has_at(url)
        || !matches!(url.port(), None | Some(443))
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path();
    is_listing_path(path).then_some(path)
}

/// 對照 `HuangguoBrowser.page_url`：先去掉既有的頁碼段，再依頁數重組。
///
/// 搜尋路徑有五段、頻道路徑有三段，避免把數字搜尋詞誤認成頁碼。
/// 原版對非列表網址會拋錯；這裡回傳型別是 `Url`，改為原樣回傳。
pub fn page_url(base: &Url, page: u32) -> Url {
    if listing_path(base).is_none() {
        return base.clone();
    }
    let mut segments: Vec<&str> = base.path().trim_end_matches('/').split('/').collect();
    let paged_index = if segments.get(1).copied() == Some("search") {
        5
    } else {
        3
    };
    if segments.len() == paged_index {
        segments.pop();
    }
    let path = segments.join("/");
    let suffix = if page <= 1 {
        "/".to_owned()
    } else {
        format!("/{page}/")
    };
    Url::parse(&format!("{HUANGGUO_ROOT}{path}{suffix}")).unwrap_or_else(|_| base.clone())
}

/// 對照 `_revision`：1–20 位、不含前導 0 的純數字。
fn valid_revision(text: &str) -> bool {
    positive_number(text) && text.chars().count() <= 20
}

/// 月的天數；月份不合法時回 `None`。
fn days_in_month(year: i64, month: i64) -> Option<i64> {
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    Some(match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return None,
    })
}

/// 解析 `YYYY-MM-DD`（不支援 Python 的週日期與基本格式）。
fn parse_iso_date(text: &str) -> Option<(i64, i64, i64)> {
    let mut parts = text.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: i64 = parts.next()?.parse().ok()?;
    let day: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=9999).contains(&year) {
        return None;
    }
    let limit = days_in_month(year, month)?;
    if day < 1 || day > limit {
        return None;
    }
    Some((year, month, day))
}

/// 解析 `±HH`, `±HHMM` 或 `±HH:MM` 時區，回傳秒數。
fn parse_offset(text: &str) -> Option<i64> {
    let sign = match text.chars().next()? {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let rest = &text[1..];
    let (hours, minutes) = match rest.split_once(':') {
        Some((hours, minutes)) => (hours, minutes),
        None if rest.len() == 4 => rest.split_at(2),
        None => (rest, "0"),
    };
    let hours: i64 = hours.parse().ok()?;
    let minutes: i64 = minutes.parse().ok()?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * (hours * 3600 + minutes * 60))
}

/// 解析時間 `HH:MM[:SS[.fff]]` 與可選時區，回傳 ((時, 分, 秒), 時區秒數)。
fn parse_iso_time(text: &str) -> Option<((i64, i64, i64), Option<i64>)> {
    let (clock, offset) = if let Some(clock) = text.strip_suffix('Z') {
        (clock, Some(0))
    } else if let Some(index) = text.rfind(['+', '-']) {
        (&text[..index], Some(parse_offset(&text[index..])?))
    } else {
        (text, None)
    };
    let mut parts = clock.split(':');
    let hour: i64 = parts.next()?.parse().ok()?;
    let minute: i64 = parts.next()?.parse().ok()?;
    let second: i64 = match parts.next() {
        Some(part) => part.split('.').next()?.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    Some(((hour, minute, second), offset))
}

/// 西曆日期 → 1970-01-01 起算的天數（Howard Hinnant 的演算法）。
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// 1970-01-01 起算的天數 → 西曆日期（Howard Hinnant 的演算法）。
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097; // 0..=146096
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn format_date(year: i64, month: i64, day: i64) -> Option<String> {
    if !(1..=9999).contains(&year) {
        return None;
    }
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

/// 對照 `_date` 的 epoch 分支：秒數一律轉成 UTC+8（台北）日期。
fn taipei_date_from_epoch(seconds: i64) -> Option<String> {
    if seconds <= 0 {
        return None;
    }
    let local = seconds.checked_add(8 * 3600)?;
    let (year, month, day) = civil_from_days(local.div_euclid(86_400));
    format_date(year, month, day)
}

/// 對照 `_date` 的 ISO 分支：有時區就換算台北，沒有就取原日期。
fn iso_date_to_taipei(text: &str) -> Option<String> {
    let (date_part, time_part) = match text.find(['T', ' ']) {
        Some(index) => (&text[..index], Some(&text[index + 1..])),
        None => (text, None),
    };
    let (year, month, day) = parse_iso_date(date_part)?;
    let Some(((hour, minute, second), Some(offset))) = time_part.and_then(parse_iso_time) else {
        return format_date(year, month, day);
    };
    let local = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second
        - offset
        + 8 * 3600;
    let (year, month, day) = civil_from_days(local.div_euclid(86_400));
    format_date(year, month, day)
}

/// 對照 `_date`：純數字當 epoch 秒，其餘當 ISO 日期字串。
fn parse_listing_date(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.chars().all(|c| c.is_ascii_digit()) {
        return taipei_date_from_epoch(text.parse().ok()?);
    }
    iso_date_to_taipei(text)
}

/// 對照 `_parse_videos`：解析列表頁的作品卡片。
///
/// 只取 latest 面板（`data-channel-panel="latest"` 或惰性
/// `template[data-panel-cards="latest"]`）；完全沒有 latest 時才退回沒有
/// `data-channel-panel` 的 `.hg-card-grid`。Hot／推薦卡片一律忽略。
pub fn parse_listing_page(url: &Url, html: &str) -> Result<Vec<ListingItem>, SiteError> {
    if listing_path(url).is_none() {
        return Err(SiteError::UnsupportedUrl);
    }
    let document = Html::parse_document(html);
    let listing_selector = selector("main .hg-list-page")?;
    let listing = document
        .select(&listing_selector)
        .next()
        .ok_or_else(|| SiteError::Parse("Huangguo 列表頁版面無法辨識".to_owned()))?;
    let latest_selector = selector(
        r#".hg-card-grid[data-channel-panel="latest"], template[data-panel-cards="latest"]"#,
    )?;
    let fallback_selector = selector(".hg-card-grid:not([data-channel-panel])")?;
    let card_selector = selector(".hg-drama-card")?;
    let mut panels: Vec<_> = listing.select(&latest_selector).collect();
    if panels.is_empty() {
        panels = listing.select(&fallback_selector).collect();
    }
    let cards: Vec<_> = panels
        .iter()
        .flat_map(|panel| panel.select(&card_selector))
        .collect();
    let root = Url::parse(HUANGGUO_ROOT)
        .map_err(|error| SiteError::Parse(format!("Huangguo 站點根網址無效: {error}")))?;
    let cover_selector = selector("a.hg-drama-card__cover-link[href]")?;
    let title_selector = selector(".hg-drama-card__title a")?;
    let updated_selector = selector("[data-ep-at]")?;
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    for card in &cards {
        let Some(anchor) = card.select(&cover_selector).next() else {
            continue;
        };
        let Some(href) = anchor.value().attr("href") else {
            continue;
        };
        let Ok(absolute) = root.join(href) else {
            continue;
        };
        let Some(canonical) = video_id_from_url(&absolute).and_then(|video| video.canonical_url())
        else {
            continue;
        };
        if !seen.insert(canonical.as_str().to_owned()) {
            continue;
        }
        if seen.len() > MAX_SERIES_PER_PAGE {
            return Err(SiteError::Parse(
                "Huangguo 列表超過每頁作品數量上限".to_owned(),
            ));
        }
        let title = card
            .select(&title_selector)
            .next()
            .map(|element| {
                clean_str(
                    &element
                        .text()
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            })
            .unwrap_or_default();
        let date = card
            .select(&updated_selector)
            .next()
            .and_then(|element| element.value().attr("data-ep-at"))
            .and_then(parse_listing_date);
        items.push(ListingItem {
            url: canonical,
            title,
            // 原版刻意不取封面：站方縮圖走另一套加密圖片協定。
            cover: None,
            duration: None,
            date,
        });
    }
    if items.is_empty() {
        let has_total = panels.iter().any(|panel| {
            panel
                .value()
                .attr("data-panel-total")
                .is_some_and(valid_revision)
        });
        // 「合法空列表」與「版面壞掉」必須分開：有卡片卻解析不出、
        // 面板宣稱有總數、或完全沒有面板卻出現卡片，都算壞掉。
        if !cards.is_empty()
            || has_total
            || (panels.is_empty() && listing.select(&card_selector).next().is_some())
        {
            return Err(SiteError::Parse(
                "Huangguo latest 列表無法使用：找不到預期的作品卡片".to_owned(),
            ));
        }
    }
    Ok(items)
}

// ── 播放 API ──────────────────────────────────────────────────

/// playback 回應中的 CDN 授權資訊。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CdnAuth {
    pub auth: String,
    pub app: String,
    /// `m3u8Enabled`：manifest 是否要帶 CDN 標頭。
    pub manifest: bool,
    /// `otherEnabled`：分段／金鑰是否要帶 CDN 標頭。
    pub other: bool,
}

impl CdnAuth {
    /// 對照 `_media_headers`：manifest 請求要附加的 CDN 標頭。
    pub fn manifest_headers(&self) -> Vec<(String, String)> {
        if !self.manifest || self.auth.is_empty() || self.app.is_empty() {
            return Vec::new();
        }
        vec![
            ("x-cdn-auth".to_owned(), self.auth.clone()),
            ("x-cdn-app".to_owned(), self.app.clone()),
        ]
    }
}

/// playback 回應中和播放來源有關的欄位。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playback {
    /// `streams.main`。
    pub main: String,
    pub cdn: CdnAuth,
}

/// 對照 `playback['streams'].get('main')`。
pub fn streams_main(data: &Value) -> Option<&str> {
    data.get("streams")?
        .get("main")?
        .as_str()
        .filter(|text| !text.is_empty())
}

fn playback_refused() -> SiteError {
    SiteError::Parse("Huangguo 匿名播放 metadata 被拒絕".to_owned())
}

fn playback_invalid() -> SiteError {
    SiteError::Parse("Huangguo 播放 metadata 身分或格式無效".to_owned())
}

fn text_value(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

/// CDN 標頭值必須有長度上限且不含空白／控制字元。
fn valid_cdn_metadata(value: &str, app: &str) -> bool {
    !value.is_empty()
        && !app.is_empty()
        && value.chars().count() <= 2048
        && app.chars().count() <= 64
        && !value
            .chars()
            .chain(app.chars())
            .any(|c| c <= ' ' || c == '\u{7f}')
}

fn cdn_flag(cdn: &serde_json::Map<String, Value>, name: &str) -> Result<bool, SiteError> {
    match cdn.get(name) {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(SiteError::Parse("Huangguo CDN 旗標無效".to_owned())),
    }
}

/// 解析 playback 回應：驗證 wrapper、身分與格式，取出 `streams.main`。
pub fn playback_from_json(json: &str, series: &str, episode: &str) -> Result<Playback, SiteError> {
    let wrapper: Value = serde_json::from_str(json)
        .map_err(|_| SiteError::Parse("Huangguo 播放 API 回應不是合法 JSON".to_owned()))?;
    let wrapper = wrapper.as_object().ok_or_else(playback_refused)?;
    let accepted = wrapper.get("status").and_then(Value::as_i64) == Some(1)
        || wrapper.get("code").and_then(Value::as_i64) == Some(200);
    if !accepted {
        return Err(playback_refused());
    }
    let data_value = wrapper.get("data").ok_or_else(playback_invalid)?;
    let data = data_value.as_object().ok_or_else(playback_invalid)?;
    if scalar_text(data.get("id")).as_deref() != Some(series)
        || scalar_text(data.get("ep")).as_deref() != Some(episode)
        || data.get("manifest_method").and_then(Value::as_str) != Some("GET")
        || !data.get("streams").is_some_and(Value::is_object)
        || !data.get("cdn").is_some_and(Value::is_object)
    {
        return Err(playback_invalid());
    }
    let main = streams_main(data_value).ok_or_else(playback_invalid)?;
    let cdn = data
        .get("cdn")
        .and_then(Value::as_object)
        .ok_or_else(playback_invalid)?;
    let manifest = cdn_flag(cdn, "m3u8Enabled")?;
    let other = cdn_flag(cdn, "otherEnabled")?;
    let auth_key = text_value(cdn.get("authKey"));
    let auth_value = text_value(cdn.get("authValue"));
    let app = text_value(cdn.get("app"));
    let cdn =
        if auth_key.eq_ignore_ascii_case("x-cdn-auth") && valid_cdn_metadata(&auth_value, &app) {
            CdnAuth {
                auth: auth_value,
                app,
                manifest,
                other,
            }
        } else if manifest || other {
            return Err(SiteError::Parse(
                "Huangguo CDN 標頭 metadata 無效".to_owned(),
            ));
        } else {
            CdnAuth::default()
        };
    Ok(Playback {
        main: main.to_owned(),
        cdn,
    })
}

fn referer_headers(page_url: &Url) -> Vec<(String, String)> {
    vec![
        ("Referer".to_owned(), page_url.to_string()),
        ("Origin".to_owned(), HUANGGUO_ROOT.to_owned()),
    ]
}

fn validate_playback_identity(series: &str, episode: &str) -> Result<(), SiteError> {
    let series_number: i64 = series
        .parse()
        .map_err(|_| SiteError::Parse("Huangguo 分集身分超出範圍".to_owned()))?;
    let episode_number: i64 = episode
        .parse()
        .map_err(|_| SiteError::Parse("Huangguo 分集身分超出範圍".to_owned()))?;
    if series.len() > 19
        || series_number <= 0
        || episode_number <= 0
        || episode_number > i64::from(i32::MAX)
    {
        return Err(SiteError::Parse("Huangguo 分集身分超出範圍".to_owned()));
    }
    Ok(())
}

async fn resolve_playback(
    client: &HttpClient,
    page: &VideoPage,
    token: &str,
) -> Result<PlaybackSource, SiteError> {
    let (series, episode) = token
        .split_once(':')
        .ok_or_else(|| SiteError::Parse("Huangguo 播放 token 無效（預期 id:ep）".to_owned()))?;
    validate_playback_identity(series, episode)?;
    let endpoint = Url::parse(&format!(
        "{HUANGGUO_ROOT}/api/videos/{series}/episodes/{episode}/playback"
    ))
    .map_err(|error| SiteError::Parse(format!("Huangguo 播放 API 網址無效: {error}")))?;
    let headers = vec![
        ("Content-Type".to_owned(), "application/json".to_owned()),
        ("Referer".to_owned(), page.url.to_string()),
        ("Origin".to_owned(), HUANGGUO_ROOT.to_owned()),
        ("User-Agent".to_owned(), DEFAULT_USER_AGENT.to_owned()),
    ];
    let response = client
        .request("POST", &endpoint, &headers, Some(b"{}"))
        .await
        .map_err(|error| match error {
            javdl_http::HttpError::Status(status @ (401 | 403)) => {
                SiteError::Parse(format!("Huangguo 匿名播放被拒絕（HTTP {status}）"))
            }
            other => SiteError::Parse(format!("Huangguo 播放 API 請求失敗: {other}")),
        })?;
    if response.bytes.len() > MAX_PLAYBACK_BYTES {
        return Err(SiteError::Parse(
            "Huangguo 播放 metadata 超過 256 KiB".to_owned(),
        ));
    }
    let body = std::str::from_utf8(&response.bytes)
        .map_err(|_| SiteError::Parse("Huangguo 播放 API 回應不是 UTF-8".to_owned()))?;
    let playback = playback_from_json(body, series, episode)?;
    let url = Url::parse(&playback.main)
        .map_err(|error| SiteError::Parse(format!("Huangguo 播放來源網址無效: {error}")))?;
    let mut headers = referer_headers(&page.url);
    headers.extend(playback.cdn.manifest_headers());
    Ok(PlaybackSource::Hls { url, headers })
}

// ── 公開播放來源驗證 ──────────────────────────────────────────

fn is_global_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            !(ip.is_private()
                || ip.is_loopback()
                || ip.is_link_local()
                || ip.is_broadcast()
                || ip.is_documentation()
                || ip.is_unspecified()
                || ip.is_multicast())
        }
        IpAddr::V6(ip) => {
            let first = ip.segments()[0];
            !(ip.is_loopback()
                || ip.is_unspecified()
                || ip.is_multicast()
                || first & 0xfe00 == 0xfc00 // fc00::/7 唯一本地位址
                || first & 0xffc0 == 0xfe80) // fe80::/10 連結本地位址
        }
    }
}

fn valid_hostname(host: &str) -> bool {
    !host.is_empty()
        && host.contains('.')
        && !host.contains("..")
        && host.split('.').all(|label| {
            !label.is_empty()
                && label
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric())
                && label
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_ascii_alphanumeric())
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// 對照 `_public_https_url`（不含 DNS 解析；DNS 檢查由 HTTP client 負責）。
fn is_public_https(url: &Url) -> bool {
    if url.scheme() != "https"
        || url.fragment().is_some()
        || !matches!(url.port(), None | Some(443))
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_lowercase();
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
    {
        return false;
    }
    // IPv6 主機在 url crate 裡帶方括號，先去掉再判斷。
    let address = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(&host);
    match address.parse::<IpAddr>() {
        Ok(address) => is_global_address(address),
        Err(_) => valid_hostname(&host),
    }
}

fn video_src(value: Option<&Value>) -> Result<Option<&str>, SiteError> {
    let invalid = || SiteError::Parse("Huangguo videoSrc 不是有效網址".to_owned());
    match value {
        Some(Value::String(text)) if !text.is_empty() => Ok(Some(text)),
        Some(Value::String(_)) | Some(Value::Null) | Some(Value::Bool(false)) | None => Ok(None),
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => Ok(None),
        // 空容器在原版是 falsy，會落到播放 API 分支。
        Some(Value::Array(items)) if items.is_empty() => Ok(None),
        Some(Value::Object(map)) if map.is_empty() => Ok(None),
        Some(_) => Err(invalid()),
    }
}

// ── Adapter ───────────────────────────────────────────────────

impl SiteAdapter for Huangguo {
    fn site(&self) -> Site {
        Site::Huangguo
    }

    fn mirror_hosts(&self) -> &'static [&'static str] {
        HOSTS
    }

    fn matches(&self, url: &Url) -> bool {
        url.as_str().chars().count() <= MAX_URL_CHARS && video_id_from_url(url).is_some()
    }

    fn matches_listing(&self, url: &Url) -> bool {
        listing_path(url).is_some()
    }

    fn parse_listing(&self, url: &Url, html: &str) -> Result<Vec<ListingItem>, SiteError> {
        parse_listing_page(url, html)
    }

    fn parse_video_page(&self, url: &Url, html: &str) -> Result<VideoPage, SiteError> {
        let video = video_id_from_url(url).ok_or(SiteError::UnsupportedUrl)?;
        let data = initial_data(html, &video)?;
        if ["videoApi", "videoKey", "videoIv"]
            .iter()
            .any(|key| truthy(data.get(*key)))
        {
            return Err(SiteError::Parse("Huangguo 私密播放器來源不支援".to_owned()));
        }
        let title = clean_text(data.get("title"));
        if title.is_empty() {
            return Err(SiteError::MissingField("title"));
        }
        let page_url = video.canonical_url().unwrap_or_else(|| url.clone());
        let source = match video_src(data.get("videoSrc"))? {
            Some(text) => {
                let source_url = Url::parse(text)
                    .map_err(|_| SiteError::Parse("Huangguo videoSrc 不是有效網址".to_owned()))?;
                if !is_public_https(&source_url)
                    || !source_url.path().to_lowercase().ends_with(".m3u8")
                {
                    return Err(SiteError::Parse(
                        "Huangguo 沒有公開的 HTTPS HLS 來源".to_owned(),
                    ));
                }
                PlaybackSource::Hls {
                    url: source_url,
                    headers: referer_headers(&page_url),
                }
            }
            None => PlaybackSource::Embed {
                server: "huangguo-playback".to_owned(),
                token: video.token(),
            },
        };
        Ok(VideoPage {
            url: page_url,
            title,
            cover: None,
            code: video.code(),
            sources: vec![source],
        })
    }

    fn resolve_sources<'a>(
        &'a self,
        client: &'a HttpClient,
        page: &'a VideoPage,
        _html: &'a str,
    ) -> SiteFuture<'a, Result<Vec<PlaybackSource>, SiteError>> {
        Box::pin(async move {
            let mut resolved = Vec::new();
            for source in &page.sources {
                match source {
                    PlaybackSource::Embed { server, token } if server == "huangguo-playback" => {
                        resolved.push(resolve_playback(client, page, token).await?);
                    }
                    // 其他站點的播放器入口不是本 adapter 的責任。
                    PlaybackSource::Embed { .. } => {}
                    direct => resolved.push(direct.clone()),
                }
            }
            Ok(resolved)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn url(text: &str) -> Url {
        Url::parse(text).expect("固定測試網址")
    }

    fn payload(overrides: Value) -> String {
        let mut data = json!({
            "id": "42",
            "ep": 1,
            "title": "Sample Drama",
            "videoSrc": "https://cdn.example.test/show/index.m3u8?sig=fresh",
            "cdnM3u8Enabled": true,
            "cdnOtherEnabled": false,
            "cdnAuthKey": "x-cdn-auth",
            "cdnAuthValue": "fixture-auth",
            "cdnApp": "150"
        });
        merge_object(data.as_object_mut(), overrides.as_object());
        serde_json::to_string(&data).expect("測試 JSON")
    }

    fn merge_object(
        target: Option<&mut serde_json::Map<String, Value>>,
        extra: Option<&serde_json::Map<String, Value>>,
    ) {
        if let (Some(target), Some(extra)) = (target, extra) {
            for (key, value) in extra {
                target.insert(key.clone(), value.clone());
            }
        }
    }

    fn detail(data: &str) -> String {
        format!(
            r#"<html><head><script id="videoInitialData" type="application/json">{data}</script></head>
<body><div data-web-play><div class="hg-web-play__ep-grid">
<a class="hg-web-play__ep" data-ep-id="1" href="/video/42/">1</a>
<span class="hg-web-play__ep" data-ep-id="2">Unavailable</span>
<a class="hg-web-play__ep" data-ep-id="3" href="/video/42/ep-3/">3</a>
<a class="hg-web-play__ep" data-ep-id="3" href="/video/42/ep-3/">Duplicate</a>
<a class="hg-web-play__ep" data-ep-id="4" href="/video/42/ep-9/">Wrong</a>
<a class="hg-web-play__ep" data-ep-id="1" href="/video/999/">Recommendation</a>
</div></div></body></html>"#
        )
    }

    fn detail_without_episodes(data: &str) -> String {
        format!(r#"<script id="videoInitialData" type="application/json">{data}</script>"#)
    }

    // ── URL 驗證 ──────────────────────────────────────────────

    #[test]
    fn accepts_canonical_video_urls() {
        for (raw, series, episode) in [
            ("https://huangguoai.com/video/42/", "42", "1"),
            ("https://www.huangguoai.com/video/42/ep-3/", "42", "3"),
            ("https://huangguoai.com/video/42/ep-1/", "42", "1"),
            ("https://huangguoai.com/video/42", "42", "1"),
            ("https://huangguoai.com:443/video/42/", "42", "1"),
        ] {
            let video = video_id(raw).unwrap_or_else(|| panic!("應接受 {raw}"));
            assert_eq!(video.series, series, "{raw}");
            assert_eq!(video.episode, episode, "{raw}");
            assert!(Huangguo.matches(&url(raw)), "matches 應接受 {raw}");
        }
    }

    #[test]
    fn rejects_unrelated_or_ambiguous_urls() {
        let long = format!(
            "https://huangguoai.com/video/42/{}",
            "a".repeat(MAX_URL_CHARS)
        );
        let mut cases = vec![
            "http://huangguoai.com/video/42/",
            "https://huangguoai.com.evil.test/video/42/",
            "https://evil.test/huangguoai.com/video/42/",
            "https://user:secret@huangguoai.com/video/42/",
            "https://@huangguoai.com/video/42/",
            "https://huangguoai.com:444/video/42/",
            "https://huangguoai.com/video/42/ep-0/",
            "https://huangguoai.com/video/42/ep-03/",
            "https://huangguoai.com/video/42/ep-3/extra",
            "https://huangguoai.com/video/42/?ep=3",
            "https://huangguoai.com/video/42/?utm_source=test",
            "https://huangguoai.com/video/42/#player",
            "https://huangguoai.com/video/42/?",
            "https://huangguoai.com/video/42/#",
            "https://huangguoai.com/video/42/\n",
            "https://huangguoai.com/video/42/%2e%2e/",
            "https://huangguoai.com/video/42\\ep-3/",
            "https://huangguoai.com/newest",
            "https://huangguoai.com/video/0/",
            "https://huangguoai.com/video/042/",
        ];
        cases.push(long.as_str());
        for raw in cases {
            assert!(video_id(raw).is_none(), "應拒絕 {raw:?}");
        }
    }

    #[test]
    fn matches_rejects_non_video_pages() {
        assert!(Huangguo.matches(&url("https://huangguoai.com/video/42/")));
        assert!(!Huangguo.matches(&url("https://huangguoai.com/newest")));
        assert!(!Huangguo.matches(&url("https://huangguoai.com/video/42/?ep=3")));
        assert!(!Huangguo.matches(&url("https://huangguoai.com/video/42/#player")));
    }

    // ── 頁面 JSON ────────────────────────────────────────────

    #[test]
    fn extracts_initial_data_and_rejects_mismatches() {
        let page = url("https://huangguoai.com/video/42/");
        let video = video_id_from_url(&page).expect("測試網址");
        let data = initial_data(&detail(&payload(Value::Null)), &video).expect("合法 payload");
        assert_eq!(
            data.get("title").and_then(Value::as_str),
            Some("Sample Drama")
        );

        for changes in [
            json!({"id": "43"}),
            json!({"ep": 2}),
            json!({"ep": true}),
            json!({"ep": 1.5}),
        ] {
            let html = detail(&payload(changes.clone()));
            assert!(
                matches!(initial_data(&html, &video), Err(SiteError::Parse(_))),
                "應拒絕 {changes}"
            );
        }

        let inline =
            r#"<script id="videoInitialData" type="application/json">window.attack()</script>"#;
        assert!(matches!(
            initial_data(inline, &video),
            Err(SiteError::Parse(_))
        ));
        assert!(matches!(
            initial_data("<html></html>", &video),
            Err(SiteError::Parse(_))
        ));
    }

    // ── 集數清單 ────────────────────────────────────────────

    #[test]
    fn parses_public_episode_links() {
        let page = url("https://huangguoai.com/video/42/");
        let links = parse_episode_links(&page, &detail(&payload(Value::Null))).expect("集數清單");
        assert_eq!(
            links
                .iter()
                .map(|link| link.episode.as_str())
                .collect::<Vec<_>>(),
            ["1", "3"]
        );
        assert_eq!(links[0].url.as_str(), "https://huangguoai.com/video/42/");
        assert_eq!(
            links[1].url.as_str(),
            "https://huangguoai.com/video/42/ep-3/"
        );

        assert!(matches!(
            parse_episode_links(&page, &detail_without_episodes(&payload(Value::Null))),
            Err(SiteError::Parse(_))
        ));
    }

    #[test]
    fn orders_episodes_numerically() {
        let page = url("https://huangguoai.com/video/42/");
        let html = r#"<div data-web-play>
            <a class="hg-web-play__ep" data-ep-id="10" href="/video/42/ep-10/">10</a>
            <a class="hg-web-play__ep" data-ep-id="2" href="/video/42/ep-2/">2</a>
        </div>"#;
        let links = parse_episode_links(&page, html).expect("集數清單");
        assert_eq!(
            links
                .iter()
                .map(|link| link.episode.as_str())
                .collect::<Vec<_>>(),
            ["2", "10"]
        );
    }

    // ── 影片頁解析 ──────────────────────────────────────────

    #[test]
    fn parses_hls_source_with_referer_and_origin() {
        let page = url("https://huangguoai.com/video/42/");
        let parsed = Huangguo
            .parse_video_page(&page, &detail(&payload(Value::Null)))
            .expect("影片頁");
        assert_eq!(parsed.title, "Sample Drama");
        assert_eq!(parsed.code, "huangguo-42-ep-1");
        assert_eq!(parsed.cover, None);
        match &parsed.sources[0] {
            PlaybackSource::Hls {
                url: source,
                headers,
            } => {
                assert_eq!(
                    source.as_str(),
                    "https://cdn.example.test/show/index.m3u8?sig=fresh"
                );
                assert!(headers.contains(&("Referer".to_owned(), page.to_string())));
                assert!(headers.contains(&("Origin".to_owned(), HUANGGUO_ROOT.to_owned())));
            }
            other => panic!("預期 HLS，得到 {other:?}"),
        }
    }

    #[test]
    fn empty_video_src_becomes_playback_embed() {
        let page = url("https://www.huangguoai.com/video/42/ep-3/");
        let parsed = Huangguo
            .parse_video_page(&page, &detail(&payload(json!({"ep": 3, "videoSrc": ""}))))
            .expect("影片頁");
        assert_eq!(parsed.url.as_str(), "https://huangguoai.com/video/42/ep-3/");
        assert_eq!(
            parsed.sources,
            vec![PlaybackSource::Embed {
                server: "huangguo-playback".to_owned(),
                token: "42:3".to_owned(),
            }]
        );
    }

    #[test]
    fn rejects_private_or_non_hls_sources() {
        let page = url("https://huangguoai.com/video/42/");
        for source in [
            "http://cdn.example.test/index.m3u8",
            "https://127.0.0.1/index.m3u8",
            "https://10.0.0.1/index.m3u8",
            "https://cdn.example.test/video.mp4",
        ] {
            let html = detail(&payload(json!({"videoSrc": source})));
            assert!(
                matches!(
                    Huangguo.parse_video_page(&page, &html),
                    Err(SiteError::Parse(_))
                ),
                "應拒絕 {source}"
            );
        }
        let private_player = detail(&payload(json!({"videoApi": "/private/player"})));
        assert!(matches!(
            Huangguo.parse_video_page(&page, &private_player),
            Err(SiteError::Parse(_))
        ));
    }

    // ── 播放 API ────────────────────────────────────────────

    fn playback(data_changes: Value, wrapper_changes: Value) -> String {
        let mut wrapper = json!({
            "status": 1,
            "data": {
                "id": "42",
                "ep": 1,
                "manifest_method": "GET",
                "streams": {"main": "https://cdn.example.test/main.m3u8?sig=1"},
                "cdn": {
                    "authKey": "x-cdn-auth",
                    "authValue": "fixture-auth",
                    "app": "150",
                    "m3u8Enabled": true,
                    "otherEnabled": false
                }
            }
        });
        merge_object(wrapper.as_object_mut(), wrapper_changes.as_object());
        merge_object(
            wrapper.get_mut("data").and_then(Value::as_object_mut),
            data_changes.as_object(),
        );
        serde_json::to_string(&wrapper).expect("測試 JSON")
    }

    #[test]
    fn extracts_streams_main_and_cdn_headers() {
        let text = playback(json!({}), json!({}));
        let parsed = playback_from_json(&text, "42", "1").expect("合法回應");
        assert_eq!(parsed.main, "https://cdn.example.test/main.m3u8?sig=1");
        assert_eq!(parsed.cdn.manifest_headers().len(), 2);

        let data = json!({"streams": {"main": "https://cdn.example.test/main.m3u8"}});
        assert_eq!(
            streams_main(&data),
            Some("https://cdn.example.test/main.m3u8")
        );
        assert_eq!(streams_main(&json!({"streams": {}})), None);
    }

    #[test]
    fn accepts_status_one_or_code_two_hundred() {
        let by_status = playback(json!({}), json!({"status": 1}));
        assert!(playback_from_json(&by_status, "42", "1").is_ok());
        let by_code = playback(json!({}), json!({"status": 0, "code": 200}));
        assert!(playback_from_json(&by_code, "42", "1").is_ok());
        let refused = playback(json!({}), json!({"status": 0, "code": 0}));
        assert!(matches!(
            playback_from_json(&refused, "42", "1"),
            Err(SiteError::Parse(_))
        ));
    }

    #[test]
    fn rejects_invalid_playback_identity_or_format() {
        for data in [
            json!({"id": "43"}),
            json!({"ep": 2}),
            json!({"manifest_method": "POST"}),
            json!({"streams": {}}),
            json!({"streams": {"main": ""}}),
            json!({"cdn": []}),
        ] {
            let text = playback(data.clone(), json!({}));
            assert!(
                matches!(
                    playback_from_json(&text, "42", "1"),
                    Err(SiteError::Parse(_))
                ),
                "應拒絕 {data}"
            );
        }
        assert!(matches!(
            playback_from_json("not json", "42", "1"),
            Err(SiteError::Parse(_))
        ));
    }

    #[test]
    fn cdn_headers_follow_manifest_flag() {
        let manifest = playback(json!({}), json!({}));
        let parsed = playback_from_json(&manifest, "42", "1").expect("合法回應");
        assert_eq!(parsed.cdn.manifest_headers().len(), 2);

        let other_only = playback(
            json!({"cdn": {
                "authKey": "x-cdn-auth",
                "authValue": "fixture-auth",
                "app": "150",
                "m3u8Enabled": false,
                "otherEnabled": true
            }}),
            json!({}),
        );
        let parsed = playback_from_json(&other_only, "42", "1").expect("合法回應");
        assert!(parsed.cdn.manifest_headers().is_empty());

        let bad_flag = playback(json!({"cdn": {"m3u8Enabled": "yes"}}), json!({}));
        assert!(matches!(
            playback_from_json(&bad_flag, "42", "1"),
            Err(SiteError::Parse(_))
        ));

        let bad_auth = playback(
            json!({"cdn": {"authKey": "Authorization", "m3u8Enabled": true}}),
            json!({}),
        );
        assert!(matches!(
            playback_from_json(&bad_auth, "42", "1"),
            Err(SiteError::Parse(_))
        ));
    }

    // ── 列表頁 ──────────────────────────────────────────────

    fn listing_html(cards: &str) -> String {
        format!(
            r#"<main><section class="hg-list-page">
<div class="hg-card-grid" data-channel-panel="latest">{cards}</div>
</section></main>"#
        )
    }

    fn listing_card(series: &str, title: &str, updated: Option<&str>) -> String {
        let updated = updated
            .map(|value| format!(r#"<span data-ep-at="{value}"></span>"#))
            .unwrap_or_default();
        format!(
            r#"<div class="hg-drama-card"><a class="hg-drama-card__cover-link" href="/video/{series}/"></a>
<h3 class="hg-drama-card__title"><a>{title}</a></h3>{updated}</div>"#
        )
    }

    #[test]
    fn matches_listing_accepts_channels_search_and_page_numbers() {
        for accepted in [
            "https://huangguoai.com/ai-duanju/",
            "https://huangguoai.com/ai-duanju",
            "https://www.huangguoai.com/ai-manju/3/",
            "https://huangguoai.com/search/video/foo/",
            "https://huangguoai.com/search/video/123/2/",
        ] {
            assert!(
                Huangguo.matches_listing(&url(accepted)),
                "應接受 {accepted}"
            );
        }
        for rejected in [
            "https://huangguoai.com/video/42/",
            "https://huangguoai.com/newest",
            "https://huangguoai.com/ai-huanlian/",
            "https://huangguoai.com/ai-duanju/0/",
            "https://huangguoai.com/ai-duanju/01/",
            "https://huangguoai.com/ai-duanju/?page=2",
            "https://huangguoai.com/ai-duanju/#top",
            "http://huangguoai.com/ai-duanju/",
            "https://evil.test/ai-duanju/",
            "https://huangguoai.com/search/video/",
            "https://huangguoai.com/search/video/foo/bar/",
        ] {
            assert!(
                !Huangguo.matches_listing(&url(rejected)),
                "應拒絕 {rejected}"
            );
        }
        // 影片頁仍只由 matches 認領。
        let video = url("https://huangguoai.com/video/42/");
        assert!(Huangguo.matches(&video));
        assert!(!Huangguo.matches_listing(&video));
    }

    #[test]
    fn parses_latest_panel_and_ignores_hot_recommendations() {
        let html = r#"<div class="hg-search-suggest">
<div class="hg-drama-card"><a class="hg-drama-card__cover-link" href="/video/98/"></a></div></div>
<main><section class="hg-list-page">
<div class="hg-card-grid" data-channel-panel="latest" data-panel-total="136" hidden></div>
<div class="hg-card-grid is-active" data-channel-panel="hot">
<div class="hg-drama-card"><a class="hg-drama-card__cover-link" href="/video/99/"></a></div></div>
<template data-panel-cards="latest">
<div class="hg-drama-card"><a class="hg-drama-card__cover-link" href="/video/42/"></a>
<h3 class="hg-drama-card__title"><a>  Series
  42 </a></h3><span data-ep-at="1793629019"></span></div>
<div class="hg-drama-card"><a class="hg-drama-card__cover-link" href="https://www.huangguoai.com/video/42/ep-2/"></a></div>
<div class="hg-drama-card"><a class="hg-drama-card__cover-link" href="/video/42/"></a></div>
</template>
</section></main>"#;
        let items =
            parse_listing_page(&url("https://huangguoai.com/ai-duanju/"), html).expect("列表頁");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].url.as_str(), "https://huangguoai.com/video/42/");
        assert_eq!(items[0].title, "Series 42");
        assert_eq!(items[0].cover, None);
        assert_eq!(items[0].duration, None);
        assert_eq!(items[0].date.as_deref(), Some("2026-11-02"));
        assert_eq!(
            items[1].url.as_str(),
            "https://huangguoai.com/video/42/ep-2/"
        );
        assert_eq!(items[1].title, "");
        assert_eq!(items[1].date, None);
    }

    #[test]
    fn listing_without_panel_attribute_uses_fallback_grid() {
        let html = r#"<main><section class="hg-list-page"><div class="hg-card-grid">
<div class="hg-drama-card"><a class="hg-drama-card__cover-link" href="/video/42/ep-2/"></a></div>
</div></section></main>"#;
        let items =
            parse_listing_page(&url("https://huangguoai.com/ai-manju/"), html).expect("列表頁");
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].url.as_str(),
            "https://huangguoai.com/video/42/ep-2/"
        );
    }

    #[test]
    fn listing_skips_cards_with_missing_or_invalid_links() {
        let html = listing_html(
            r#"<div class="hg-drama-card"></div>
<div class="hg-drama-card"><a class="hg-drama-card__cover-link"></a></div>
<div class="hg-drama-card"><a class="hg-drama-card__cover-link" href="https://evil.test/video/1/"></a></div>
<div class="hg-drama-card"><a class="hg-drama-card__cover-link" href="/video/0/"></a></div>
<div class="hg-drama-card"><a class="hg-drama-card__cover-link" href="/video/7/"></a></div>"#,
        );
        let items =
            parse_listing_page(&url("https://huangguoai.com/ai-duanju/"), &html).expect("列表頁");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].url.as_str(), "https://huangguoai.com/video/7/");
        assert!(items[0].title.is_empty());
    }

    #[test]
    fn recognized_empty_listing_is_ok() {
        let html = r#"<main><section class="hg-list-page"></section></main>"#;
        let items = parse_listing_page(&url("https://huangguoai.com/ai-duanju/"), html)
            .expect("合法空列表");
        assert!(items.is_empty());
    }

    #[test]
    fn broken_listing_is_an_error_not_an_empty_scan() {
        for html in [
            "<main>Changed layout</main>".to_owned(),
            r#"<main><section class="hg-list-page"><div class="hg-card-grid" data-channel-panel="latest" data-panel-total="12"></div></section></main>"#.to_owned(),
            r#"<main><section class="hg-list-page"><template data-panel-cards="latest"><div class="hg-drama-card"></div></template></section></main>"#.to_owned(),
            r#"<main><section class="hg-list-page"><div class="hg-card-grid" data-channel-panel="hot"><div class="hg-drama-card"><a class="hg-drama-card__cover-link" href="/video/42/"></a></div></div></section></main>"#.to_owned(),
        ] {
            assert!(
                matches!(
                    parse_listing_page(&url("https://huangguoai.com/ai-duanju/"), &html),
                    Err(SiteError::Parse(_))
                ),
                "應報錯: {html}"
            );
        }
    }

    #[test]
    fn listing_series_limit_is_explicit() {
        let page = url("https://huangguoai.com/ai-duanju/");
        let full: String = (1..=100)
            .map(|number| listing_card(&number.to_string(), "S", None))
            .collect();
        assert_eq!(
            parse_listing_page(&page, &listing_html(&full))
                .expect("100 筆")
                .len(),
            100
        );
        let over: String = (1..=101)
            .map(|number| listing_card(&number.to_string(), "S", None))
            .collect();
        assert!(matches!(
            parse_listing_page(&page, &listing_html(&over)),
            Err(SiteError::Parse(_))
        ));
    }

    #[test]
    fn listing_rejects_non_listing_url() {
        assert!(matches!(
            parse_listing_page(&url("https://huangguoai.com/video/42/"), ""),
            Err(SiteError::UnsupportedUrl)
        ));
    }

    #[test]
    fn page_url_strips_existing_page_segment() {
        assert_eq!(
            page_url(&url("https://huangguoai.com/ai-duanju/8/"), 2).as_str(),
            "https://huangguoai.com/ai-duanju/2/"
        );
        assert_eq!(
            page_url(&url("https://huangguoai.com/search/video/123/"), 2).as_str(),
            "https://huangguoai.com/search/video/123/2/"
        );
        assert_eq!(
            page_url(&url("https://huangguoai.com/search/video/123/7/"), 1).as_str(),
            "https://huangguoai.com/search/video/123/"
        );
        assert_eq!(
            page_url(&url("https://www.huangguoai.com/ai-manju/"), 5).as_str(),
            "https://huangguoai.com/ai-manju/5/"
        );
        // 非列表網址原樣回傳（原版會拋錯）。
        let video = url("https://huangguoai.com/video/42/");
        assert_eq!(page_url(&video, 2), video);
    }

    #[test]
    fn date_parsing_matches_python_rules() {
        assert_eq!(
            parse_listing_date("1793629019").as_deref(),
            Some("2026-11-02")
        );
        for placeholder in ["", "0", "-1", "true", "not-a-date"] {
            assert_eq!(parse_listing_date(placeholder), None, "{placeholder}");
        }
        assert_eq!(
            parse_listing_date("2026-11-03").as_deref(),
            Some("2026-11-03")
        );
        assert_eq!(
            parse_listing_date("2026-11-03T00:30:00+00:00").as_deref(),
            Some("2026-11-03")
        );
        assert_eq!(
            parse_listing_date("2026-11-02T20:00:00Z").as_deref(),
            Some("2026-11-03")
        );
    }
}
