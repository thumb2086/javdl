//! 跨站影片識別與版本分類。
//!
//! 對照：`upstream/UAV-Downloader/src/uav_downloader/core/video_identity.py`。
//!
//! Python 的 `casefold()` 比 Rust 的 `to_lowercase()` 更強（例如 ß → ss）；
//! 這裡用 `to_lowercase()`，對日文／中文標題沒有差異，對罕見的德文字母
//! 可能不同。若真的遇到，再補 casefold 表。

use std::sync::LazyLock;

use fancy_regex::Regex;
use percent_encoding::percent_decode_str;
use url::Url;

// ── 站點 ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Site {
    JableTv,
    MissAv,
    SupJav,
    Hanime1,
    Huangguo,
    HanimeTv,
    TnaFlix,
    Porn91,
    JavDb,
}

impl Site {
    pub fn as_str(self) -> &'static str {
        match self {
            Site::JableTv => "JableTV",
            Site::MissAv => "MissAV",
            Site::SupJav => "SupJav",
            Site::Hanime1 => "Hanime1",
            Site::Huangguo => "Huangguo",
            Site::HanimeTv => "HanimeTV",
            Site::TnaFlix => "TnaFlix",
            Site::Porn91 => "91Porn",
            Site::JavDb => "JavDB",
        }
    }

    /// 對照 `SOURCE_PRIORITY`。
    pub fn source_priority(self) -> u8 {
        match self {
            Site::JableTv => 0,
            Site::MissAv => 1,
            Site::SupJav => 2,
            Site::Hanime1 => 3,
            Site::Huangguo => 4,
            // 原版 SOURCE_PRIORITY 沒有這些站點。
            Site::HanimeTv | Site::TnaFlix | Site::Porn91 | Site::JavDb => 99,
        }
    }
}

const MISSAV_HOSTS: &[&str] = &[
    "missav.ai",
    "www.missav.ai",
    "missav.ws",
    "www.missav.ws",
    "missav.live",
    "www.missav.live",
    "missav123.com",
    "www.missav123.com",
];
const HUANGGUO_HOSTS: &[&str] = &["huangguoai.com", "www.huangguoai.com"];

/// 對照 `site_from_url`。
pub fn site_from_url(raw: &str) -> Option<Site> {
    let host = Url::parse(raw).ok()?.host_str()?.to_lowercase();
    if host == "jable.tv" || host.ends_with(".jable.tv") {
        return Some(Site::JableTv);
    }
    if host == "fs1.app" || host.ends_with(".fs1.app") {
        return Some(Site::JableTv);
    }
    if MISSAV_HOSTS.contains(&host.as_str())
        || host.starts_with("missav.")
        || host.ends_with(".missav123.com")
    {
        return Some(Site::MissAv);
    }
    if host == "supjav.com" || host.ends_with(".supjav.com") {
        return Some(Site::SupJav);
    }
    if host == "hanime1.me" || host.ends_with(".hanime1.me") {
        return Some(Site::Hanime1);
    }
    if HUANGGUO_HOSTS.contains(&host.as_str()) {
        return Some(Site::Huangguo);
    }
    None
}

// ── URL slug 與番號 ─────────────────────────────────────────────

/// 對照 `url_slug`：取路徑最後一段、去除百分比編碼、轉小寫。
pub fn url_slug(raw: &str) -> String {
    let Ok(url) = Url::parse(raw) else {
        return String::new();
    };
    let path = percent_decode_str(url.path()).decode_utf8_lossy();
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_lowercase()
}

/// 對照 `_VERSION_SUFFIXES` 的反覆剝除。
const VERSION_SUFFIXES: &[&str] = &[
    "-uncensored-leak",
    "-chinese-subtitle",
    "-chinese-subtitles",
    "-english-subtitle",
    "-english-subtitles",
    "-reducing-mosaic",
    "-reduced-mosaic",
];

fn strip_version_suffixes(text: &str) -> String {
    let mut value = text.to_owned();
    loop {
        let Some(suffix) = VERSION_SUFFIXES
            .iter()
            .find(|suffix| value.ends_with(**suffix))
        else {
            return value;
        };
        value.truncate(value.len() - suffix.len());
    }
}

static FC2_PPV: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?<![a-z0-9])fc2\s*[-_ ]?\s*ppv\s*[-_ ]*(\d{4,9})(?!\d)").expect("固定 regex")
});
static FC2: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?<![a-z0-9])fc2\s*[-_ ]+(\d{4,9})(?!\d)").expect("固定 regex"));
static SIX_DIGIT_WITH_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?<![a-z0-9])([a-z0-9]{1,15})[-_ ]+(\d{6})[-_](\d{3,4})(?!\d)")
        .expect("固定 regex")
});
static SIX_DIGIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?<!\d)(\d{6})[-_](\d{3,4})(?!\d)").expect("固定 regex"));
static PREFIX_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?<![a-z0-9])([a-z0-9]{1,10}(?:-[a-z0-9]{1,10}){0,2})[-_]+(\d{2,9})(?!\d)")
        .expect("固定 regex")
});

fn capture(regex: &Regex, text: &str, group: usize) -> Option<String> {
    let captures = regex.captures(text).ok()??;
    Some(captures.get(group)?.as_str().to_owned())
}

fn has_letter(text: &str) -> bool {
    text.chars().any(|c| c.is_ascii_alphabetic())
}

/// 對照 `canonical_code`：從 URL slug 或標題取出穩定的番號。
pub fn canonical_code(text: &str) -> String {
    let decoded = percent_decode_str(text).decode_utf8_lossy();
    let lowered = decoded.to_lowercase();
    let value = strip_version_suffixes(lowered.trim().trim_end_matches('/'));

    if let Some(number) = capture(&FC2_PPV, &value, 1) {
        return format!("fc2-ppv-{number}");
    }
    if let Some(number) = capture(&FC2, &value, 1) {
        return format!("fc2-{number}");
    }
    if let Some(prefix) = capture(&SIX_DIGIT_WITH_PREFIX, &value, 1)
        && has_letter(&prefix)
    {
        let middle = capture(&SIX_DIGIT_WITH_PREFIX, &value, 2).unwrap_or_default();
        let tail = capture(&SIX_DIGIT_WITH_PREFIX, &value, 3).unwrap_or_default();
        return format!("{prefix}-{middle}-{tail}");
    }
    if let Some(middle) = capture(&SIX_DIGIT, &value, 1) {
        let tail = capture(&SIX_DIGIT, &value, 2).unwrap_or_default();
        return format!("{middle}-{tail}");
    }
    if let Some(prefix) = capture(&PREFIX_NUMBER, &value, 1)
        && has_letter(&prefix)
    {
        let number = capture(&PREFIX_NUMBER, &value, 2).unwrap_or_default();
        return format!("{}-{number}", prefix.replace('_', "-"));
    }
    String::new()
}

// ── 黃果（分集短劇）──────────────────────────────────────────────

fn positive_number(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_digit() && c != '0')
        && chars.all(|c| c.is_ascii_digit())
}

/// 對照 `huangguo_video_code`：站點專屬識別，標題永遠不會變成 JAV 番號。
pub fn huangguo_video_code(raw: &str) -> String {
    if raw.chars().count() > 2048
        || raw.chars().any(|c| (c as u32) < 33 || c == '\u{7f}')
        || raw.contains(['\\', '?', '#'])
    {
        return String::new();
    }
    let Ok(url) = Url::parse(raw) else {
        return String::new();
    };
    if url.scheme() != "https"
        || !HUANGGUO_HOSTS.contains(&url.host_str().unwrap_or(""))
        || !url.username().is_empty()
        || url.password().is_some()
        || !matches!(url.port(), None | Some(443))
    {
        return String::new();
    }
    let path = url.path().strip_suffix('/').unwrap_or(url.path());
    let Some(rest) = path.strip_prefix("/video/") else {
        return String::new();
    };
    let mut parts = rest.split('/');
    let Some(id) = parts.next() else {
        return String::new();
    };
    if !positive_number(id) {
        return String::new();
    }
    let episode = match parts.next() {
        None => "1",
        Some(part) => {
            let Some(number) = part.strip_prefix("ep-") else {
                return String::new();
            };
            if !positive_number(number) {
                return String::new();
            }
            number
        }
    };
    if parts.next().is_some() {
        return String::new();
    }
    format!("huangguo-{id}-ep-{episode}")
}

// ── 版本偏好 ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VersionPreference {
    ChineseSubtitle,
    Uncensored,
    Standard,
    EnglishSubtitle,
    ReducingMosaic,
    /// 下載所有版本（只在偏好設定使用）。
    All,
}

impl VersionPreference {
    pub fn as_str(self) -> &'static str {
        match self {
            VersionPreference::ChineseSubtitle => "chinese-subtitle",
            VersionPreference::Uncensored => "uncensored",
            VersionPreference::Standard => "standard",
            VersionPreference::EnglishSubtitle => "english-subtitle",
            VersionPreference::ReducingMosaic => "reducing-mosaic",
            VersionPreference::All => "all",
        }
    }
}

/// 對照 `normalize_version_preference`：無效值回退到中文字幕。
pub fn normalize_version_preference(value: &str) -> VersionPreference {
    match value.trim().to_lowercase().as_str() {
        "all" => VersionPreference::All,
        "uncensored-leak" | "uncensored" => VersionPreference::Uncensored,
        "standard" => VersionPreference::Standard,
        "english-subtitle" => VersionPreference::EnglishSubtitle,
        "reducing-mosaic" => VersionPreference::ReducingMosaic,
        "chinese-subtitle" => VersionPreference::ChineseSubtitle,
        _ => VersionPreference::ChineseSubtitle,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_sites() {
        assert_eq!(
            site_from_url("https://jable.tv/videos/abc-123/"),
            Some(Site::JableTv)
        );
        assert_eq!(
            site_from_url("https://fs1.app/videos/abc/"),
            Some(Site::JableTv)
        );
        assert_eq!(
            site_from_url("https://missav.ai/en/abc"),
            Some(Site::MissAv)
        );
        assert_eq!(
            site_from_url("https://www.missav123.com/dm1/abc"),
            Some(Site::MissAv)
        );
        assert_eq!(
            site_from_url("https://supjav.com/12345.html"),
            Some(Site::SupJav)
        );
        assert_eq!(
            site_from_url("https://hanime1.me/watch?v=1"),
            Some(Site::Hanime1)
        );
        assert_eq!(
            site_from_url("https://huangguoai.com/video/123"),
            Some(Site::Huangguo)
        );
        assert_eq!(site_from_url("https://example.com/"), None);
        assert_eq!(site_from_url("not a url"), None);
    }

    #[test]
    fn extracts_url_slug() {
        assert_eq!(
            url_slug("https://jable.tv/videos/ABC-123-chinese-subtitle/"),
            "abc-123-chinese-subtitle"
        );
        assert_eq!(
            url_slug("https://missav.ai/dm1/%E4%B8%AD%E6%96%87/"),
            "中文"
        );
        assert_eq!(url_slug("no url"), "");
    }

    #[test]
    fn canonicalizes_codes() {
        assert_eq!(canonical_code("FC2-PPV-1234567"), "fc2-ppv-1234567");
        assert_eq!(canonical_code("fc2ppv1234567"), "fc2-ppv-1234567");
        assert_eq!(canonical_code("FC2-1234567"), "fc2-1234567");
        assert_eq!(canonical_code("ABC-123456-789"), "abc-123456-789");
        assert_eq!(canonical_code("123456-789"), "123456-789");
        assert_eq!(canonical_code("ABC-123"), "abc-123");
        assert_eq!(canonical_code("abc-123-chinese-subtitle"), "abc-123");
        assert_eq!(canonical_code("hello world"), "");
    }

    #[test]
    fn huangguo_codes_are_site_scoped() {
        assert_eq!(
            huangguo_video_code("https://huangguoai.com/video/123"),
            "huangguo-123-ep-1"
        );
        assert_eq!(
            huangguo_video_code("https://www.huangguoai.com/video/123/ep-2/"),
            "huangguo-123-ep-2"
        );
        // 非 https、錯 host、含 query 一律拒絕。
        assert_eq!(huangguo_video_code("http://huangguoai.com/video/123"), "");
        assert_eq!(huangguo_video_code("https://example.com/video/123"), "");
        assert_eq!(
            huangguo_video_code("https://huangguoai.com/video/123?x=1"),
            ""
        );
        assert_eq!(huangguo_video_code("https://huangguoai.com/video/0"), "");
    }

    #[test]
    fn normalizes_version_preference() {
        assert_eq!(
            normalize_version_preference("uncensored-leak"),
            VersionPreference::Uncensored
        );
        assert_eq!(normalize_version_preference("ALL"), VersionPreference::All);
        assert_eq!(
            normalize_version_preference(""),
            VersionPreference::ChineseSubtitle
        );
        assert_eq!(
            normalize_version_preference("bogus"),
            VersionPreference::ChineseSubtitle
        );
    }
}
