//! Dean Edwards `p,a,c,k,e,d` packer 解包。
//!
//! 對照：
//! - `upstream/UAV-Downloader/src/uav_downloader/sites/missav.py:20-45`
//! - `upstream/UAV-Downloader/src/uav_downloader/sites/supjav.py` 的 packer 解析
//!
//! 這是靜態解讀，不執行遠端 JavaScript。

use std::collections::HashMap;
use std::sync::LazyLock;

use fancy_regex::Regex;

const DIGITS: &str = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

static PACKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"eval\(function\(p,a,c,k,e,d\)\{.*?\}\('(.*?)',\s*(\d+),\s*(\d+),\s*'([^']*)'\s*\.split\('\|'\)"#,
    )
    .expect("固定 regex")
});
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(\w+)\b").expect("固定 regex"));

fn to_base(mut number: usize, base: usize) -> String {
    if number == 0 {
        return "0".to_owned();
    }
    let mut out = String::new();
    while number > 0 {
        out.insert(0, DIGITS.as_bytes()[number % base] as char);
        number /= base;
    }
    out
}

/// 解 packer。格式不符或參數異常時回 `None`。
pub fn unpack_js_eval(script: &str) -> Option<String> {
    let captures = PACKER.captures(script).ok()??;
    let packed = captures.get(1)?.as_str();
    let base: usize = captures.get(2)?.as_str().parse().ok()?;
    let count: usize = captures.get(3)?.as_str().parse().ok()?;
    let keys: Vec<&str> = captures.get(4)?.as_str().split('|').collect();

    // 對照原版防護：base<=1 會無限迴圈，c 過大會吃掉記憶體。
    if !(2..=DIGITS.len()).contains(&base) || count > 200_000 {
        return None;
    }

    let mut lookup: HashMap<String, String> = HashMap::with_capacity(count);
    for index in 0..count {
        let encoded = to_base(index, base);
        let replacement = keys
            .get(index)
            .filter(|key| !key.is_empty())
            .map(|key| (*key).to_owned())
            .unwrap_or_else(|| encoded.clone());
        lookup.insert(encoded, replacement);
    }

    let mut output = String::with_capacity(packed.len());
    let mut last = 0;
    for found in WORD.find_iter(packed) {
        let Ok(found) = found else {
            continue;
        };
        output.push_str(&packed[last..found.start()]);
        output.push_str(
            lookup
                .get(found.as_str())
                .map(String::as_str)
                .unwrap_or(found.as_str()),
        );
        last = found.end();
    }
    output.push_str(&packed[last..]);
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacks_dean_edwards_packer() {
        let script = r#"eval(function(p,a,c,k,e,d){body}('0 1',2,2,'hello|world'.split('|')))"#;
        assert_eq!(unpack_js_eval(script).as_deref(), Some("hello world"));
    }

    #[test]
    fn rejects_malformed_packer() {
        let script = r#"eval(function(p,a,c,k,e,d){body}('0 1',1,2,'hello|world'.split('|')))"#;
        assert_eq!(unpack_js_eval(script), None);
    }

    #[test]
    fn keeps_unknown_words() {
        let script =
            r#"eval(function(p,a,c,k,e,d){body}('source=0',2,1,'https://x/v.m3u8'.split('|')))"#;
        assert_eq!(
            unpack_js_eval(script).as_deref(),
            Some("source=https://x/v.m3u8")
        );
    }
}
