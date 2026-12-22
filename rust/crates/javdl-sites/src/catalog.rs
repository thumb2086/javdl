//! 各站分類目錄與搜尋網址。
//!
//! 對照：
//! - FetchJAV `SiteMissAV.CATEGORIES`、`SiteJableTV.HOMEPAGE_SECTIONS`、
//!   `SiteSupJav.CATEGORIES`、`SiteHanime1.SORTS`、`SiteTnaFlix.HOMEPAGE_SECTIONS`
//! - UAV `huangguo.py` 的頻道網址
//!
//! 只放靜態清單與網址組裝，不做網路請求。

use javdl_core::identity::Site;
use url::Url;

/// 一個分類／區塊。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    pub label: String,
    pub url: String,
}

fn entry(label: &str, url: &str) -> CatalogEntry {
    CatalogEntry {
        label: label.to_owned(),
        url: url.to_owned(),
    }
}

// ── 靜態清單（依原版）──────────────────────────────────────────

/// MissAV 分類（原版順序）。
pub const MISSAV_SECTIONS: &[(&str, &str)] = &[
    ("今日熱門", "https://missav.ai/dm298/today-hot"),
    ("本週熱門", "https://missav.ai/dm170/weekly-hot"),
    ("本月熱門", "https://missav.ai/dm270/monthly-hot"),
    ("中文字幕", "https://missav.ai/dm278/chinese-subtitle"),
    ("最近更新", "https://missav.ai/dm539/new"),
    ("新作上市", "https://missav.ai/dm634/release"),
    ("無碼流出", "https://missav.ai/dm817/uncensored-leak"),
    ("SIRO", "https://missav.ai/dm36/siro"),
    ("FC2", "https://missav.ai/dm541/fc2"),
    ("麻豆傳媒", "https://missav.ai/dm63/madou"),
    ("東京熱", "https://missav.ai/dm42/tokyohot"),
    ("一本道", "https://missav.ai/dm4854130/1pondo"),
];

/// SupJav 分類（原版順序）。
pub const SUPJAV_SECTIONS: &[(&str, &str)] = &[
    ("最近更新", "https://supjav.com/"),
    ("熱門總榜", "https://supjav.com/popular"),
    ("本週熱門", "https://supjav.com/popular?sort=week"),
    ("本月熱門", "https://supjav.com/popular?sort=month"),
    ("無碼", "https://supjav.com/category/uncensored-jav"),
    ("有碼", "https://supjav.com/category/censored-jav"),
    ("素人", "https://supjav.com/category/amateur"),
    ("中文字幕", "https://supjav.com/category/chinese-subtitles"),
    ("英文字幕", "https://supjav.com/category/english-subtitles"),
    ("破壞版", "https://supjav.com/category/reducing-mosaic"),
];

/// TnaFlix 首頁區塊。
pub const TNAFLIX_SECTIONS: &[(&str, &str)] = &[
    ("Featured", "https://www.tnaflix.com/featured"),
    ("New", "https://www.tnaflix.com/new"),
    ("Top Rated", "https://www.tnaflix.com/toprated"),
    ("HD Videos", "https://www.tnaflix.com/hd-videos"),
];

/// JableTV 首頁區塊。
pub const JABLE_SECTIONS: &[(&str, &str)] = &[
    ("最近更新", "https://jable.tv/latest-updates/"),
    ("熱門影片", "https://jable.tv/hot/"),
    ("新片上架", "https://jable.tv/new-release/"),
    ("今日熱門", "https://jable.tv/hot/?t=today"),
    ("本週熱門", "https://jable.tv/hot/?t=week"),
    ("本月熱門", "https://jable.tv/hot/?t=month"),
];

/// Huangguo 頻道。
pub const HUANGGUO_SECTIONS: &[(&str, &str)] = &[
    ("短劇", "https://huangguoai.com/ai-duanju/"),
    ("漫劇", "https://huangguoai.com/ai-manju/"),
];

// ── 站點目錄 ───────────────────────────────────────────────────

/// 某個站點的所有分類。
pub fn sections(site: Site) -> Vec<CatalogEntry> {
    match site {
        Site::MissAv => MISSAV_SECTIONS.iter().map(|(l, u)| entry(l, u)).collect(),
        Site::JableTv => JABLE_SECTIONS.iter().map(|(l, u)| entry(l, u)).collect(),
        Site::SupJav => SUPJAV_SECTIONS.iter().map(|(l, u)| entry(l, u)).collect(),
        Site::Hanime1 => super::hanime1::FILTER_SORTS
            .iter()
            .map(|sort| CatalogEntry {
                label: (*sort).to_owned(),
                url: super::hanime1::SearchFilters {
                    sort,
                    ..Default::default()
                }
                .to_url()
                .to_string(),
            })
            .collect(),
        Site::Huangguo => HUANGGUO_SECTIONS.iter().map(|(l, u)| entry(l, u)).collect(),
        Site::TnaFlix => TNAFLIX_SECTIONS.iter().map(|(l, u)| entry(l, u)).collect(),
        Site::HanimeTv => vec![
            entry("首頁", "https://hanime.tv/"),
            entry("瀏覽", "https://hanime.tv/browse/hentai"),
        ],
        Site::Porn91 => vec![entry("首頁", "https://www.91porn.best/")],
        Site::JavDb => vec![entry("首頁", "https://javdb.com/")],
    }
}

/// 搜尋網址的模板；`{query}` 會被 percent-encode 後的關鍵字取代。
///
/// 對照原版：
/// - JableTV `{root}/search/?q=...`
/// - MissAV `https://missav.ai/search/{q}`
/// - SupJav `{root}/?s=...`
/// - Hanime1 `/search?query=...`
/// - HanimeTV `https://hanime.tv/search?q=...`
/// - TnaFlix `{root}/search.php?what=...`
/// - Huangguo `https://huangguoai.com/search/video/{q}/`
/// - JavDB `https://javdb.com/search?q=...`
pub fn search_template(site: Site) -> Option<&'static str> {
    Some(match site {
        Site::JableTv => "https://jable.tv/search/?q={query}",
        Site::MissAv => "https://missav.ai/search/{query}",
        Site::SupJav => "https://supjav.com/?s={query}",
        Site::Hanime1 => "https://hanime1.me/search?query={query}",
        Site::Huangguo => "https://huangguoai.com/search/video/{query}/",
        Site::HanimeTv => "https://hanime.tv/search?q={query}",
        Site::TnaFlix => "https://www.tnaflix.com/search.php?what={query}",
        Site::JavDb => "https://javdb.com/search?q={query}",
        // 91Porn 原版沒有搜尋。
        Site::Porn91 => return None,
    })
}

/// 填入關鍵字後的搜尋網址。
pub fn search_url(site: Site, query: &str) -> Option<Url> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    let template = search_template(site)?;
    let encoded: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
    Url::parse(&template.replace("{query}", &encoded)).ok()
}

// ── 側欄標籤 ──────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarTag {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarGroup {
    pub title: String,
    pub tags: Vec<SidebarTag>,
}

/// 左側標籤群組（JableTV 的分類標籤、Hanime1 的篩選標籤）。
pub fn sidebar(site: Site) -> Vec<SidebarGroup> {
    match site {
        Site::JableTv => super::sidebar_data::JABLE_SIDEBAR_TAGS
            .iter()
            .map(|(group, tags)| SidebarGroup {
                title: (*group).to_owned(),
                tags: tags
                    .iter()
                    .map(|(label, slug)| SidebarTag {
                        label: (*label).to_owned(),
                        url: format!("https://jable.tv/tags/{slug}/"),
                    })
                    .collect(),
            })
            .collect(),
        Site::Hanime1 => {
            let root = Url::parse("https://hanime1.me/search").expect("固定的搜尋網址");
            super::hanime1_tags::HANIME1_TAG_GROUPS
                .iter()
                .map(|(group, tags)| SidebarGroup {
                    title: (*group).to_owned(),
                    tags: tags
                        .iter()
                        .map(|tag| {
                            let mut url = root.clone();
                            url.query_pairs_mut().append_pair("tags[]", tag);
                            SidebarTag {
                                label: (*tag).to_owned(),
                                url: url.to_string(),
                            }
                        })
                        .collect(),
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_site_has_sections() {
        for site in [
            Site::JableTv,
            Site::MissAv,
            Site::SupJav,
            Site::Hanime1,
            Site::Huangguo,
            Site::HanimeTv,
            Site::TnaFlix,
            Site::Porn91,
            Site::JavDb,
        ] {
            let sections = sections(site);
            assert!(!sections.is_empty(), "{site:?} 沒有分類");
            for section in sections {
                assert!(section.url.starts_with("http"), "{} 不是網址", section.url);
            }
        }
    }

    #[test]
    fn hanime1_sidebar_uses_tag_filters() {
        let groups = sidebar(Site::Hanime1);
        assert_eq!(groups.len(), 9);
        assert_eq!(groups[0].title, "內容特徵");
        let total: usize = groups.iter().map(|group| group.tags.len()).sum();
        assert_eq!(total, 240);
        let first = &groups[0].tags[0];
        assert!(
            first
                .url
                .starts_with("https://hanime1.me/search?tags%5B%5D=")
        );
    }

    #[test]
    fn missav_sections_match_upstream() {
        let sections = sections(Site::MissAv);
        assert_eq!(sections.len(), 12);
        assert_eq!(sections[0].label, "今日熱門");
        assert_eq!(sections[0].url, "https://missav.ai/dm298/today-hot");
        assert_eq!(sections[4].url, "https://missav.ai/dm539/new");
    }

    #[test]
    fn builds_search_urls() {
        assert_eq!(
            search_url(Site::JableTv, "ABC 123").unwrap().as_str(),
            "https://jable.tv/search/?q=ABC+123"
        );
        assert_eq!(
            search_url(Site::MissAv, "sone-543").unwrap().as_str(),
            "https://missav.ai/search/sone-543"
        );
        assert_eq!(
            search_url(Site::SupJav, "abc").unwrap().as_str(),
            "https://supjav.com/?s=abc"
        );
        assert_eq!(
            search_url(Site::Hanime1, "中文").unwrap().as_str(),
            "https://hanime1.me/search?query=%E4%B8%AD%E6%96%87"
        );
        assert_eq!(search_url(Site::Porn91, "abc"), None);
        assert_eq!(search_url(Site::MissAv, "  "), None);
    }
}
