//! Windows 安全檔名。
//!
//! 對照：`upstream/UAV-Downloader/src/uav_downloader/sites/base.py`
//! （`_sanitize_filename`、`_apply_filename_mode`）。

/// Windows 裝置保留名稱（不分副檔名）。
const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// 把 Windows 不接受的字元換成全形字。
fn translate_illegal(character: char) -> char {
    match character {
        '<' => '＜',
        '>' => '＞',
        ':' => '：',
        '"' => '＂',
        '/' => '／',
        '\\' => '＼',
        '|' => '｜',
        '?' => '？',
        '*' => '＊',
        other => other,
    }
}

/// 保留來源標題的可讀性，同時讓它能在 Windows 上使用。
///
/// 檔名主體的最大位元組數（保留副檔名與 `.part` 後綴的空間）。
const MAX_NAME_BYTES: usize = 240;

/// 依位元組上限截斷，不切開 UTF-8 字元。
fn truncate_bytes(value: &str, max: usize) -> &str {
    if value.len() <= max {
        return value;
    }
    let mut end = max;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

/// 對照 `_sanitize_filename`：
/// 1. 解 HTML entity。
/// 2. 控制字元換成空白。
/// 3. 非法字元換全形。
/// 4. 去頭尾空白。
/// 5. 結尾的點換成全形句點。
/// 6. 命中裝置保留名稱就加底線。
/// 7. 超過 240 位元組就截斷（Windows 路徑上限；原版也會截斷）。
pub fn sanitize_filename(value: &str) -> String {
    let decoded = html_escape::decode_html_entities(value);
    let replaced: String = decoded
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                translate_illegal(character)
            }
        })
        .collect();
    let trimmed = replaced.trim();
    let trailing_dots = trimmed.chars().rev().take_while(|&c| c == '.').count();
    let mut name = if trailing_dots == 0 {
        trimmed.to_owned()
    } else {
        format!(
            "{}{}",
            &trimmed[..trimmed.len() - trailing_dots],
            "．".repeat(trailing_dots)
        )
    };
    let stem = name.split('.').next().unwrap_or("").to_uppercase();
    if WINDOWS_RESERVED_NAMES.contains(&stem.as_str()) {
        name.insert(0, '_');
    }
    truncate_bytes(&name, MAX_NAME_BYTES).trim_end().to_owned()
}

/// 套用檔名模式。
///
/// 對照 `_apply_filename_mode`：`code-only` 只保留第一個空白前的文字，
/// 刻意不猜測番號的格式。
pub fn apply_filename_mode(value: &str, mode: &str) -> String {
    let name = value.trim();
    if !mode.trim().eq_ignore_ascii_case("code-only") || name.is_empty() {
        return name.to_owned();
    }
    name.split_whitespace().next().unwrap_or("").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_html_entities() {
        assert_eq!(sanitize_filename("A &amp; B"), "A & B");
        assert_eq!(sanitize_filename("&lt;tag&gt;"), "＜tag＞");
    }

    #[test]
    fn replaces_windows_illegal_characters() {
        assert_eq!(
            sanitize_filename("a<b>c:d\"e/f\\g|h?i*j"),
            "a＜b＞c：d＂e／f＼g｜h？i＊j"
        );
    }

    #[test]
    fn replaces_control_characters_with_spaces() {
        assert_eq!(sanitize_filename("a\u{0}b\tc\u{7f}d"), "a b c d");
    }

    #[test]
    fn replaces_trailing_dots() {
        assert_eq!(sanitize_filename("abc..."), "abc．．．");
        assert_eq!(sanitize_filename("abc"), "abc");
    }

    #[test]
    fn prefixes_reserved_device_names() {
        assert_eq!(sanitize_filename("CON"), "_CON");
        assert_eq!(sanitize_filename("con.txt"), "_con.txt");
        assert_eq!(sanitize_filename("COM1"), "_COM1");
        assert_eq!(sanitize_filename("CONSOLE"), "CONSOLE");
    }

    #[test]
    fn code_only_mode_keeps_first_token() {
        assert_eq!(apply_filename_mode("ABC-123 標題", "code-only"), "ABC-123");
        assert_eq!(apply_filename_mode("ABC-123", "code-only"), "ABC-123");
        assert_eq!(apply_filename_mode("", "code-only"), "");
        assert_eq!(apply_filename_mode("ABC-123 標題", "title"), "ABC-123 標題");
    }

    #[test]
    fn truncates_long_names_on_char_boundaries() {
        // 每個「標」是 3 bytes；240 可被 3 整除，剛好 80 個字。
        let long = "標".repeat(100);
        let name = sanitize_filename(&long);
        assert!(name.len() <= MAX_NAME_BYTES);
        assert!(name.is_char_boundary(name.len()));
        assert_eq!(name.chars().count(), 80);
        // 短名稱不受影響。
        assert_eq!(sanitize_filename("ABC-123 標題"), "ABC-123 標題");
    }
}
