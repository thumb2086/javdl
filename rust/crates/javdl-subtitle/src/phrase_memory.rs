//! 片語記憶：高風險短句的整句精確覆寫。
//!
//! 對照 Python 原版 `subtitle_domain.py`（DOMAIN_VERSION 1.3.2）：
//! `_PHRASES`、`_NONLEXICAL`、`exact_translation`、`normalize_nonlexical`，以及
//! `subtitle_engine.py` 的 `_restore_terminal_punctuation`。
//!
//! 查表只用 [`normalize_cue`] 正規化後的整句 key，絕不做子字串或模糊比對：
//! 未知的長句即使含「やめて」，也不會繼承「Stop.」的意思（日文否定尤其重要）。
//! 資料表由 `target/phrase_memory_gen/gen_phrase_memory.py` 從 Python 原版產生，
//! 放在 `phrase_memory_data.rs`。

use crate::domain::{Language, normalize_cue};
use crate::phrase_memory_data::{NONLEXICAL, PHRASES};

/// 目標語言索引：`0` = 英文、`1` = 台灣繁中；其他語言回傳 `None`。
///
/// 對照 Python `_target_index`：只接受 `_TARGET_ENGLISH`／`_TARGET_TAIWAN`
/// 兩組標籤（經 `_language_key` 正規化，不分大小寫、`_` 視同 `-`）。
fn target_index(target_language: &str) -> Option<usize> {
    match Language::from_tag(target_language) {
        Language::English => Some(0),
        Language::Chinese => Some(1),
        _ => None,
    }
}

/// 在依 key 排序的靜態表中二分搜尋，回傳（英文、台灣繁中）。
fn lookup(
    table: &'static [(&'static str, &'static str, &'static str)],
    key: &str,
) -> Option<(&'static str, &'static str)> {
    table
        .binary_search_by(|row| row.0.cmp(key))
        .ok()
        .map(|index| (table[index].1, table[index].2))
}

/// 依目標語言索引取出譯文。
fn pick(translation: (&'static str, &'static str), target: usize) -> &'static str {
    if target == 0 {
        translation.0
    } else {
        translation.1
    }
}

/// 已知的非語音提示（喘氣、笑聲、音效…）的整句覆寫。
///
/// 對照 Python `normalize_nonlexical`：只查 `_NONLEXICAL`，不查片語表；
/// 未知的聲音回傳 `None`（交給模型），不猜測。
pub fn normalize_nonlexical(text: &str, target_language: &str) -> Option<&'static str> {
    let target = target_index(target_language)?;
    let translation = lookup(NONLEXICAL, &normalize_cue(text))?;
    Some(pick(translation, target))
}

/// 回傳可信的整句覆寫；`None` 表示交給模型。
///
/// 對照 Python `exact_translation`：
/// - 來源語言必須是日文（`ja`、`ja-JP`、`jp`、`japanese`、`日本語`）；
/// - 目標語言必須是英文或台灣繁中；
/// - 先查非語音提示，再查片語表；兩者都是整句精確比對。
pub fn exact_translation(
    text: &str,
    source_language: &str,
    target_language: &str,
) -> Option<&'static str> {
    if Language::from_tag(source_language) != Language::Japanese {
        return None;
    }
    let target = target_index(target_language)?;
    let key = normalize_cue(text);
    if let Some(translation) = lookup(NONLEXICAL, &key) {
        return Some(pick(translation, target));
    }
    lookup(PHRASES, &key).map(|translation| pick(translation, target))
}

/// 補回模型輸出遺失的終端標點。對照 Python `_restore_terminal_punctuation`。
///
/// 規則：
/// - 譯文先去除前後空白；來源或譯文為空時直接回傳譯文。
/// - 目標語言**字串等於** `"zh-TW"` 時，結尾的 `?`、`!`、`.` 換成 `？`、`！`、`。`
///   （與 Python 相同，這裡是字串完全相等，不做大小寫正規化）。
/// - 譯文已有終端標點（`.!?。！？…`）就不再補。
/// - 否則依來源結尾依序補：問號、驚嘆號、省略號、句號。
pub fn restore_terminal_punctuation(
    source: &str,
    translated: &str,
    target_language: &str,
) -> String {
    let mut result = translated.trim().to_owned();
    if source.is_empty() || result.is_empty() {
        return result;
    }
    let taiwan = target_language == "zh-TW";
    if taiwan {
        // 對照 Python 的三個 `re.sub`：只換結尾那一個字元。
        if result.ends_with('?') {
            result.pop();
            result.push('？');
        } else if result.ends_with('!') {
            result.pop();
            result.push('！');
        } else if result.ends_with('.') {
            result.pop();
            result.push('。');
        }
    }
    if matches!(
        result.chars().last(),
        Some('.' | '!' | '?' | '。' | '！' | '？' | '…')
    ) {
        return result;
    }
    let source = source.trim_end();
    if source.ends_with('?') || source.ends_with('？') {
        result.push_str(if taiwan { "？" } else { "?" });
        return result;
    }
    if source.ends_with('!') || source.ends_with('！') {
        result.push_str(if taiwan { "！" } else { "!" });
        return result;
    }
    if source.ends_with("...") || source.ends_with('…') {
        result.push_str(if taiwan { "……" } else { "…" });
        return result;
    }
    if source.ends_with('.') || source.ends_with('。') {
        result.push_str(if taiwan { "。" } else { "." });
    }
    result
}

#[cfg(test)]
mod tests {
    use crate::phrase_memory_data::fixtures::{
        EXACT_TRANSLATION_CASES, NONLEXICAL_CASES, NONLEXICAL_SOURCES, PHRASE_SOURCES,
        TERMINAL_PUNCTUATION_CASES,
    };
    use crate::phrase_memory_data::{NONLEXICAL, NONLEXICAL_COUNT, PHRASE_COUNT, PHRASES};

    use super::*;

    #[test]
    fn tables_match_python_counts() {
        assert_eq!(PHRASES.len(), PHRASE_COUNT);
        assert_eq!(NONLEXICAL.len(), NONLEXICAL_COUNT);
    }

    #[test]
    fn tables_are_sorted_and_have_unique_keys() {
        for table in [PHRASES, NONLEXICAL] {
            for window in table.windows(2) {
                assert!(
                    window[0].0 < window[1].0,
                    "未依 key 排序或有重複：{} / {}",
                    window[0].0,
                    window[1].0
                );
            }
        }
    }

    #[test]
    fn table_keys_are_already_normalized() {
        for (key, _, _) in PHRASES.iter().chain(NONLEXICAL) {
            assert_eq!(normalize_cue(key), *key, "key 不是正規形式：{key}");
        }
    }

    #[test]
    fn every_python_phrase_source_resolves() {
        for source in PHRASE_SOURCES.lines() {
            assert!(
                exact_translation(source, "ja", "en").is_some(),
                "英文未命中：{source}"
            );
            assert!(
                exact_translation(source, "ja", "zh-TW").is_some(),
                "繁中未命中：{source}"
            );
        }
    }

    #[test]
    fn every_python_nonlexical_source_resolves() {
        for source in NONLEXICAL_SOURCES.lines() {
            assert!(
                normalize_nonlexical(source, "en").is_some(),
                "英文未命中：{source}"
            );
            assert!(
                normalize_nonlexical(source, "zh-TW").is_some(),
                "繁中未命中：{source}"
            );
        }
    }

    #[test]
    fn exact_translation_matches_python() {
        for &(text, source, target, expected) in EXACT_TRANSLATION_CASES {
            assert_eq!(
                exact_translation(text, source, target),
                expected,
                "輸入 {text:?}（{source} -> {target}）"
            );
        }
    }

    #[test]
    fn normalize_nonlexical_matches_python() {
        for &(text, target, expected) in NONLEXICAL_CASES {
            assert_eq!(
                normalize_nonlexical(text, target),
                expected,
                "輸入 {text:?} -> {target}"
            );
        }
    }

    #[test]
    fn restore_terminal_punctuation_matches_python() {
        for &(source, translated, target, expected) in TERMINAL_PUNCTUATION_CASES {
            assert_eq!(
                restore_terminal_punctuation(source, translated, target),
                expected,
                "來源 {source:?}、譯文 {translated:?}、目標 {target}"
            );
        }
    }

    #[test]
    fn negation_pairs_do_not_bleed() {
        assert_eq!(exact_translation("やめて", "ja", "en"), Some("Stop."));
        assert_eq!(
            exact_translation("やめないで", "ja", "en"),
            Some("Don't stop.")
        );
        assert_eq!(
            exact_translation("やめてください", "ja", "en"),
            Some("Please stop.")
        );
    }
}
