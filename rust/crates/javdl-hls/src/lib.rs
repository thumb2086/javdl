//! HLS 播放清單解析、變體選擇與分段資訊。
//!
//! 行為對照來源：
//! - `upstream/UAV-Downloader/src/uav_downloader/sites/base.py`
//!   - `select_variant`（約 499-525 行）
//!   - `_create_m3u8`（約 893-943 行）
//!   - `_make_cipher`（約 945-961 行）
//! - `upstream/FetchJAV_Public/M3U8Sites/M3U8Crawler.py`
//!
//! 這個 crate 只做純邏輯：解析、選變體、算預設 IV、解析網址。
//! 網路下載與寫檔由呼叫端負責。

use std::fmt;

use url::Url;

/// 這個 crate 的移植狀態。
pub const PORT_STATE: &str = "解析器、變體選擇、預設 IV、網址解析、分段計畫、AES-128 解密已移植";

// ── 錯誤型別 ──────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// 內容不是 HLS（缺少 `#EXTM3U`）。
    MissingHeader,
    /// 屬性格式錯誤。
    InvalidAttribute(String),
    /// AES-128 的 IV 不是 `0x` 加 1–32 個十六進位數字。
    InvalidIv(String),
    /// 數字欄位無法解析。
    InvalidNumber(String),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::MissingHeader => write!(f, "不是有效的 HLS 播放清單（缺少 #EXTM3U）"),
            ParseError::InvalidAttribute(value) => write!(f, "HLS 屬性格式錯誤: {value}"),
            ParseError::InvalidIv(value) => write!(f, "無效的 HLS AES-128 IV: {value}"),
            ParseError::InvalidNumber(value) => write!(f, "HLS 數字欄位無效: {value}"),
        }
    }
}

impl std::error::Error for ParseError {}

// ── 資料模型 ──────────────────────────────────────────────────────

/// 一個已解析的播放清單。
///
/// 同時保留 `variants` 與 `segments`，對照 Python `m3u8` 物件的行為：
/// 呼叫端先看有沒有 `variants`，有就改抓子播放清單，再使用 `segments`。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Playlist {
    pub variants: Vec<Variant>,
    pub segments: Vec<Segment>,
    pub media_sequence: u64,
    pub target_duration: Option<f64>,
    pub end_list: bool,
}

/// Master playlist 的一個變體（畫質）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    pub uri: String,
    pub bandwidth: u64,
    pub resolution: Option<(u32, u32)>,
    pub codecs: Option<String>,
}

impl Variant {
    /// 對照 `_variant_height_bw`：回傳 (高度, 頻寬)。
    pub fn height_bandwidth(&self) -> (Option<u32>, u64) {
        (self.resolution.map(|(_, height)| height), self.bandwidth)
    }
}

/// Media playlist 的一個分段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub uri: String,
    /// 在整個播放清單中的序號：`media_sequence + index`。
    pub sequence: u64,
    pub duration_millis: u64,
    /// 到這一段為止生效的 `EXT-X-KEY`；未加密為 `None`。
    pub key: Option<Key>,
    pub discontinuity: bool,
    pub byte_range: Option<ByteRange>,
}

impl Segment {
    pub fn duration_seconds(&self) -> f64 {
        self.duration_millis as f64 / 1000.0
    }
}

/// `EXT-X-KEY` 的內容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub method: String,
    pub uri: Option<String>,
    pub iv: Option<[u8; 16]>,
    pub key_format: Option<String>,
}

impl Key {
    pub fn is_encrypted(&self) -> bool {
        !self.method.eq_ignore_ascii_case("NONE")
    }

    pub fn is_identity_aes128(&self) -> bool {
        self.method.eq_ignore_ascii_case("AES-128")
            && self.uri.is_some()
            && matches!(self.key_format.as_deref(), None | Some("identity"))
    }

    /// 這一段實際要用的 IV。
    ///
    /// 對照 `_make_cipher`：有明示 IV 就用；否則用
    /// `media_sequence + 分段索引` 的 16-byte big-endian 值。
    pub fn iv_for_sequence(&self, sequence: u64) -> Option<[u8; 16]> {
        if !self.is_encrypted() {
            return None;
        }
        // 對照 Python：序號要寫成 16-byte big-endian，不是 u64 的 8 bytes。
        Some(self.iv.unwrap_or_else(|| {
            let mut iv = [0_u8; 16];
            iv[8..].copy_from_slice(&sequence.to_be_bytes());
            iv
        }))
    }
}

/// `EXT-X-BYTERANGE`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub length: u64,
    pub offset: Option<u64>,
}

// ── 畫質偏好與變體選擇 ────────────────────────────────────────────

/// 對照 `_VALID_RESOLUTION_PREFS`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResolutionPreference {
    #[default]
    Highest,
    Lowest,
    /// 1080、720、480、360。
    Target(u32),
}

impl ResolutionPreference {
    /// 設定檔／API 用的字串（與 [`ResolutionPreference::parse`] 對稱）。
    pub fn as_str(self) -> String {
        match self {
            Self::Highest => "highest".to_owned(),
            Self::Lowest => "lowest".to_owned(),
            Self::Target(target) => target.to_string(),
        }
    }

    /// 無效或空字串一律回退到 Highest（對照 `select_variant`）。
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "lowest" => Self::Lowest,
            "1080" => Self::Target(1080),
            "720" => Self::Target(720),
            "480" => Self::Target(480),
            "360" => Self::Target(360),
            _ => Self::Highest,
        }
    }
}

/// 對照 `select_variant`。
pub fn select_variant(variants: &[Variant], pref: ResolutionPreference) -> Option<&Variant> {
    if variants.is_empty() {
        return None;
    }
    let known: Vec<&Variant> = variants
        .iter()
        .filter(|variant| variant.resolution.is_some())
        .collect();

    match pref {
        ResolutionPreference::Lowest => {
            if known.is_empty() {
                variants.iter().min_by_key(|variant| variant.bandwidth)
            } else {
                known
                    .into_iter()
                    .min_by_key(|variant| variant.height_bandwidth())
            }
        }
        ResolutionPreference::Target(target) => {
            if known.is_empty() {
                return variants.iter().max_by_key(|variant| variant.bandwidth);
            }
            let at_or_below: Vec<&Variant> = known
                .iter()
                .copied()
                .filter(|variant| variant.resolution.map(|(_, h)| h) <= Some(target))
                .collect();
            if !at_or_below.is_empty() {
                at_or_below
                    .into_iter()
                    .max_by_key(|variant| variant.height_bandwidth())
            } else {
                known.into_iter().min_by_key(|variant| {
                    let (height, bandwidth) = variant.height_bandwidth();
                    (height, bandwidth.wrapping_neg())
                })
            }
        }
        ResolutionPreference::Highest => {
            if known.is_empty() {
                variants.iter().max_by_key(|variant| variant.bandwidth)
            } else {
                known
                    .into_iter()
                    .max_by_key(|variant| variant.height_bandwidth())
            }
        }
    }
}

// ── 解析 ──────────────────────────────────────────────────────────

/// 解析 HLS 文字。
pub fn parse(text: &str) -> Result<Playlist, ParseError> {
    let mut playlist = Playlist::default();
    let mut current_key: Option<Key> = None;
    let mut pending_variant: Option<Variant> = None;
    let mut pending_duration_millis: Option<u64> = None;
    let mut pending_byte_range: Option<ByteRange> = None;
    let mut discontinuity = false;
    let mut saw_header = false;

    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r').trim();
        if line.is_empty() {
            continue;
        }
        if line == "#EXTM3U" {
            saw_header = true;
            continue;
        }
        if let Some(tag) = line.strip_prefix("#EXT") {
            let tag = tag.strip_prefix('-').unwrap_or(tag);
            let (name, value) = match tag.split_once(':') {
                Some((name, value)) => (name, value),
                None => (tag, ""),
            };
            match name {
                "X-STREAM-INF" => {
                    let attrs = parse_attributes(value)?;
                    pending_variant = Some(Variant {
                        uri: String::new(),
                        bandwidth: attr_u64(&attrs, "BANDWIDTH").unwrap_or(0),
                        resolution: attr(&attrs, "RESOLUTION").and_then(parse_resolution),
                        codecs: attr(&attrs, "CODECS").map(str::to_owned),
                    });
                }
                "X-MEDIA-SEQUENCE" => {
                    playlist.media_sequence = value
                        .trim()
                        .parse()
                        .map_err(|_| ParseError::InvalidNumber(value.to_owned()))?;
                }
                "X-TARGETDURATION" => {
                    playlist.target_duration = value.trim().parse().ok();
                }
                "X-ENDLIST" => playlist.end_list = true,
                "X-DISCONTINUITY" => discontinuity = true,
                "X-BYTERANGE" => {
                    pending_byte_range = Some(parse_byte_range(value)?);
                }
                "X-KEY" => {
                    let attrs = parse_attributes(value)?;
                    let method = attr(&attrs, "METHOD").unwrap_or("NONE").to_owned();
                    if method.eq_ignore_ascii_case("NONE") {
                        current_key = None;
                    } else {
                        let iv = match attr(&attrs, "IV") {
                            Some(raw) => Some(parse_iv(raw)?),
                            None => None,
                        };
                        current_key = Some(Key {
                            method,
                            uri: attr(&attrs, "URI").map(str::to_owned),
                            iv,
                            key_format: attr(&attrs, "KEYFORMAT").map(str::to_owned),
                        });
                    }
                }
                "INF" => {
                    // EXTINF:<秒數>,<標題>
                    let duration = value.split(',').next().unwrap_or("").trim();
                    let seconds: f64 = duration
                        .parse()
                        .map_err(|_| ParseError::InvalidNumber(duration.to_owned()))?;
                    pending_duration_millis = Some((seconds * 1000.0).round() as u64);
                }
                _ => {}
            }
            continue;
        }
        if line.starts_with('#') {
            continue;
        }

        // 這一行是 URI。
        if let Some(mut variant) = pending_variant.take() {
            variant.uri = line.to_owned();
            playlist.variants.push(variant);
        } else {
            let sequence = playlist.media_sequence + playlist.segments.len() as u64;
            playlist.segments.push(Segment {
                uri: line.to_owned(),
                sequence,
                duration_millis: pending_duration_millis.take().unwrap_or(0),
                key: current_key.clone(),
                discontinuity: std::mem::take(&mut discontinuity),
                byte_range: pending_byte_range.take(),
            });
        }
    }

    if !saw_header {
        return Err(ParseError::MissingHeader);
    }
    Ok(playlist)
}

fn parse_resolution(value: &str) -> Option<(u32, u32)> {
    let (width, height) = value.split_once(['x', 'X'])?;
    Some((width.trim().parse().ok()?, height.trim().parse().ok()?))
}

fn parse_byte_range(value: &str) -> Result<ByteRange, ParseError> {
    let value = value.trim();
    let (length, offset) = match value.split_once('@') {
        Some((length, offset)) => (length, Some(offset)),
        None => (value, None),
    };
    Ok(ByteRange {
        length: length
            .trim()
            .parse()
            .map_err(|_| ParseError::InvalidNumber(value.to_owned()))?,
        offset: match offset {
            Some(offset) => Some(
                offset
                    .trim()
                    .parse()
                    .map_err(|_| ParseError::InvalidNumber(value.to_owned()))?,
            ),
            None => None,
        },
    })
}

/// 對照 `_make_cipher` 的 IV 驗證：
/// 必須是 `0x` 加 1–32 個十六進位數字，左補零到 32 個。
fn parse_iv(raw: &str) -> Result<[u8; 16], ParseError> {
    let hex = raw
        .strip_prefix("0x")
        .or_else(|| raw.strip_prefix("0X"))
        .ok_or_else(|| ParseError::InvalidIv(raw.to_owned()))?;
    if hex.is_empty() || hex.len() > 32 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(ParseError::InvalidIv(raw.to_owned()));
    }
    let padded = format!("{hex:0>32}");
    let mut iv = [0_u8; 16];
    for (index, chunk) in padded.as_bytes().chunks(2).enumerate() {
        let text = std::str::from_utf8(chunk).map_err(|_| ParseError::InvalidIv(raw.to_owned()))?;
        iv[index] =
            u8::from_str_radix(text, 16).map_err(|_| ParseError::InvalidIv(raw.to_owned()))?;
    }
    Ok(iv)
}

/// 解析 `KEY=VALUE,KEY="VALUE,WITH,COMMAS"`。
fn parse_attributes(input: &str) -> Result<Vec<(String, String)>, ParseError> {
    let mut attributes = Vec::new();
    let mut chars = input.chars().peekable();
    loop {
        while matches!(chars.peek(), Some(',') | Some(' ')) {
            chars.next();
        }
        if chars.peek().is_none() {
            break;
        }
        let mut name = String::new();
        while let Some(&c) = chars.peek() {
            if c == '=' {
                chars.next();
                break;
            }
            if c == ',' {
                return Err(ParseError::InvalidAttribute(input.to_owned()));
            }
            name.push(c);
            chars.next();
        }
        let mut value = String::new();
        match chars.peek() {
            Some('"') => {
                chars.next();
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == '"' {
                        closed = true;
                        break;
                    }
                    value.push(c);
                }
                if !closed {
                    return Err(ParseError::InvalidAttribute(input.to_owned()));
                }
            }
            _ => {
                while let Some(&c) = chars.peek() {
                    if c == ',' {
                        break;
                    }
                    value.push(c);
                    chars.next();
                }
            }
        }
        attributes.push((name.trim().to_owned(), value.trim().to_owned()));
    }
    Ok(attributes)
}

fn attr<'a>(attributes: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attributes
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn attr_u64(attributes: &[(String, String)], name: &str) -> Option<u64> {
    attr(attributes, name)?.parse().ok()
}

// ── 解密與 TS 驗證 ───────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CryptoError {
    /// 密文長度不是 16 的倍數。
    InvalidLength(usize),
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CryptoError::InvalidLength(length) => {
                write!(f, "AES-128 密文長度不是 16 的倍數: {length}")
            }
        }
    }
}

impl std::error::Error for CryptoError {}

/// AES-128-CBC 解密，**不做 PKCS#7 去填充**。
///
/// 對照 `_scrape`：Python 的 `cipher.decrypt()` 只解密，
/// 填充是在確認 TS 邊界後才手動移除（見 [`strip_ts_padding`]）。
pub fn decrypt_aes128_cbc(
    key: &[u8; 16],
    iv: &[u8; 16],
    data: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    use cbc::cipher::{BlockDecryptMut, KeyIvInit};

    if !data.len().is_multiple_of(16) {
        return Err(CryptoError::InvalidLength(data.len()));
    }
    let mut buffer = data.to_vec();
    let cipher = cbc::Decryptor::<aes::Aes128>::new(key.into(), iv.into());
    cipher
        .decrypt_padded_mut::<cbc::cipher::block_padding::NoPadding>(&mut buffer)
        .map_err(|_| CryptoError::InvalidLength(data.len()))?;
    Ok(buffer)
}

/// 對照 `_is_valid_ts_segment`：至少一個 TS 封包，且開頭是 0x47。
pub fn is_valid_ts_segment(data: &[u8]) -> bool {
    data.len() >= 188 && data.first() == Some(&0x47)
}

/// 只在「去掉填充後剛好回到 TS 封包邊界」時移除 CBC 填充。
///
/// 對照 `_scrape` 的註解：有些來源給的 TS 本來就沒有填充，
/// 所以不能無條件去填充。回傳是否有移除。
pub fn strip_ts_padding(data: &mut Vec<u8>) -> bool {
    if data.len().is_multiple_of(188) {
        return false;
    }
    let Some(&tail) = data.last() else {
        return false;
    };
    let tail = usize::from(tail);
    if (1..=16).contains(&tail)
        && (data.len() - tail).is_multiple_of(188)
        && data[data.len() - tail..]
            .iter()
            .all(|&b| usize::from(b) == tail)
    {
        data.truncate(data.len() - tail);
        return true;
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SegmentError {
    Crypto(CryptoError),
    /// 解密後不是有效的 TS（對照 `_failed_segment(..., 'invalid media')`）。
    InvalidMedia,
}

impl fmt::Display for SegmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SegmentError::Crypto(error) => write!(f, "{error}"),
            SegmentError::InvalidMedia => write!(f, "invalid media"),
        }
    }
}

impl std::error::Error for SegmentError {}

impl From<CryptoError> for SegmentError {
    fn from(error: CryptoError) -> Self {
        SegmentError::Crypto(error)
    }
}

/// 只解密，不驗證也不去填充；站點 hook 可在中間轉換內容。
pub fn decrypt_segment(
    raw: &[u8],
    key: Option<(&[u8; 16], &[u8; 16])>,
) -> Result<Vec<u8>, CryptoError> {
    match key {
        Some((material, iv)) => decrypt_aes128_cbc(material, iv, raw),
        None => Ok(raw.to_vec()),
    }
}

/// 驗證 TS 開頭，並在安全時移除 CBC 填充。
pub fn validate_segment(mut data: Vec<u8>) -> Result<Vec<u8>, SegmentError> {
    if !is_valid_ts_segment(&data) {
        return Err(SegmentError::InvalidMedia);
    }
    strip_ts_padding(&mut data);
    Ok(data)
}

/// 解密 →（呼叫端可插入站點轉換）→ 驗證 → 去填充。
pub fn process_segment(
    raw: &[u8],
    key: Option<(&[u8; 16], &[u8; 16])>,
) -> Result<Vec<u8>, SegmentError> {
    validate_segment(decrypt_segment(raw, key)?)
}

// ── 重試策略 ─────────────────────────────────────────────────────

/// 對照 `segment_retry_rounds`、`segment_retry_base_delay`、`segment_retry_max_delay`。
///
/// 原版是**線性**退避（不是指數）：第 n 輪之後等 `min(base * n, max)` 秒。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetryPolicy {
    pub rounds: usize,
    pub base_delay: std::time::Duration,
    pub max_delay: std::time::Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            rounds: 6,
            base_delay: std::time::Duration::from_millis(1500),
            max_delay: std::time::Duration::from_millis(6000),
        }
    }
}

impl RetryPolicy {
    /// 第 `round` 輪（從 1 起算）結束後的等待時間。
    pub fn delay_after(&self, round: usize) -> std::time::Duration {
        if round == 0 {
            return std::time::Duration::ZERO;
        }
        let delay = self.base_delay.as_secs_f64() * round as f64;
        std::time::Duration::from_secs_f64(delay.min(self.max_delay.as_secs_f64()))
    }
}

// ── 網址解析 ─────────────────────────────────────────────────────

/// 以播放清單的最終網址為基準解析子網址。
///
/// 對照 `_load_m3u8`／`_playlist_base` 的註解：
/// 只有 query 的子網址（`?token=...`）必須以「完整的播放清單網址」為基準，
/// 不能只拿目錄，否則 RFC 3986 會解析錯。
pub fn resolve_uri(base: &Url, reference: &str) -> Result<Url, url::ParseError> {
    base.join(reference)
}

// ── 分段計畫 ─────────────────────────────────────────────────────

/// 一個分段實際要用的金鑰與 IV。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedKey {
    pub url: Url,
    pub iv: [u8; 16],
}

/// 準備好要下載的一個分段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedSegment {
    /// 在播放清單中的索引（續傳檔名以此為準，不用 URL basename）。
    pub index: usize,
    pub sequence: u64,
    pub url: Url,
    pub key: Option<PlannedKey>,
    pub byte_range: Option<ByteRange>,
    pub discontinuity: bool,
}

/// 整份播放清單的分段計畫。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SegmentPlan {
    pub media_sequence: u64,
    pub segments: Vec<PlannedSegment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// 播放清單沒有任何分段（對照「m3u8 無有效片段」）。
    NoSegments,
    /// 只支援 identity 的 AES-128。
    UnsupportedEncryption,
    InvalidUrl(url::ParseError),
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlanError::NoSegments => write!(f, "m3u8 無有效片段（可能被阻擋或改版）"),
            PlanError::UnsupportedEncryption => {
                write!(f, "Unsupported HLS encryption (expected identity AES-128)")
            }
            PlanError::InvalidUrl(error) => write!(f, "m3u8 網址無效: {error}"),
        }
    }
}

impl std::error::Error for PlanError {}

impl From<url::ParseError> for PlanError {
    fn from(error: url::ParseError) -> Self {
        Self::InvalidUrl(error)
    }
}

/// 把播放清單轉成可下載的分段計畫。
///
/// 對照 `_create_m3u8`（893-943 行）：
/// - 分段網址與金鑰網址都以「播放清單最終網址」為基準。
/// - `EXT-X-KEY` 只作用到下一次宣告。
/// - 沒有明示 IV 時，用 `media_sequence + 分段索引`。
pub fn plan_segments(playlist: &Playlist, base: &Url) -> Result<SegmentPlan, PlanError> {
    if playlist.segments.is_empty() {
        return Err(PlanError::NoSegments);
    }
    let mut plan = SegmentPlan {
        media_sequence: playlist.media_sequence,
        segments: Vec::with_capacity(playlist.segments.len()),
    };
    for (index, segment) in playlist.segments.iter().enumerate() {
        let url = base.join(&segment.uri)?;
        let key = match &segment.key {
            None => None,
            Some(key) if !key.is_encrypted() => None,
            Some(key) => {
                if !key.is_identity_aes128() {
                    return Err(PlanError::UnsupportedEncryption);
                }
                let Some(uri) = key.uri.as_deref() else {
                    return Err(PlanError::UnsupportedEncryption);
                };
                let key_url = base.join(uri)?;
                let iv = key
                    .iv_for_sequence(segment.sequence)
                    .ok_or(PlanError::UnsupportedEncryption)?;
                Some(PlannedKey { url: key_url, iv })
            }
        };
        plan.segments.push(PlannedSegment {
            index,
            sequence: segment.sequence,
            url,
            key,
            byte_range: segment.byte_range,
            discontinuity: segment.discontinuity,
        });
    }
    Ok(plan)
}

// ── 測試 ─────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    const MASTER: &str = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360,CODECS=\"avc1.4d401e,mp4a.40.2\"
low/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2800000,RESOLUTION=1280x720
mid/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080
high/index.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1200000
audio/index.m3u8
";

    const MEDIA: &str = "\
#EXTM3U
#EXT-X-VERSION:3
#EXT-X-TARGETDURATION:10
#EXT-X-MEDIA-SEQUENCE:5
#EXT-X-KEY:METHOD=AES-128,URI=\"https://cdn.example/key1.bin\",IV=0x1
#EXTINF:9.009,
seg-5.ts
#EXTINF:9.009,
seg-6.ts
#EXT-X-KEY:METHOD=AES-128,URI=\"https://cdn.example/key2.bin\"
#EXTINF:9.009,
seg-7.ts
#EXT-X-DISCONTINUITY
#EXT-X-KEY:METHOD=NONE
#EXTINF:3.003,
seg-8.ts
#EXT-X-ENDLIST
";

    #[test]
    fn parses_master_variants() {
        let playlist = parse(MASTER).unwrap();
        assert_eq!(playlist.variants.len(), 4);
        assert_eq!(playlist.variants[0].uri, "low/index.m3u8");
        assert_eq!(playlist.variants[0].resolution, Some((640, 360)));
        assert_eq!(
            playlist.variants[0].codecs.as_deref(),
            Some("avc1.4d401e,mp4a.40.2")
        );
        assert_eq!(playlist.variants[1].bandwidth, 2_800_000);
        assert!(playlist.segments.is_empty());
    }

    #[test]
    fn selects_highest_then_bandwidth() {
        let playlist = parse(MASTER).unwrap();
        let chosen = select_variant(&playlist.variants, ResolutionPreference::Highest).unwrap();
        assert_eq!(chosen.uri, "high/index.m3u8");

        // 沒有解析度時，退而比較頻寬。
        let no_res: Vec<Variant> = playlist
            .variants
            .iter()
            .filter(|variant| variant.resolution.is_none())
            .cloned()
            .collect();
        let chosen = select_variant(&no_res, ResolutionPreference::Highest).unwrap();
        assert_eq!(chosen.uri, "audio/index.m3u8");
    }

    #[test]
    fn selects_lowest() {
        let playlist = parse(MASTER).unwrap();
        let chosen = select_variant(&playlist.variants, ResolutionPreference::Lowest).unwrap();
        assert_eq!(chosen.uri, "low/index.m3u8");
    }

    #[test]
    fn selects_target_at_or_below() {
        let playlist = parse(MASTER).unwrap();
        let chosen = select_variant(&playlist.variants, ResolutionPreference::Target(720)).unwrap();
        assert_eq!(chosen.uri, "mid/index.m3u8");

        // 目標低於所有已知解析度：選最小的。
        let chosen = select_variant(&playlist.variants, ResolutionPreference::Target(240)).unwrap();
        assert_eq!(chosen.uri, "low/index.m3u8");
    }

    #[test]
    fn parses_media_segments_and_key_rotation() {
        let playlist = parse(MEDIA).unwrap();
        assert_eq!(playlist.media_sequence, 5);
        assert_eq!(playlist.segments.len(), 4);
        assert!(playlist.end_list);

        let first = &playlist.segments[0];
        assert_eq!(first.sequence, 5);
        assert_eq!(first.duration_millis, 9009);
        assert_eq!(
            first.key.as_ref().unwrap().iv,
            Some([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1])
        );

        let third = &playlist.segments[2];
        assert_eq!(third.sequence, 7);
        assert_eq!(
            third.key.as_ref().unwrap().uri.as_deref(),
            Some("https://cdn.example/key2.bin")
        );
        assert_eq!(third.key.as_ref().unwrap().iv, None);

        let fourth = &playlist.segments[3];
        assert!(fourth.discontinuity);
        assert!(fourth.key.is_none());
    }

    #[test]
    fn default_iv_is_media_sequence() {
        let key = Key {
            method: "AES-128".to_owned(),
            uri: Some("https://cdn.example/key.bin".to_owned()),
            iv: None,
            key_format: None,
        };
        assert_eq!(
            key.iv_for_sequence(7),
            Some([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7])
        );
    }

    #[test]
    fn rejects_bad_iv() {
        let text = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\",IV=12\n#EXTINF:1,\na.ts\n";
        assert_eq!(parse(text), Err(ParseError::InvalidIv("12".to_owned())));
    }

    #[test]
    fn rejects_missing_header() {
        assert_eq!(parse("#EXTINF:1,\na.ts\n"), Err(ParseError::MissingHeader));
    }

    #[test]
    fn resolves_query_only_uri_against_playlist() {
        let base = Url::parse("https://cdn.example/path/index.m3u8?old=1").unwrap();
        let resolved = resolve_uri(&base, "?token=abc").unwrap();
        assert_eq!(
            resolved.as_str(),
            "https://cdn.example/path/index.m3u8?token=abc"
        );
        let resolved = resolve_uri(&base, "seg.ts").unwrap();
        assert_eq!(resolved.as_str(), "https://cdn.example/path/seg.ts");
    }

    #[test]
    fn parses_byte_range() {
        let text = "#EXTM3U\n#EXT-X-BYTERANGE:1024@512\n#EXTINF:1,\na.ts\n";
        let playlist = parse(text).unwrap();
        assert_eq!(
            playlist.segments[0].byte_range,
            Some(ByteRange {
                length: 1024,
                offset: Some(512)
            })
        );
    }

    fn hex(text: &str) -> Vec<u8> {
        let text: String = text.chars().filter(|c| !c.is_whitespace()).collect();
        text.as_bytes()
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    #[test]
    fn decrypts_nist_aes128_cbc_vector() {
        // NIST SP 800-38A，F.2.1 CBC-AES128.Decrypt 的第一個區塊。
        let key: [u8; 16] = hex("2b7e151628aed2a6abf7158809cf4f3c").try_into().unwrap();
        let iv: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
        let ciphertext = hex("7649abac8119b246cee98e9b12e9197d");
        let plaintext = decrypt_aes128_cbc(&key, &iv, &ciphertext).unwrap();
        assert_eq!(plaintext, hex("6bc1bee22e409f96e93d7e117393172a"));
    }

    #[test]
    fn rejects_non_block_ciphertext() {
        assert_eq!(
            decrypt_aes128_cbc(&[0; 16], &[0; 16], &[0; 15]),
            Err(CryptoError::InvalidLength(15))
        );
    }

    #[test]
    fn strips_padding_only_when_ts_boundary_returns() {
        let mut data = vec![0x47_u8; 188 * 2];
        data.extend_from_slice(&[4, 4, 4, 4]);
        assert!(strip_ts_padding(&mut data));
        assert_eq!(data.len(), 188 * 2);

        // 已經在 TS 邊界：不動。
        let mut aligned = vec![0x47_u8; 188 * 2];
        assert!(!strip_ts_padding(&mut aligned));
        assert_eq!(aligned.len(), 188 * 2);

        // 尾端不是合法的填充。
        let mut garbage = vec![0x47_u8; 190];
        assert!(!strip_ts_padding(&mut garbage));
        assert_eq!(garbage.len(), 190);
    }

    #[test]
    fn validates_ts_segments() {
        assert!(is_valid_ts_segment(&vec![0x47_u8; 188]));
        assert!(!is_valid_ts_segment(&vec![0x47_u8; 187]));
        assert!(!is_valid_ts_segment(&vec![0x00_u8; 188]));
    }

    fn encrypt(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
        use cbc::cipher::{BlockEncryptMut, KeyIvInit};
        let mut buffer = data.to_vec();
        let cipher = cbc::Encryptor::<aes::Aes128>::new(key.into(), iv.into());
        cipher
            .encrypt_padded_mut::<cbc::cipher::block_padding::NoPadding>(&mut buffer, data.len())
            .unwrap();
        buffer
    }

    #[test]
    fn processes_encrypted_segment_with_padding() {
        let key = [7_u8; 16];
        let iv = [9_u8; 16];
        let mut plaintext = vec![0x47_u8; 188];
        plaintext.extend_from_slice(&[4, 4, 4, 4]);
        let ciphertext = encrypt(&key, &iv, &plaintext);
        let output = process_segment(&ciphertext, Some((&key, &iv))).unwrap();
        assert_eq!(output.len(), 188);
        assert_eq!(output[0], 0x47);
    }

    #[test]
    fn processes_plain_segment() {
        let ts = vec![0x47_u8; 188];
        assert_eq!(process_segment(&ts, None).unwrap(), ts);
    }

    #[test]
    fn rejects_invalid_media() {
        assert_eq!(
            process_segment(&[0_u8; 188], None),
            Err(SegmentError::InvalidMedia)
        );
    }

    #[test]
    fn retry_policy_is_linear_and_capped() {
        use std::time::Duration;
        let policy = RetryPolicy::default();
        assert_eq!(policy.delay_after(0), Duration::ZERO);
        assert_eq!(policy.delay_after(1), Duration::from_millis(1500));
        assert_eq!(policy.delay_after(2), Duration::from_millis(3000));
        assert_eq!(policy.delay_after(4), Duration::from_millis(6000));
        assert_eq!(policy.delay_after(5), Duration::from_millis(6000));
    }

    #[test]
    fn plans_segments_with_keys_and_default_iv() {
        let playlist = parse(MEDIA).unwrap();
        let base = Url::parse("https://cdn.example/path/index.m3u8").unwrap();
        let plan = plan_segments(&playlist, &base).unwrap();

        assert_eq!(plan.media_sequence, 5);
        assert_eq!(plan.segments.len(), 4);

        let first = &plan.segments[0];
        assert_eq!(first.index, 0);
        assert_eq!(first.sequence, 5);
        assert_eq!(first.url.as_str(), "https://cdn.example/path/seg-5.ts");
        let key = first.key.as_ref().unwrap();
        assert_eq!(key.url.as_str(), "https://cdn.example/key1.bin");
        assert_eq!(key.iv, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);

        // 第二把金鑰沒有明示 IV：用該分段的 media sequence（7）。
        let third = &plan.segments[2];
        assert_eq!(
            third.key.as_ref().unwrap().iv,
            [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7]
        );

        // METHOD=NONE 之後不再帶金鑰。
        assert!(plan.segments[3].key.is_none());
        assert!(plan.segments[3].discontinuity);
    }

    #[test]
    fn plan_rejects_unsupported_encryption() {
        let text = "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"k\"\n#EXTINF:1,\na.ts\n";
        let playlist = parse(text).unwrap();
        let base = Url::parse("https://cdn.example/index.m3u8").unwrap();
        assert_eq!(
            plan_segments(&playlist, &base),
            Err(PlanError::UnsupportedEncryption)
        );
    }

    #[test]
    fn plan_rejects_empty_playlist() {
        let playlist = parse(MASTER).unwrap();
        let base = Url::parse("https://cdn.example/index.m3u8").unwrap();
        assert_eq!(plan_segments(&playlist, &base), Err(PlanError::NoSegments));
    }
}
