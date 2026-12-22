//! 字幕領域模型：cue、時間軸、SRT/WebVTT 解析與序列化、文字正規化。
//!
//! 對照來源：
//! - `upstream/UAV-Downloader/src/uav_downloader/subtitles/domain.py`
//! - `upstream/UAV-Downloader/src/uav_downloader/subtitles/engine.py`
//! - `upstream/FetchJAV_Public/subtitle_domain.py`
//! - `upstream/FetchJAV_Public/subtitle/parser.py`
//!
//! 與 Python 版的差異：
//! - 片語記憶（`_PHRASES`、`_NONLEXICAL` 等翻譯表）屬於翻譯層，不在領域模型；
//!   這裡只移植純文字規則（`normalize_cue`、`postprocess_english`、
//!   `postprocess_taiwan`）與 SRT/VTT 結構。
//! - 沒有 `unicode-normalization` 依賴，`nfkc_subset` 只涵蓋全形 ASCII、
//!   半形片假名與表意空格；其他 NFKC 對應需要額外的 Unicode 字表。
//! - 時間用 [`Duration`]（毫秒精度）表示，負值在解析時就回報錯誤，不可能進入模型。
//! - Python 的 `parse_srt` 保留原始序號與時間軸字串；這裡解析成結構化的 cue。

use std::fmt;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use fancy_regex::{Captures, Regex};

const MILLIS_PER_SECOND: u64 = 1_000;
const MILLIS_PER_MINUTE: u64 = 60 * MILLIS_PER_SECOND;
const MILLIS_PER_HOUR: u64 = 60 * MILLIS_PER_MINUTE;

// ── 基本型別 ────────────────────────────────────────────────────

/// 一個字幕 cue。時間軸是半開區間 `[start, end)`。
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Cue {
    /// 開始時間。
    pub start: Duration,
    /// 結束時間。
    pub end: Duration,
    /// cue 文字，可含換行。
    pub text: String,
}

impl Cue {
    /// 建立一個 cue。
    pub fn new(start: Duration, end: Duration, text: impl Into<String>) -> Self {
        Self {
            start,
            end,
            text: text.into(),
        }
    }

    /// cue 的時長；`end < start` 時回傳零（不 panic）。
    pub fn duration(&self) -> Duration {
        self.end.saturating_sub(self.start)
    }

    /// `end >= start` 即視為合法。零長度的 cue 合法，但播放器通常會忽略。
    pub fn is_valid(&self) -> bool {
        self.end >= self.start
    }

    /// 兩個 cue 是否重疊。相接（前一個 end 等於後一個 start）不算重疊，
    /// 零長度的 cue 不與任何 cue 重疊。
    pub fn overlaps(&self, other: &Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}

/// 一串字幕 cue。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SubtitleTrack {
    /// 依檔案順序排列的 cue；不保證已排序，需要時呼叫 [`SubtitleTrack::sort`]。
    pub cues: Vec<Cue>,
}

impl SubtitleTrack {
    /// 空的字幕軌。
    pub fn new() -> Self {
        Self::default()
    }

    /// 由既有的 cue 建立字幕軌。
    pub fn from_cues(cues: Vec<Cue>) -> Self {
        Self { cues }
    }

    /// cue 數量。
    pub fn len(&self) -> usize {
        self.cues.len()
    }

    /// 是否沒有任何 cue。
    pub fn is_empty(&self) -> bool {
        self.cues.is_empty()
    }

    /// 加入一個 cue。
    pub fn push(&mut self, cue: Cue) {
        self.cues.push(cue);
    }

    /// 加入多個 cue。
    pub fn extend(&mut self, cues: impl IntoIterator<Item = Cue>) {
        self.cues.extend(cues);
    }

    /// 從最早的開始到最晚的結束，涵蓋的總時間。
    pub fn duration(&self) -> Duration {
        let start = self.cues.iter().map(|cue| cue.start).min();
        let end = self.cues.iter().map(|cue| cue.end).max();
        match (start, end) {
            (Some(start), Some(end)) => end.saturating_sub(start),
            _ => Duration::ZERO,
        }
    }

    /// 依開始時間（再依結束時間）穩定排序。
    pub fn sort(&mut self) {
        self.cues.sort_by_key(|cue| (cue.start, cue.end));
    }

    /// 檢查每個 cue 的順序與時間範圍。
    ///
    /// 負值不可能出現（[`Duration`] 不能表示負數），解析階段就會拒絕。
    /// 這個方法檢查 `end < start`，以及 cue 是否與前一個 cue 重疊；
    /// 未依時間排序的檔案也會在這裡被判定為重疊，請先 [`SubtitleTrack::sort`]。
    pub fn validate(&self) -> Result<(), SubtitleError> {
        let mut previous_end: Option<Duration> = None;
        for (cue_index, cue) in self.cues.iter().enumerate() {
            if cue.end < cue.start {
                return Err(SubtitleError::EndBeforeStart {
                    cue_index,
                    start_ms: to_millis(cue.start),
                    end_ms: to_millis(cue.end),
                });
            }
            if let Some(end) = previous_end.filter(|end| cue.start < *end) {
                return Err(SubtitleError::OverlappingCues {
                    cue_index,
                    previous_end_ms: to_millis(end),
                    start_ms: to_millis(cue.start),
                });
            }
            previous_end = Some(cue.end);
        }
        Ok(())
    }

    /// 語言偵測：以全部 cue 文字的字元腳本判斷。
    pub fn detect_language(&self) -> Language {
        let text = self
            .cues
            .iter()
            .map(|cue| cue.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        Language::detect(&text)
    }
}

// ── 錯誤 ────────────────────────────────────────────────────────

/// 字幕解析、驗證與時間軸操作的錯誤。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubtitleError {
    /// 區塊中找不到時間軸行（`block` 從 1 開始）。
    MissingTimingLine { block: usize },
    /// 時間軸行不含 `-->` 或無法解析（`block` 從 1 開始）。
    InvalidTimingLine { block: usize, line: String },
    /// 時間戳格式不合法。
    InvalidTimestamp { value: String },
    /// 時間戳是負值。
    NegativeTimestamp { value: String },
    /// 時間戳超出 `u64` 毫秒可表示的範圍。
    TimestampOverflow { value: String },
    /// cue 的結束時間早於開始時間（`cue_index` 從 0 開始）。
    EndBeforeStart {
        cue_index: usize,
        start_ms: u64,
        end_ms: u64,
    },
    /// cue 與前一個 cue 重疊，或檔案未依時間排序（`cue_index` 從 0 開始）。
    OverlappingCues {
        cue_index: usize,
        previous_end_ms: u64,
        start_ms: u64,
    },
    /// 時間軸平移後會變成負值或溢位（`cue_index` 從 0 開始）。
    TimeOutOfRange { cue_index: usize, offset_ms: i64 },
    /// 不是 WebVTT：缺少 `WEBVTT` 標頭。
    MissingWebVttHeader,
    /// 不是有效的 ASS／SSA：缺少 `[Events]` 或 `Format`。
    InvalidAss { reason: String },
    /// 讀寫字幕檔失敗。
    Io(String),
    /// 位元組不是 UTF-8，或不是合法的 UTF-16。
    UnsupportedEncoding,
}

impl fmt::Display for SubtitleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingTimingLine { block } => {
                write!(formatter, "第 {block} 個字幕區塊缺少時間軸行")
            }
            Self::InvalidTimingLine { block, line } => {
                write!(formatter, "第 {block} 個字幕區塊的時間軸行不合法：{line}")
            }
            Self::InvalidTimestamp { value } => write!(formatter, "時間戳格式不合法：{value}"),
            Self::NegativeTimestamp { value } => write!(formatter, "時間戳不可為負值：{value}"),
            Self::TimestampOverflow { value } => {
                write!(formatter, "時間戳超出可表示範圍：{value}")
            }
            Self::EndBeforeStart {
                cue_index,
                start_ms,
                end_ms,
            } => write!(
                formatter,
                "第 {cue_index} 個 cue 的結束時間 {end_ms}ms 早於開始時間 {start_ms}ms"
            ),
            Self::OverlappingCues {
                cue_index,
                previous_end_ms,
                start_ms,
            } => write!(
                formatter,
                "第 {cue_index} 個 cue 的開始時間 {start_ms}ms 早於前一個 cue 的結束時間 {previous_end_ms}ms（重疊或未排序）"
            ),
            Self::TimeOutOfRange {
                cue_index,
                offset_ms,
            } => write!(
                formatter,
                "第 {cue_index} 個 cue 平移 {offset_ms}ms 後超出可表示範圍"
            ),
            Self::MissingWebVttHeader => formatter.write_str("不是 WebVTT：缺少 WEBVTT 標頭"),
            Self::InvalidAss { reason } => write!(formatter, "不是有效的 ASS／SSA：{reason}"),
            Self::Io(message) => write!(formatter, "讀寫字幕檔失敗：{message}"),
            Self::UnsupportedEncoding => formatter.write_str("字幕位元組不是 UTF-8 或 UTF-16"),
        }
    }
}

impl std::error::Error for SubtitleError {}

// ── 時間戳 ──────────────────────────────────────────────────────

/// 解析 `HH:MM:SS,mmm`、`HH:MM:SS.mmm`、`MM:SS.mmm` 或省略毫秒的形式。
///
/// 分鐘與秒可以大於 59（逐段相加，和 Python 版一致）。小數超過三位會截斷，
/// 不足三位會補零。負值、非數字與溢位都會回傳明確錯誤。
pub fn parse_timestamp(raw: &str) -> Result<Duration, SubtitleError> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(SubtitleError::InvalidTimestamp {
            value: raw.to_owned(),
        });
    }
    if value.starts_with('-') {
        return Err(SubtitleError::NegativeTimestamp {
            value: raw.to_owned(),
        });
    }

    let normalized = value.replace(',', ".");
    let parts: Vec<&str> = normalized.split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [hours, minutes, seconds] => (*hours, *minutes, *seconds),
        [minutes, seconds] => ("0", *minutes, *seconds),
        _ => {
            return Err(SubtitleError::InvalidTimestamp {
                value: raw.to_owned(),
            });
        }
    };

    let hours = parse_digits(hours, raw)?;
    let minutes = parse_digits(minutes, raw)?;
    let (seconds, millis) = parse_seconds(seconds, raw)?;

    let total = hours
        .checked_mul(MILLIS_PER_HOUR)
        .and_then(|total| {
            minutes
                .checked_mul(MILLIS_PER_MINUTE)
                .and_then(|part| total.checked_add(part))
        })
        .and_then(|total| {
            seconds
                .checked_mul(MILLIS_PER_SECOND)
                .and_then(|part| total.checked_add(part))
        })
        .and_then(|total| total.checked_add(millis))
        .ok_or_else(|| SubtitleError::TimestampOverflow {
            value: raw.to_owned(),
        })?;

    Ok(Duration::from_millis(total))
}

fn parse_digits(value: &str, raw: &str) -> Result<u64, SubtitleError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(SubtitleError::InvalidTimestamp {
            value: raw.to_owned(),
        });
    }
    value
        .parse::<u64>()
        .map_err(|_| SubtitleError::TimestampOverflow {
            value: raw.to_owned(),
        })
}

fn parse_seconds(value: &str, raw: &str) -> Result<(u64, u64), SubtitleError> {
    let (seconds, fraction) = value
        .split_once('.')
        .map_or((value, None), |(seconds, fraction)| {
            (seconds, Some(fraction))
        });
    let seconds = parse_digits(seconds, raw)?;
    let Some(fraction) = fraction else {
        return Ok((seconds, 0));
    };
    if fraction.is_empty() || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(SubtitleError::InvalidTimestamp {
            value: raw.to_owned(),
        });
    }
    let mut digits = fraction.chars().take(3).collect::<String>();
    while digits.len() < 3 {
        digits.push('0');
    }
    let millis = parse_digits(&digits, raw)?;
    Ok((seconds, millis))
}

/// 格式化成 SRT 時間戳：`HH:MM:SS,mmm`。
pub fn format_srt_timestamp(time: Duration) -> String {
    format_timestamp(time, ',')
}

/// 格式化成 WebVTT 時間戳：`HH:MM:SS.mmm`。
pub fn format_vtt_timestamp(time: Duration) -> String {
    format_timestamp(time, '.')
}

fn format_timestamp(time: Duration, separator: char) -> String {
    let total = to_millis(time);
    let hours = total / MILLIS_PER_HOUR;
    let rest = total % MILLIS_PER_HOUR;
    let minutes = rest / MILLIS_PER_MINUTE;
    let rest = rest % MILLIS_PER_MINUTE;
    let seconds = rest / MILLIS_PER_SECOND;
    let millis = rest % MILLIS_PER_SECOND;
    format!("{hours:02}:{minutes:02}:{seconds:02}{separator}{millis:03}")
}

fn to_millis(value: Duration) -> u64 {
    u64::try_from(value.as_millis()).unwrap_or(u64::MAX)
}

// ── 序列化選項 ──────────────────────────────────────────────────

/// 序列化選項。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WriteOptions {
    /// 輸出開頭加上 UTF-8 BOM。
    pub bom: bool,
    /// 使用 CRLF 換行（預設 LF）。
    pub crlf: bool,
}

impl WriteOptions {
    fn eol(self) -> &'static str {
        if self.crlf { "\r\n" } else { "\n" }
    }
}

// ── SRT ────────────────────────────────────────────────────────

impl SubtitleTrack {
    /// 解析 SRT。
    ///
    /// 容忍 BOM、CRLF/CR、逗號或句點毫秒、缺少序號、多行文字，以及時間軸
    /// 後面的定位設定。序號只是標籤，解析時會忽略並重新編號。
    ///
    /// UAV 版的 `parse_srt` 要求時間軸一定在第二行；這裡改成在前三行中尋找
    /// （FetchJAV 版行為），因此缺序號的檔案也能讀。UAV 版遇到壞區塊會拋錯，
    /// FetchJAV 版會跳過；這裡回傳明確錯誤，由呼叫端決定是否忽略。
    pub fn from_srt(text: &str) -> Result<Self, SubtitleError> {
        let normalized = normalize_newlines(strip_bom(text));
        let mut cues = Vec::new();
        for (block_index, block) in subtitle_blocks(&normalized).into_iter().enumerate() {
            let block_number = block_index + 1;
            let Some(timing_index) = block.iter().take(3).position(|line| line.contains("-->"))
            else {
                return Err(SubtitleError::MissingTimingLine {
                    block: block_number,
                });
            };
            let Some(timing_line) = block.get(timing_index) else {
                continue;
            };
            let (start, end) = parse_timing_line(timing_line, block_number)?;
            if end < start {
                return Err(SubtitleError::EndBeforeStart {
                    cue_index: cues.len(),
                    start_ms: to_millis(start),
                    end_ms: to_millis(end),
                });
            }
            let text = block.get(timing_index + 1..).unwrap_or_default().join("\n");
            let text = normalize_text(&text);
            if text.is_empty() {
                continue;
            }
            cues.push(Cue { start, end, text });
        }
        Ok(Self { cues })
    }

    /// 序列化成 SRT（LF、無 BOM、序號從 1 開始）。
    pub fn to_srt(&self) -> String {
        self.to_srt_with(WriteOptions::default())
    }

    /// 以指定選項序列化成 SRT。
    pub fn to_srt_with(&self, options: WriteOptions) -> String {
        let eol = options.eol();
        let mut blocks = Vec::with_capacity(self.cues.len());
        for (index, cue) in self.cues.iter().enumerate() {
            blocks.push(format!(
                "{}\n{} --> {}\n{}",
                index + 1,
                format_srt_timestamp(cue.start),
                format_srt_timestamp(cue.end),
                normalized_cue_text(&cue.text)
            ));
        }
        let mut output = String::new();
        if options.bom {
            output.push('\u{feff}');
        }
        for (index, block) in blocks.iter().enumerate() {
            if index > 0 {
                output.push_str(eol);
                output.push_str(eol);
            }
            output.push_str(&block.replace('\n', eol));
        }
        if !blocks.is_empty() {
            output.push_str(eol);
        }
        output
    }
}

fn parse_timing_line(line: &str, block: usize) -> Result<(Duration, Duration), SubtitleError> {
    let Some((start, end)) = line.split_once("-->") else {
        return Err(SubtitleError::InvalidTimingLine {
            block,
            line: line.trim().to_owned(),
        });
    };
    let start = parse_timestamp(start.trim())?;
    // SRT 的定位設定、WebVTT 的 cue 設定都接在結束時間後面，忽略。
    let end = parse_timestamp(end.split_whitespace().next().unwrap_or_default())?;
    Ok((start, end))
}

// ── WebVTT ────────────────────────────────────────────────────

impl SubtitleTrack {
    /// 解析 WebVTT。
    ///
    /// 需要 `WEBVTT` 標頭；`NOTE`、`STYLE`、`REGION` 區塊會跳過。時間戳接受
    /// `HH:MM:SS.mmm` 與 `MM:SS.mmm`，cue 設定（`align`、`position` 等）解析後
    /// 忽略。cue 文字會做 HTML 標記與 entity 正規化。
    pub fn from_vtt(text: &str) -> Result<Self, SubtitleError> {
        let normalized = normalize_newlines(strip_bom(text));
        let lines: Vec<&str> = normalized.lines().collect();
        let Some(header) = lines.first() else {
            return Err(SubtitleError::MissingWebVttHeader);
        };
        if !is_webvtt_header(header) {
            return Err(SubtitleError::MissingWebVttHeader);
        }

        let mut index = 1;
        // 標頭區可以帶 Kind、Language、X-TIMESTAMP-MAP 等中繼資料。
        while index < lines.len() {
            let line = lines[index];
            if line.trim().is_empty() || line.contains("-->") {
                break;
            }
            index += 1;
        }
        while index < lines.len() && lines[index].trim().is_empty() {
            index += 1;
        }
        let body = lines[index..].join("\n");

        let mut cues = Vec::new();
        for (block_index, block) in subtitle_blocks(&body).into_iter().enumerate() {
            let block_number = block_index + 1;
            let Some(first) = block.first() else {
                continue;
            };
            if is_vtt_metadata_block(first.trim_start()) {
                continue;
            }
            let timing_index = if first.contains("-->") {
                0
            } else if block.get(1).is_some_and(|line| line.contains("-->")) {
                1
            } else {
                return Err(SubtitleError::MissingTimingLine {
                    block: block_number,
                });
            };
            let Some(timing_line) = block.get(timing_index) else {
                continue;
            };
            let (start, end) = parse_timing_line(timing_line, block_number)?;
            if end < start {
                return Err(SubtitleError::EndBeforeStart {
                    cue_index: cues.len(),
                    start_ms: to_millis(start),
                    end_ms: to_millis(end),
                });
            }
            let text = block.get(timing_index + 1..).unwrap_or_default().join("\n");
            let text = normalize_text(&text);
            if text.is_empty() {
                continue;
            }
            cues.push(Cue { start, end, text });
        }
        Ok(Self { cues })
    }

    /// 序列化成 WebVTT（LF、無 BOM、不輸出 cue 設定）。
    pub fn to_vtt(&self) -> String {
        self.to_vtt_with(WriteOptions::default())
    }

    /// 以指定選項序列化成 WebVTT。
    pub fn to_vtt_with(&self, options: WriteOptions) -> String {
        let eol = options.eol();
        let mut output = String::new();
        if options.bom {
            output.push('\u{feff}');
        }
        output.push_str("WEBVTT");
        output.push_str(eol);
        output.push_str(eol);
        for (index, cue) in self.cues.iter().enumerate() {
            if index > 0 {
                output.push_str(eol);
            }
            output.push_str(&format!(
                "{} --> {}",
                format_vtt_timestamp(cue.start),
                format_vtt_timestamp(cue.end)
            ));
            output.push_str(eol);
            // cue 內容不可含 `-->`，否則會提前結束 cue。
            let text = normalized_cue_text(&cue.text).replace("-->", "--&gt;");
            for line in text.lines() {
                output.push_str(line);
                output.push_str(eol);
            }
        }
        output
    }
}

fn is_webvtt_header(line: &str) -> bool {
    let line = line.trim_start();
    let Some(prefix) = line.get(..6) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case("WEBVTT") {
        return false;
    }
    line.get(6..).is_none_or(|rest| {
        rest.is_empty() || rest.starts_with(char::is_whitespace) || rest.starts_with('-')
    })
}

fn is_vtt_metadata_block(line: &str) -> bool {
    ["NOTE", "STYLE", "REGION"].into_iter().any(|keyword| {
        line.strip_prefix(keyword)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    })
}

// ── 文字正規化 ──────────────────────────────────────────────────

/// 正規化 cue 文字：移除 script、HTML/ASS 標記、解碼常見 entity、
/// 把 `\N`／`\n` 轉成換行，並壓縮空白。
///
/// 以 Python 的 `sanitize_text` 為基礎，再補上 WebVTT 與 ASS 常見寫法。
pub fn normalize_text(text: &str) -> String {
    let normalized = normalize_newlines(text);
    let without_scripts = strip_script_blocks(&normalized);
    let without_overrides = strip_ass_overrides(&without_scripts);
    let without_markup = strip_markup(&without_overrides);
    let decoded = decode_entities(&without_markup);
    let unescaped = replace_escape_sequences(&decoded);
    unescaped
        .lines()
        .map(collapse_horizontal_whitespace)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

fn subtitle_blocks(text: &str) -> Vec<Vec<&str>> {
    let mut blocks = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            if !current.is_empty() {
                blocks.push(std::mem::take(&mut current));
            }
        } else {
            current.push(line);
        }
    }
    if !current.is_empty() {
        blocks.push(current);
    }
    blocks
}

fn normalized_cue_text(text: &str) -> String {
    let normalized = normalize_newlines(text);
    normalized
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn collapse_horizontal_whitespace(line: &str) -> String {
    let mut output = String::with_capacity(line.len());
    let mut pending_space = false;
    for character in line.chars() {
        if character.is_whitespace() {
            pending_space = true;
        } else {
            if pending_space && !output.is_empty() {
                output.push(' ');
            }
            pending_space = false;
            output.push(character);
        }
    }
    output
}

fn strip_script_blocks(text: &str) -> String {
    // 只轉小寫 ASCII，位元組長度不變，索引仍對得上原文。
    let lower = text.to_ascii_lowercase();
    let mut output = String::with_capacity(text.len());
    let mut position = 0;
    while let Some(relative) = lower[position..].find("<script") {
        let start = position + relative;
        output.push_str(&text[position..start]);
        let rest = &lower[start..];
        let Some(end_relative) = rest.find("</script>") else {
            // 沒有結尾標籤：保留原文，和 Python 的 regex 一致。
            position = start;
            break;
        };
        position = start + end_relative + "</script>".len();
    }
    output.push_str(&text[position..]);
    output
}

fn strip_ass_overrides(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut output = String::with_capacity(text.len());
    let mut last = 0;
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'{'
            && let Some(close_relative) = text[index..].find('}')
        {
            let close = index + close_relative;
            // 只移除 ASS 覆寫（內容含反斜線），一般大括號文字保留。
            if text[index + 1..close].contains('\\') {
                output.push_str(&text[last..index]);
                last = close + 1;
            }
            index = close + 1;
            continue;
        }
        index += 1;
    }
    output.push_str(&text[last..]);
    output
}

fn strip_markup(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        if character != '<' {
            output.push(character);
            continue;
        }
        let mut tag = String::new();
        let mut closed = false;
        for next in characters.by_ref() {
            if next == '>' {
                closed = true;
                break;
            }
            tag.push(next);
        }
        if closed && is_markup_tag(&tag) {
            if tag_name(&tag).eq_ignore_ascii_case("br") {
                output.push('\n');
            }
            continue;
        }
        // 不是標記（例如 `<3`）：原樣輸出。
        output.push('<');
        output.push_str(&tag);
        if closed {
            output.push('>');
        }
    }
    output
}

fn is_markup_tag(tag: &str) -> bool {
    let trimmed = tag.trim();
    match trimmed.trim_start_matches('/').chars().next() {
        Some(character) if character.is_ascii_alphabetic() => true,
        // WebVTT 的卡拉 OK 時間標記，例如 `<00:00:01.000>`。
        Some(character) if character.is_ascii_digit() => trimmed.contains(':'),
        _ => false,
    }
}

fn tag_name(tag: &str) -> &str {
    tag.trim()
        .trim_start_matches('/')
        .split(|character: char| character.is_whitespace() || character == '.' || character == '/')
        .next()
        .unwrap_or_default()
}

fn decode_entities(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find('&') {
        output.push_str(&rest[..index]);
        let after = &rest[index..];
        // entity 不會太長；太長的代表不是 entity，原樣保留。
        let end = after[1..]
            .find(';')
            .map(|offset| offset + 1)
            .filter(|&end| end <= 32);
        if let Some(end) = end
            && let Some(decoded) = decode_entity(&after[1..end])
        {
            output.push_str(&decoded);
            rest = &after[end + 1..];
            continue;
        }
        output.push('&');
        rest = &after[1..];
    }
    output.push_str(rest);
    output
}

fn decode_entity(entity: &str) -> Option<String> {
    let named = match entity {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{a0}",
        "hellip" => "…",
        "mdash" => "—",
        "ndash" => "–",
        // 不可見的方向標記：字幕不需要，直接移除。
        "lrm" | "rlm" => "",
        _ => {
            let value = if let Some(hex) = entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
            {
                u32::from_str_radix(hex, 16).ok()?
            } else {
                let decimal = entity.strip_prefix('#')?;
                decimal.parse().ok()?
            };
            return char::from_u32(value).map(String::from);
        }
    };
    Some(named.to_owned())
}

fn replace_escape_sequences(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            output.push(character);
            continue;
        }
        match characters.next() {
            // ASS 的硬換行／軟換行，以及不換行空白。
            Some('N' | 'n') => output.push('\n'),
            Some('h') => output.push(' '),
            Some(other) => {
                output.push('\\');
                output.push(other);
            }
            None => output.push('\\'),
        }
    }
    output
}

// ── 片語記憶用的正規化（對照 domain.py） ─────────────────────────

/// 保守的正規化，用來當整句片語查詢的 key。
///
/// 對照 Python `normalize_cue`：NFKC（子集）、壓縮空白、日文逗號／句號統一、
/// 標點周圍去空白、去成對外層引號、去邊緣裝飾標點。問號會保留。
pub fn normalize_cue(text: &str) -> String {
    let mut value = nfkc_subset(text);
    value = collapse_whitespace(&value);
    value = value.replace('、', ",").replace('。', ".");
    value = replace_pattern(&SPACE_BEFORE_PUNCTUATION, &value, "$1");
    value = replace_pattern(&SPACE_AFTER_OPENING, &value, "$1");
    value = replace_pattern(&SPACE_BEFORE_CLOSING, &value, "$1");

    for &(opening, closing) in OUTER_QUOTES {
        if value.len() >= opening.len() + closing.len()
            && value.starts_with(opening)
            && value.ends_with(closing)
        {
            value = value[opening.len()..value.len() - closing.len()]
                .trim()
                .to_owned();
            break;
        }
    }

    loop {
        let stripped = replace_pattern(&DECORATIVE_EDGE, &value, "");
        let stripped = stripped.trim().to_owned();
        if stripped == value {
            break;
        }
        value = stripped;
    }
    value
}

const OUTER_QUOTES: &[(&str, &str)] = &[
    ("「", "」"),
    ("『", "』"),
    ("“", "”"),
    ("‘", "’"),
    ("\"", "\""),
];

static SPACE_BEFORE_PUNCTUATION: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\s+([,.;:!?、。！？])").ok());
static SPACE_AFTER_OPENING: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"([「『（(\[]) +").ok());
static SPACE_BEFORE_CLOSING: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r" +([」』）)\]])").ok());
static DECORATIVE_EDGE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[.!…~〜～]+|[.!…~〜～]+$").ok());

fn replace_pattern(pattern: &LazyLock<Option<Regex>>, text: &str, replacement: &str) -> String {
    match pattern.as_ref() {
        Some(regex) => regex.replace_all(text, replacement).into_owned(),
        None => text.to_owned(),
    }
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// NFKC 的子集：全形 ASCII、半形片假名、半形標點與表意空格。
///
/// 完整的 NFKC 需要 Unicode 正規化表；在現有依賴限制下只處理字幕最常見的
/// 全形／半形差異。
fn nfkc_subset(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\u{3000}' => output.push(' '),
            '\u{ff01}'..='\u{ff5e}' => {
                output.push(char::from_u32(u32::from(character) - 0xfee0).unwrap_or(character))
            }
            '\u{ff61}'..='\u{ff65}' => output.push(match character {
                '\u{ff61}' => '。',
                '\u{ff62}' => '「',
                '\u{ff63}' => '」',
                '\u{ff64}' => '、',
                _ => '・',
            }),
            '\u{ff66}'..='\u{ff9d}' => {
                let base = halfwidth_katakana(character);
                let combined = match characters.peek() {
                    Some('\u{ff9e}') => {
                        characters.next();
                        voiced(base)
                    }
                    Some('\u{ff9f}') => {
                        characters.next();
                        semivoiced(base)
                    }
                    _ => None,
                };
                output.push(combined.unwrap_or(base));
            }
            '\u{ff9e}' => output.push('\u{3099}'),
            '\u{ff9f}' => output.push('\u{309a}'),
            _ => output.push(character),
        }
    }
    output
}

/// `U+FF66..U+FF9D` 對應的全形片假名。
const HALFWIDTH_KATAKANA: [char; 56] = [
    'ヲ', 'ァ', 'ィ', 'ゥ', 'ェ', 'ォ', 'ャ', 'ュ', 'ョ', 'ッ', 'ー', 'ア', 'イ', 'ウ', 'エ', 'オ',
    'カ', 'キ', 'ク', 'ケ', 'コ', 'サ', 'シ', 'ス', 'セ', 'ソ', 'タ', 'チ', 'ツ', 'テ', 'ト', 'ナ',
    'ニ', 'ヌ', 'ネ', 'ノ', 'ハ', 'ヒ', 'フ', 'ヘ', 'ホ', 'マ', 'ミ', 'ム', 'メ', 'モ', 'ヤ', 'ユ',
    'ヨ', 'ラ', 'リ', 'ル', 'レ', 'ロ', 'ワ', 'ン',
];

fn halfwidth_katakana(character: char) -> char {
    let index = usize::try_from(u32::from(character).saturating_sub(0xff66)).unwrap_or(usize::MAX);
    HALFWIDTH_KATAKANA.get(index).copied().unwrap_or(character)
}

fn voiced(character: char) -> Option<char> {
    Some(match character {
        'カ' => 'ガ',
        'キ' => 'ギ',
        'ク' => 'グ',
        'ケ' => 'ゲ',
        'コ' => 'ゴ',
        'サ' => 'ザ',
        'シ' => 'ジ',
        'ス' => 'ズ',
        'セ' => 'ゼ',
        'ソ' => 'ゾ',
        'タ' => 'ダ',
        'チ' => 'ヂ',
        'ツ' => 'ヅ',
        'テ' => 'デ',
        'ト' => 'ド',
        'ハ' => 'バ',
        'ヒ' => 'ビ',
        'フ' => 'ブ',
        'ヘ' => 'ベ',
        'ホ' => 'ボ',
        'ウ' => 'ヴ',
        _ => return None,
    })
}

fn semivoiced(character: char) -> Option<char> {
    Some(match character {
        'ハ' => 'パ',
        'ヒ' => 'ピ',
        'フ' => 'プ',
        'ヘ' => 'ペ',
        'ホ' => 'ポ',
        _ => return None,
    })
}

/// 台灣繁中用語後處理。對照 Python `postprocess_taiwan`。
pub fn postprocess_taiwan(text: &str) -> String {
    let mut value = text.to_owned();
    for &(source, replacement) in TAIWAN_TERMS {
        value = value.replace(source, replacement);
    }
    value = replace_pattern(&HAN_SPACE, &value, "");
    value = replace_pattern(&HAN_COMMA, &value, "，");
    value = replace_pattern(&HAN_SEMICOLON, &value, "；");
    value = replace_pattern(&HAN_COLON, &value, "：");
    replace_pattern(&SPACE_BEFORE_ASCII_PUNCTUATION, &value, "$1")
}

const TAIWAN_TERMS: &[(&str, &str)] = &[
    ("視頻", "影片"),
    ("軟件", "軟體"),
    ("硬件", "硬體"),
    ("網絡", "網路"),
    ("文件夾", "資料夾"),
    ("裏面", "裡面"),
    ("這裏", "這裡"),
    ("那裏", "那裡"),
    ("哪裏", "哪裡"),
    ("質量很好", "品質很好"),
    ("安全套", "保險套"),
    ("攝像機", "攝影機"),
    ("錄像", "錄影"),
    ("屏幕", "螢幕"),
    ("默認", "預設"),
    ("鼠標", "滑鼠"),
    ("鏈接", "連結"),
    ("快一點兒", "快一點"),
    ("慢一點兒", "慢一點"),
    ("輕一點兒", "輕一點"),
    ("舒服一點兒", "舒服一點"),
];

static HAN_SPACE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?<=[\u{3400}-\u{9fff}])[ \t]+(?=[\u{3400}-\u{9fff}])").ok());
static HAN_COMMA: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?<=[\u{3400}-\u{9fff}]),(?=[\u{3400}-\u{9fff}])").ok());
static HAN_SEMICOLON: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?<=[\u{3400}-\u{9fff}]);(?=[\u{3400}-\u{9fff}])").ok());
static HAN_COLON: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?<=[\u{3400}-\u{9fff}]):(?=[\u{3400}-\u{9fff}])").ok());
static SPACE_BEFORE_ASCII_PUNCTUATION: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[ \t]+([，。！？；：,.!?;:])").ok());

/// 英文大小寫潤飾。對照 Python `postprocess_english`。
///
/// 只修正句首 ASCII 小寫單字與獨立的第一人稱 `i`；`eBay`、`iPhone` 這類
/// 刻意的大小寫保持不動。
pub fn postprocess_english(text: &str) -> String {
    let value = match ENGLISH_LOWERCASE_I.as_ref() {
        Some(regex) => regex.replace_all(text, "I").into_owned(),
        None => text.to_owned(),
    };
    match ENGLISH_SENTENCE_START.as_ref() {
        Some(regex) => regex
            .replace_all(&value, |captures: &Captures<'_>| {
                let word = captures.get(3).map_or("", |matched| matched.as_str());
                let prefix = captures.get(1).map_or("", |matched| matched.as_str());
                let opening = captures.get(2).map_or("", |matched| matched.as_str());
                // 保留 eBay、iPhone 這類刻意的大小寫。
                if word.chars().skip(1).any(char::is_uppercase) {
                    return format!("{prefix}{opening}{word}");
                }
                let mut characters = word.chars();
                let Some(first) = characters.next() else {
                    return String::new();
                };
                format!(
                    "{prefix}{opening}{}{}",
                    first.to_ascii_uppercase(),
                    characters.as_str()
                )
            })
            .into_owned(),
        None => value,
    }
}

static ENGLISH_LOWERCASE_I: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\bi(?=\b|['’](?:m|d|ll|ve|re)\b)").ok());
static ENGLISH_SENTENCE_START: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?m)(^|(?<=[.!?])\s+)(["'“‘(\[]*)([a-z][A-Za-z'’]*)"#).ok());

// ── 語言 ──────────────────────────────────────────────────────

/// 以語言標籤或字元腳本判斷的語言。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Language {
    /// 日文。
    Japanese,
    /// 英文。
    English,
    /// 中文（無法只靠腳本區分簡繁）。
    Chinese,
    /// 韓文。
    Korean,
    /// 無法判斷。
    #[default]
    Unknown,
}

impl Language {
    /// 由語言標籤判斷，對照 Python 的 `_SOURCE_JAPANESE`、`_TARGET_ENGLISH`、
    /// `_TARGET_TAIWAN`；`ko` 系列是額外支援。
    pub fn from_tag(tag: &str) -> Self {
        match language_key(tag).as_str() {
            "ja" | "ja-jp" | "jp" | "japanese" | "日本語" => Self::Japanese,
            "en" | "en-us" | "en-gb" | "english" => Self::English,
            "zh"
            | "zh-tw"
            | "zh-hant"
            | "zh-hant-tw"
            | "traditional-chinese"
            | "taiwan"
            | "繁體中文"
            | "台灣繁中" => Self::Chinese,
            "ko" | "ko-kr" | "korean" | "한국어" => Self::Korean,
            _ => Self::Unknown,
        }
    }

    /// 對應的語言標籤。
    pub fn tag(self) -> &'static str {
        match self {
            Self::Japanese => "ja",
            Self::English => "en",
            Self::Chinese => "zh-TW",
            Self::Korean => "ko",
            Self::Unknown => "und",
        }
    }

    /// 依字元腳本判斷語言：假名優先於漢字，諺文優先於漢字。
    ///
    /// 只有漢字的中文與日文無法區分，會判成 [`Language::Chinese`]。
    pub fn detect(text: &str) -> Self {
        let normalized = nfkc_subset(text);
        let mut kana = 0usize;
        let mut han = 0usize;
        let mut hangul = 0usize;
        let mut latin = 0usize;
        for character in normalized.chars() {
            match character {
                '\u{3040}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}' | '\u{ff66}'..='\u{ff9d}' => {
                    kana += 1;
                }
                '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' => han += 1,
                '\u{1100}'..='\u{11ff}' | '\u{ac00}'..='\u{d7af}' => hangul += 1,
                character if character.is_ascii_alphabetic() => latin += 1,
                _ => {}
            }
        }
        if kana > 0 {
            Self::Japanese
        } else if hangul > 0 {
            Self::Korean
        } else if han > 0 {
            Self::Chinese
        } else if latin > 0 {
            Self::English
        } else {
            Self::Unknown
        }
    }
}

fn language_key(tag: &str) -> String {
    nfkc_subset(tag).trim().to_lowercase().replace('_', "-")
}

// ── ASS / SSA ─────────────────────────────────────────────────

impl SubtitleTrack {
    /// 解析 ASS／SSA 的 `[Events]` 區塊。
    ///
    /// 對照原版 `parse_ass`：只取 `Dialogue:` 行，欄位順序依 `Format:` 決定；
    /// 文字會去掉 `{...}` 覆寫碼，`\N`／`\n` 轉成換行、`\h` 轉成空白。
    ///
    /// 時間 `H:MM:SS.cc` 的百分之一秒由 [`parse_timestamp`] 補成毫秒處理。
    pub fn from_ass(text: &str) -> Result<Self, SubtitleError> {
        let normalized = normalize_newlines(strip_bom(text));
        let mut in_events = false;
        let mut fields: Vec<String> = Vec::new();
        let mut cues = Vec::new();
        for line in normalized.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                in_events = trimmed.eq_ignore_ascii_case("[Events]");
                continue;
            }
            if !in_events {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("Format:") {
                fields = rest
                    .split(',')
                    .map(|field| field.trim().to_ascii_lowercase())
                    .collect();
                continue;
            }
            let Some(rest) = trimmed.strip_prefix("Dialogue:") else {
                continue;
            };
            if fields.is_empty() {
                return Err(SubtitleError::InvalidAss {
                    reason: "Dialogue 出現在 Format 之前".to_owned(),
                });
            }
            // Text 是最後一欄，可能含有逗號，所以限制切的段數。
            let values: Vec<&str> = rest.splitn(fields.len(), ',').collect();
            if values.len() < fields.len() {
                continue;
            }
            let field = |name: &str| {
                fields
                    .iter()
                    .position(|field| field == name)
                    .and_then(|index| values.get(index).copied())
            };
            let (Some(start), Some(end), Some(raw_text)) =
                (field("start"), field("end"), field("text"))
            else {
                return Err(SubtitleError::InvalidAss {
                    reason: "Format 缺少 Start、End 或 Text 欄位".to_owned(),
                });
            };
            let start = parse_timestamp(start)?;
            let end = parse_timestamp(end)?;
            if end < start {
                continue;
            }
            let text = clean_ass_text(raw_text);
            if text.is_empty() {
                continue;
            }
            cues.push(Cue { start, end, text });
        }
        if fields.is_empty() {
            return Err(SubtitleError::InvalidAss {
                reason: "缺少 [Events] 區塊或 Format 行".to_owned(),
            });
        }
        Ok(Self { cues })
    }
}

/// 去掉 ASS 覆寫碼並轉換 `\N`、`\n`、`\h`。
fn clean_ass_text(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut in_override = false;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '{' => in_override = true,
            '}' => in_override = false,
            _ if in_override => {}
            '\\' => match characters.peek() {
                Some('N') | Some('n') => {
                    characters.next();
                    output.push('\n');
                }
                Some('h') => {
                    characters.next();
                    output.push(' ');
                }
                _ => output.push(character),
            },
            _ => output.push(character),
        }
    }
    normalize_text(&output)
}

// ── 位元組解碼 ──────────────────────────────────────────────────

/// 把字幕位元組解成字串：UTF-8（可帶 BOM）、UTF-16 LE/BE（依 BOM），
/// 否則依序嘗試 Shift_JIS、GBK、Big5，最後以 Windows-1252 收尾。
///
/// 舊式編碼的順序對照原版 `parser.py`（shift_jis → gbk → gb2312 → big5 → latin1）。
pub fn decode_subtitle_bytes(bytes: &[u8]) -> Result<String, SubtitleError> {
    if let Some(rest) = bytes.strip_prefix(&[0xff, 0xfe]) {
        return decode_utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xfe, 0xff]) {
        return decode_utf16(rest, u16::from_be_bytes);
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    if let Ok(text) = std::str::from_utf8(bytes) {
        return Ok(text.to_owned());
    }
    for encoding in [encoding_rs::SHIFT_JIS, encoding_rs::GBK, encoding_rs::BIG5] {
        let (text, _, had_errors) = encoding.decode(bytes);
        if !had_errors {
            return Ok(text.into_owned());
        }
    }
    // Windows-1252 對任何位元組都能解，作為最後的後備。
    let (text, _, _) = encoding_rs::WINDOWS_1252.decode(bytes);
    Ok(text.into_owned())
}

/// 讀取本機字幕檔：自動判斷編碼與格式（SRT／VTT／ASS／SSA）。
pub fn load_subtitle_file(path: &Path) -> Result<SubtitleTrack, SubtitleError> {
    let bytes = std::fs::read(path).map_err(|error| SubtitleError::Io(error.to_string()))?;
    let text = decode_subtitle_bytes(&bytes)?;
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase());
    match extension.as_deref() {
        Some("ass" | "ssa") => SubtitleTrack::from_ass(&text),
        Some("vtt") => SubtitleTrack::from_vtt(&text),
        Some("srt") => SubtitleTrack::from_srt(&text),
        _ => {
            if text.trim_start().starts_with("WEBVTT") {
                SubtitleTrack::from_vtt(&text)
            } else if text.contains("[Events]") {
                SubtitleTrack::from_ass(&text)
            } else {
                SubtitleTrack::from_srt(&text)
            }
        }
    }
}

fn decode_utf16(bytes: &[u8], convert: fn([u8; 2]) -> u16) -> Result<String, SubtitleError> {
    if !bytes.len().is_multiple_of(2) {
        return Err(SubtitleError::UnsupportedEncoding);
    }
    let units = bytes.as_chunks::<2>().0.iter().map(|chunk| convert(*chunk));
    char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .map_err(|_| SubtitleError::UnsupportedEncoding)
}

// ── 去重、合併、切分、平移 ──────────────────────────────────────

impl SubtitleTrack {
    /// 去除重複 cue：文字完全相同且與前一個 cue 重疊或相接時，保留較早者並
    /// 延長結束時間。回傳移除的數量。
    ///
    /// 假設 cue 已依時間排序；未排序時只會比較相鄰項目。
    pub fn dedupe(&mut self) -> usize {
        let mut deduped: Vec<Cue> = Vec::with_capacity(self.cues.len());
        let mut removed = 0;
        for cue in std::mem::take(&mut self.cues) {
            if let Some(previous) = deduped.last_mut()
                && previous.text == cue.text
                && cue.start <= previous.end
            {
                previous.end = previous.end.max(cue.end);
                removed += 1;
                continue;
            }
            deduped.push(cue);
        }
        self.cues = deduped;
        removed
    }

    /// 合併過短的相鄰 cue。回傳合併次數。
    ///
    /// 兩個 cue 都必須落在允許的間隔內，合併後字數不超過上限，且至少其中
    /// 一個短於 `min_duration`。
    pub fn merge_short(&mut self, options: MergeOptions) -> usize {
        let mut merged: Vec<Cue> = Vec::with_capacity(self.cues.len());
        let mut merged_count = 0;
        for cue in std::mem::take(&mut self.cues) {
            if let Some(previous) = merged.last_mut() {
                let gap = cue.start.saturating_sub(previous.end);
                let combined_chars = previous.text.chars().count() + cue.text.chars().count();
                let should_merge = (previous.duration() < options.min_duration
                    || cue.duration() < options.min_duration)
                    && gap <= options.max_gap
                    && combined_chars <= options.max_chars;
                if should_merge {
                    previous.text = join_cue_text(&previous.text, &cue.text);
                    previous.end = previous.end.max(cue.end);
                    merged_count += 1;
                    continue;
                }
            }
            merged.push(cue);
        }
        self.cues = merged;
        merged_count
    }

    /// 切分過長或文字太多的 cue。回傳新增的 cue 數量。
    ///
    /// 時間依各段字數比例分配；文字優先切在換行、句末標點、逗號，其次空白，
    /// 都沒有才硬切。
    pub fn split_long(&mut self, options: SplitOptions) -> usize {
        let max_duration = to_millis(options.max_duration).max(1);
        let max_chars = options.max_chars.max(1);
        let mut result: Vec<Cue> = Vec::with_capacity(self.cues.len());
        let mut added = 0;
        for cue in std::mem::take(&mut self.cues) {
            let char_count = cue.text.chars().count();
            if char_count <= 1 {
                result.push(cue);
                continue;
            }
            let duration_ms = to_millis(cue.duration());
            let by_time = u128::from(duration_ms).div_ceil(u128::from(max_duration));
            let by_chars = (char_count as u128).div_ceil(max_chars as u128);
            let parts = by_time.max(by_chars).max(1).min(char_count as u128) as usize;
            if parts <= 1 {
                result.push(cue);
                continue;
            }
            let pieces = split_text(&cue.text, parts);
            if pieces.len() <= 1 {
                result.push(cue);
                continue;
            }
            added += pieces.len() - 1;
            let total_chars = pieces
                .iter()
                .map(|piece| piece.chars().count())
                .sum::<usize>()
                .max(1);
            let mut consumed_chars = 0usize;
            let mut consumed_ms = 0u64;
            for (piece_index, piece) in pieces.iter().enumerate() {
                let piece_chars = piece.chars().count();
                consumed_chars += piece_chars;
                let end_ms = if piece_index + 1 == pieces.len() {
                    duration_ms
                } else {
                    let proportional = u64::try_from(
                        u128::from(duration_ms) * consumed_chars as u128 / total_chars as u128,
                    )
                    .unwrap_or(duration_ms);
                    proportional
                        .max(consumed_ms.saturating_add(1))
                        .min(duration_ms)
                };
                result.push(Cue {
                    start: cue.start.saturating_add(Duration::from_millis(consumed_ms)),
                    end: cue.start.saturating_add(Duration::from_millis(end_ms)),
                    text: piece.clone(),
                });
                consumed_ms = end_ms;
            }
        }
        self.cues = result;
        added
    }

    /// 平移時間軸（毫秒，可為負）。任何 cue 會變成負值或溢位時，整個操作
    /// 失敗且不做任何修改。
    pub fn shift_ms(&mut self, offset_ms: i64) -> Result<(), SubtitleError> {
        let magnitude = Duration::from_millis(offset_ms.unsigned_abs());
        let forward = offset_ms >= 0;
        let mut shifted = Vec::with_capacity(self.cues.len());
        for (cue_index, cue) in self.cues.iter().enumerate() {
            let start =
                shift_time(cue.start, magnitude, forward).ok_or(SubtitleError::TimeOutOfRange {
                    cue_index,
                    offset_ms,
                })?;
            let end =
                shift_time(cue.end, magnitude, forward).ok_or(SubtitleError::TimeOutOfRange {
                    cue_index,
                    offset_ms,
                })?;
            shifted.push((start, end));
        }
        for (cue, (start, end)) in self.cues.iter_mut().zip(shifted) {
            cue.start = start;
            cue.end = end;
        }
        Ok(())
    }
}

/// 合併短 cue 的參數。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MergeOptions {
    /// 短於此長度的 cue 視為過短。
    pub min_duration: Duration,
    /// 合併時允許的最大間隔。
    pub max_gap: Duration,
    /// 合併後文字的最大字元數。
    pub max_chars: usize,
}

impl Default for MergeOptions {
    fn default() -> Self {
        Self {
            min_duration: Duration::from_millis(1_200),
            max_gap: Duration::from_millis(300),
            max_chars: 64,
        }
    }
}

/// 切分長 cue 的參數。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitOptions {
    /// 單一 cue 的最長時長。
    pub max_duration: Duration,
    /// 單一 cue 的最大字元數。
    pub max_chars: usize,
}

impl Default for SplitOptions {
    fn default() -> Self {
        Self {
            max_duration: Duration::from_millis(7_000),
            max_chars: 84,
        }
    }
}

fn shift_time(time: Duration, magnitude: Duration, forward: bool) -> Option<Duration> {
    if forward {
        time.checked_add(magnitude)
    } else {
        time.checked_sub(magnitude)
    }
}

fn join_cue_text(first: &str, second: &str) -> String {
    let first = first.trim_end();
    let second = second.trim_start();
    if first.is_empty() {
        return second.to_owned();
    }
    if second.is_empty() {
        return first.to_owned();
    }
    let Some(last) = first.chars().last() else {
        return second.to_owned();
    };
    let Some(first_character) = second.chars().next() else {
        return first.to_owned();
    };
    // 中日韓文字之間不加空格，其餘（英文、數字）加一個空格。
    if is_wide(last) || is_wide(first_character) {
        format!("{first}{second}")
    } else {
        format!("{first} {second}")
    }
}

fn is_wide(character: char) -> bool {
    matches!(
        character,
        '\u{3000}'..='\u{303f}'
            | '\u{3040}'..='\u{30ff}'
            | '\u{3400}'..='\u{9fff}'
            | '\u{ac00}'..='\u{d7af}'
            | '\u{f900}'..='\u{faff}'
            | '\u{ff00}'..='\u{ffef}'
    )
}

fn split_text(text: &str, parts: usize) -> Vec<String> {
    let characters: Vec<char> = text.chars().collect();
    if parts <= 1 || characters.len() <= 1 {
        return vec![text.to_owned()];
    }
    let mut pieces = Vec::with_capacity(parts);
    let mut start = 0usize;
    for part_index in 0..parts - 1 {
        let parts_left = parts - part_index - 1;
        let remaining = characters.len() - start;
        if remaining <= parts_left {
            break;
        }
        let target = remaining / (parts_left + 1);
        let limit = characters.len() - parts_left;
        let end = best_split(&characters, start, target, limit);
        if end <= start {
            break;
        }
        let piece = characters[start..end].iter().collect::<String>();
        let piece = piece.trim().to_owned();
        if !piece.is_empty() {
            pieces.push(piece);
        }
        start = end;
    }
    let tail = characters[start..].iter().collect::<String>();
    let tail = tail.trim().to_owned();
    if !tail.is_empty() {
        pieces.push(tail);
    }
    pieces
}

fn best_split(characters: &[char], start: usize, target: usize, limit: usize) -> usize {
    let desired = (start + target.max(1)).min(limit).max(start + 1);
    let priorities: [fn(char) -> bool; 3] = [
        |character| character == '\n' || matches!(character, '.' | '!' | '?' | '。' | '！' | '？'),
        |character| matches!(character, ',' | '、' | '，' | ';' | '；' | ':'),
        char::is_whitespace,
    ];
    for predicate in priorities {
        let mut best: Option<usize> = None;
        for end in (start + 1)..=limit {
            if !predicate(characters[end - 1]) {
                continue;
            }
            let distance = end.abs_diff(desired);
            if best.is_none_or(|best_end| distance < best_end.abs_diff(desired)) {
                best = Some(end);
            }
        }
        if let Some(end) = best {
            return end;
        }
    }
    desired
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn cue(start: u64, end: u64, text: &str) -> Cue {
        Cue::new(ms(start), ms(end), text)
    }

    fn make_track(cues: Vec<Cue>) -> SubtitleTrack {
        SubtitleTrack::from_cues(cues)
    }

    fn ok<T>(result: Result<T, SubtitleError>) -> T {
        match result {
            Ok(value) => value,
            Err(error) => panic!("測試預期成功，卻得到錯誤：{error}"),
        }
    }

    fn expect_err<T>(result: Result<T, SubtitleError>) -> SubtitleError {
        match result {
            Ok(_) => panic!("測試預期失敗，卻成功"),
            Err(error) => error,
        }
    }

    // ── SRT ──

    #[test]
    fn srt_parses_index_timestamps_and_multiline_text() {
        let source = "1\r\n00:00:01,500 --> 00:00:03,250\r\n<i>Hello</i>\r\nworld\r\n\r\n2\r\n00:00:04,000 --> 00:00:05,000\r\nSecond\r\n";
        let track = ok(SubtitleTrack::from_srt(source));
        assert_eq!(track.len(), 2);
        assert_eq!(track.cues[0], cue(1_500, 3_250, "Hello\nworld"));
        assert_eq!(track.cues[1], cue(4_000, 5_000, "Second"));
    }

    #[test]
    fn srt_accepts_missing_index() {
        let track = ok(SubtitleTrack::from_srt(
            "00:00:01,000 --> 00:00:02,000\n沒有序號\n",
        ));
        assert_eq!(track.cues[0], cue(1_000, 2_000, "沒有序號"));
    }

    #[test]
    fn srt_accepts_bom_and_all_line_endings() {
        let source = "\u{feff}1\r\n00:00:01,000 --> 00:00:02,000\r\n第一行\r第二行\r\n";
        let track = ok(SubtitleTrack::from_srt(source));
        assert_eq!(track.cues[0], cue(1_000, 2_000, "第一行\n第二行"));
    }

    #[test]
    fn srt_accepts_short_and_dot_timestamps() {
        let track = ok(SubtitleTrack::from_srt(
            "1\n00:00:01.250 --> 00:02.500\n短格式\n",
        ));
        assert_eq!(track.cues[0], cue(1_250, 2_500, "短格式"));
    }

    #[test]
    fn srt_ignores_trailing_position_settings() {
        let track = ok(SubtitleTrack::from_srt(
            "1\n00:00:01,000 --> 00:00:02,000 X1:100 X2:200\n定位\n",
        ));
        assert_eq!(track.cues[0].end, ms(2_000));
    }

    #[test]
    fn empty_srt_is_an_empty_track() {
        assert!(ok(SubtitleTrack::from_srt("")).is_empty());
        assert!(ok(SubtitleTrack::from_srt("\u{feff}\r\n")).is_empty());
    }

    #[test]
    fn srt_block_without_timing_is_an_error() {
        let error = expect_err(SubtitleTrack::from_srt("1\n沒有時間軸\n文字\n"));
        assert_eq!(error, SubtitleError::MissingTimingLine { block: 1 });
    }

    #[test]
    fn srt_rejects_end_before_start() {
        let error = expect_err(SubtitleTrack::from_srt(
            "1\n00:00:05,000 --> 00:00:02,000\n怪\n",
        ));
        assert_eq!(
            error,
            SubtitleError::EndBeforeStart {
                cue_index: 0,
                start_ms: 5_000,
                end_ms: 2_000,
            }
        );
    }

    #[test]
    fn srt_rejects_invalid_timestamp() {
        assert!(matches!(
            expect_err(SubtitleTrack::from_srt("1\n00:00:01,000 --> abc\nx\n")),
            SubtitleError::InvalidTimestamp { .. }
        ));
    }

    #[test]
    fn srt_round_trips() {
        let original = make_track(vec![
            cue(0, 1_000, "第一行\n第二行"),
            cue(1_500, 2_000, "Non-ASCII：日本語"),
        ]);
        let roundtrip = ok(SubtitleTrack::from_srt(&original.to_srt()));
        assert_eq!(roundtrip, original);
    }

    #[test]
    fn srt_serializes_bom_and_crlf() {
        let original = make_track(vec![cue(1_000, 2_000, "文字")]);
        let output = original.to_srt_with(WriteOptions {
            bom: true,
            crlf: true,
        });
        assert!(output.starts_with('\u{feff}'));
        assert!(output.contains("\r\n"));
        assert!(!output.replace("\r\n", "").contains('\n'));
        assert_eq!(ok(SubtitleTrack::from_srt(&output)), original);
    }

    #[test]
    fn srt_preserves_very_long_non_ascii_text() {
        let long = "長".repeat(20_000);
        let original = make_track(vec![cue(0, 1_000, &long)]);
        let roundtrip = ok(SubtitleTrack::from_srt(&original.to_srt()));
        assert_eq!(roundtrip.cues[0].text, long);
    }

    // ── WebVTT ──

    #[test]
    fn vtt_parses_header_metadata_notes_settings_and_identifiers() {
        let source = "WEBVTT - 測試\nKind: captions\nLanguage: ja\n\nNOTE 這是註解\n\nSTYLE\n::cue { color: red }\n\n00:00:01.000 --> 00:00:02.500 align:start position:0%\n<b>你好</b> &amp; 世界\n\ncue-id\n00:03.000 --> 00:04.000\n第二段\n";
        let track = ok(SubtitleTrack::from_vtt(source));
        assert_eq!(track.len(), 2);
        assert_eq!(track.cues[0], cue(1_000, 2_500, "你好 & 世界"));
        assert_eq!(track.cues[1], cue(3_000, 4_000, "第二段"));
    }

    #[test]
    fn vtt_accepts_mm_ss_timestamps() {
        let track = ok(SubtitleTrack::from_vtt(
            "WEBVTT\n\n00:01.250 --> 00:02.500\n短\n",
        ));
        assert_eq!(track.cues[0], cue(1_250, 2_500, "短"));
    }

    #[test]
    fn vtt_requires_header() {
        assert_eq!(
            expect_err(SubtitleTrack::from_vtt(
                "00:00:01.000 --> 00:00:02.000\nx\n"
            )),
            SubtitleError::MissingWebVttHeader
        );
        assert_eq!(
            expect_err(SubtitleTrack::from_vtt("")),
            SubtitleError::MissingWebVttHeader
        );
    }

    #[test]
    fn vtt_round_trips() {
        let original = make_track(vec![cue(1_000, 2_500, "Hello"), cue(3_000, 4_000, "再見")]);
        let roundtrip = ok(SubtitleTrack::from_vtt(&original.to_vtt()));
        assert_eq!(roundtrip, original);
    }

    #[test]
    fn vtt_serialization_escapes_timing_arrow() {
        let original = make_track(vec![cue(0, 1_000, "A --> B")]);
        let output = original.to_vtt();
        assert!(output.contains("A --&gt; B"));
        let roundtrip = ok(SubtitleTrack::from_vtt(&output));
        assert_eq!(roundtrip.cues[0].text, "A --> B");
    }

    #[test]
    fn vtt_without_blank_line_after_header() {
        let track = ok(SubtitleTrack::from_vtt(
            "WEBVTT\n00:00:01.000 --> 00:00:02.000\n沒有空行\n",
        ));
        assert_eq!(track.len(), 1);
    }

    // ── 文字正規化 ──

    #[test]
    fn normalize_text_strips_markup_and_decodes_entities() {
        let source =
            "<script>alert('x')</script><i>Hello</i><br>world &amp; &lt;tag&gt;{\\an8}line\\Nnext";
        assert_eq!(normalize_text(source), "Hello\nworld & <tag>line\nnext");
    }

    #[test]
    fn normalize_text_collapses_whitespace_and_blank_lines() {
        assert_eq!(normalize_text("  a\t\t b  \r\n\r\n  c  "), "a b\nc");
        assert_eq!(normalize_text("日本語のテスト"), "日本語のテスト");
    }

    #[test]
    fn normalize_text_keeps_non_ass_braces() {
        assert_eq!(normalize_text("{not ass}"), "{not ass}");
    }

    #[test]
    fn normalize_text_decodes_numeric_entities() {
        assert_eq!(normalize_text("&#65;&#x42;&unknown;&amp;"), "AB&unknown;&");
    }

    #[test]
    fn normalize_cue_matches_python_examples() {
        assert_eq!(normalize_cue("  「やめて　！！」\r\n"), "やめて");
        assert_eq!(normalize_cue("続けて……"), "続けて");
        assert_eq!(normalize_cue("ｷｽして。"), "キスして");
        assert_eq!(normalize_cue("大丈夫。"), "大丈夫");
        assert_eq!(normalize_cue("大丈夫？"), "大丈夫?");
        assert_eq!(normalize_cue("\"hello\""), "hello");
    }

    #[test]
    fn postprocess_taiwan_matches_python_examples() {
        assert_eq!(
            postprocess_taiwan("這個視頻在文件夾裏面。\n網絡軟件的質量很好。"),
            "這個影片在資料夾裡面。\n網路軟體的品質很好。"
        );
        assert_eq!(
            postprocess_taiwan("不要拿掉安全套 。攝像機正在錄像 ！"),
            "不要拿掉保險套。攝影機正在錄影！"
        );
        assert_eq!(
            postprocess_taiwan("第二天下午,我們會在海灘旅館 談一項新計畫。"),
            "第二天下午，我們會在海灘旅館談一項新計畫。"
        );
        assert_eq!(
            postprocess_taiwan("版本 2.5.34, build 12"),
            "版本 2.5.34, build 12"
        );
    }

    #[test]
    fn postprocess_english_matches_python_examples() {
        assert_eq!(
            postprocess_english("i'm going to check the equipment. i think it's ready."),
            "I'm going to check the equipment. I think it's ready."
        );
        assert_eq!(
            postprocess_english("\"please wait.\"\n(i will be right back.)"),
            "\"Please wait.\"\n(I will be right back.)"
        );
        assert_eq!(
            postprocess_english("eBay and iPhone are already correctly styled."),
            "eBay and iPhone are already correctly styled."
        );
        assert_eq!(
            postprocess_english("\"eBay is styled.\""),
            "\"eBay is styled.\""
        );
    }

    // ── 時間戳 ──

    #[test]
    fn timestamp_parsing_round_trips() {
        for value in [
            "00:00:00,000",
            "00:00:01,500",
            "01:02:03,004",
            "99:59:59,999",
        ] {
            let parsed = ok(parse_timestamp(value));
            assert_eq!(format_srt_timestamp(parsed), value);
        }
        assert_eq!(
            format_vtt_timestamp(ok(parse_timestamp("01:02.345"))),
            "00:01:02.345"
        );
    }

    #[test]
    fn timestamp_rejects_negative() {
        assert!(matches!(
            expect_err(parse_timestamp("-00:00:01,000")),
            SubtitleError::NegativeTimestamp { .. }
        ));
    }

    #[test]
    fn timestamp_rejects_overflow() {
        assert!(matches!(
            expect_err(parse_timestamp("18446744073709551615:00:00,000")),
            SubtitleError::TimestampOverflow { .. }
        ));
    }

    #[test]
    fn timestamp_rejects_malformed() {
        for value in [
            "",
            "abc",
            "00:00:01,",
            "1:2:3:4",
            "00:00:01.12.3",
            "00:00:0a",
        ] {
            assert!(
                matches!(
                    expect_err(parse_timestamp(value)),
                    SubtitleError::InvalidTimestamp { .. }
                ),
                "{value}"
            );
        }
    }

    #[test]
    fn timestamp_accepts_overflowing_components() {
        assert_eq!(ok(parse_timestamp("00:00:60,000")), ms(60_000));
        assert_eq!(ok(parse_timestamp("00:99:99,999")), ms(6_039_999));
    }

    // ── 驗證與時間軸 ──

    #[test]
    fn cue_overlap_is_half_open() {
        assert!(cue(0, 2_000, "a").overlaps(&cue(1_000, 3_000, "b")));
        assert!(!cue(0, 1_000, "a").overlaps(&cue(1_000, 2_000, "b")));
        assert!(!cue(1_000, 1_000, "a").overlaps(&cue(1_000, 1_000, "b")));
    }

    #[test]
    fn validate_reports_overlap() {
        let track = make_track(vec![cue(1_000, 2_000, "a"), cue(1_500, 2_500, "b")]);
        assert_eq!(
            expect_err(track.validate()),
            SubtitleError::OverlappingCues {
                cue_index: 1,
                previous_end_ms: 2_000,
                start_ms: 1_500,
            }
        );
    }

    #[test]
    fn validate_reports_end_before_start() {
        let track = make_track(vec![cue(2_000, 1_000, "bad")]);
        assert_eq!(
            expect_err(track.validate()),
            SubtitleError::EndBeforeStart {
                cue_index: 0,
                start_ms: 2_000,
                end_ms: 1_000,
            }
        );
    }

    #[test]
    fn validate_accepts_sorted_track() {
        let track = make_track(vec![cue(0, 1_000, "a"), cue(1_000, 2_000, "b")]);
        assert!(track.validate().is_ok());
        assert!(SubtitleTrack::new().validate().is_ok());
    }

    // ── 去重、合併、切分、平移 ──

    #[test]
    fn dedupe_merges_overlapping_duplicates() {
        let mut track = make_track(vec![
            cue(0, 1_000, "同じ"),
            cue(900, 2_000, "同じ"),
            cue(2_500, 3_000, "同じ"),
            cue(3_000, 4_000, "別"),
        ]);
        assert_eq!(track.dedupe(), 1);
        assert_eq!(
            track.cues,
            vec![
                cue(0, 2_000, "同じ"),
                cue(2_500, 3_000, "同じ"),
                cue(3_000, 4_000, "別"),
            ]
        );
    }

    #[test]
    fn merge_short_merges_japanese_without_space() {
        let mut track = make_track(vec![
            cue(0, 500, "こんにちは"),
            cue(600, 1_000, "世界"),
            cue(2_000, 2_500, "別"),
        ]);
        let merged = track.merge_short(MergeOptions {
            min_duration: ms(1_000),
            max_gap: ms(200),
            max_chars: 20,
        });
        assert_eq!(merged, 1);
        assert_eq!(
            track.cues,
            vec![cue(0, 1_000, "こんにちは世界"), cue(2_000, 2_500, "別")]
        );
    }

    #[test]
    fn merge_short_adds_space_between_english() {
        let mut track = make_track(vec![cue(0, 500, "Hello"), cue(600, 1_000, "world")]);
        let merged = track.merge_short(MergeOptions {
            min_duration: ms(1_000),
            max_gap: ms(200),
            max_chars: 20,
        });
        assert_eq!(merged, 1);
        assert_eq!(track.cues[0].text, "Hello world");
    }

    #[test]
    fn merge_short_respects_max_chars() {
        let mut track = make_track(vec![cue(0, 500, "abcde"), cue(600, 1_000, "fghij")]);
        let merged = track.merge_short(MergeOptions {
            min_duration: ms(1_000),
            max_gap: ms(200),
            max_chars: 8,
        });
        assert_eq!(merged, 0);
        assert_eq!(track.len(), 2);
    }

    #[test]
    fn split_long_splits_and_preserves_time_and_text() {
        let text = "第一句話。第二句話。第三句話。";
        let mut track = make_track(vec![cue(0, 10_000, text)]);
        let added = track.split_long(SplitOptions {
            max_duration: ms(3_000),
            max_chars: 100,
        });
        assert_eq!(added, 3);
        assert_eq!(track.len(), 4);
        assert_eq!(track.cues.first().map(|cue| cue.start), Some(ms(0)));
        assert_eq!(track.cues.last().map(|cue| cue.end), Some(ms(10_000)));
        assert!(track.validate().is_ok());
        let joined = track
            .cues
            .iter()
            .map(|cue| cue.text.as_str())
            .collect::<String>();
        assert_eq!(joined, text);
    }

    #[test]
    fn split_long_is_noop_for_short_cue() {
        let mut track = make_track(vec![cue(0, 1_000, "短")]);
        let before = track.clone();
        assert_eq!(track.split_long(SplitOptions::default()), 0);
        assert_eq!(track, before);
    }

    #[test]
    fn shift_moves_forward_and_backward() {
        let mut track = make_track(vec![cue(1_000, 2_000, "a")]);
        ok(track.shift_ms(500));
        assert_eq!(track.cues[0], cue(1_500, 2_500, "a"));
        ok(track.shift_ms(-1_500));
        assert_eq!(track.cues[0], cue(0, 1_000, "a"));
    }

    #[test]
    fn shift_failure_leaves_track_unchanged() {
        let mut track = make_track(vec![cue(1_000, 2_000, "a"), cue(100, 200, "b")]);
        let before = track.clone();
        assert_eq!(
            expect_err(track.shift_ms(-500)),
            SubtitleError::TimeOutOfRange {
                cue_index: 1,
                offset_ms: -500,
            }
        );
        assert_eq!(track, before);
    }

    #[test]
    fn sort_orders_by_start() {
        let mut track = make_track(vec![
            cue(2_000, 3_000, "b"),
            cue(0, 1_000, "a"),
            cue(1_000, 1_500, "c"),
        ]);
        track.sort();
        assert_eq!(
            track.cues,
            vec![
                cue(0, 1_000, "a"),
                cue(1_000, 1_500, "c"),
                cue(2_000, 3_000, "b"),
            ]
        );
    }

    // ── 語言與編碼 ──

    #[test]
    fn language_detection_by_script() {
        assert_eq!(Language::detect("これは日本語です"), Language::Japanese);
        assert_eq!(Language::detect("Hello world"), Language::English);
        assert_eq!(Language::detect("繁體中文"), Language::Chinese);
        assert_eq!(Language::detect("안녕하세요"), Language::Korean);
        assert_eq!(Language::detect("12345"), Language::Unknown);
        assert_eq!(Language::detect("ｶﾀｶﾅ"), Language::Japanese);
        assert_eq!(
            make_track(vec![cue(0, 1_000, "こんにちは")]).detect_language(),
            Language::Japanese
        );
    }

    #[test]
    fn language_from_tag() {
        assert_eq!(Language::from_tag("ja-JP"), Language::Japanese);
        assert_eq!(Language::from_tag("zh_Hant_TW"), Language::Chinese);
        assert_eq!(Language::from_tag("EN-us"), Language::English);
        assert_eq!(Language::from_tag("繁體中文"), Language::Chinese);
        assert_eq!(Language::from_tag("ko-KR"), Language::Korean);
        assert_eq!(Language::from_tag("fr"), Language::Unknown);
        assert_eq!(Language::Japanese.tag(), "ja");
        assert_eq!(Language::Unknown.tag(), "und");
    }

    #[test]
    fn decode_subtitle_bytes_handles_bom_and_utf16() {
        assert_eq!(ok(decode_subtitle_bytes("\u{feff}你好".as_bytes())), "你好");

        let utf16_le: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain("你好".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(ok(decode_subtitle_bytes(&utf16_le)), "你好");

        let utf16_be: Vec<u8> = [0xfe, 0xff]
            .into_iter()
            .chain("你好".encode_utf16().flat_map(u16::to_be_bytes))
            .collect();
        assert_eq!(ok(decode_subtitle_bytes(&utf16_be)), "你好");
    }

    #[test]
    fn decode_subtitle_bytes_falls_back_to_legacy_encodings() {
        // 非 UTF-8 的位元組不再失敗：最後有 Windows-1252 後備（對照原版 latin1）。
        let text = ok(decode_subtitle_bytes(&[0x80]));
        assert!(!text.is_empty());
        assert!(decode_subtitle_bytes(&[0x81, 0x82, 0x83]).is_ok());
        // Shift_JIS 優先嘗試，所以日文 Shift_JIS 能正確還原。
        let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode("日本語の字幕");
        assert_eq!(ok(decode_subtitle_bytes(&sjis)), "日本語の字幕");
        assert_eq!(
            expect_err(decode_subtitle_bytes(&[0xff, 0xfe, 0x41])),
            SubtitleError::UnsupportedEncoding
        );
        assert_eq!(
            expect_err(decode_subtitle_bytes(&[0xff, 0xfe, 0x00, 0xd8])),
            SubtitleError::UnsupportedEncoding
        );
    }

    #[test]
    fn parses_ass_dialogue_lines() {
        let ass = "[Script Info]\nTitle: 測試\n\n[Events]\n\
             Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
             Dialogue: 0,0:00:01.00,0:00:03.50,Default,,0,0,0,,{\\an8}Hello\\Nworld\n\
             Dialogue: 0,0:00:05.00,0:00:06.00,Default,,0,0,0,,Second, with comma\n\
             Comment: 0,0:00:07.00,0:00:08.00,Default,,0,0,0,,ignored\n";
        let track = SubtitleTrack::from_ass(ass).unwrap();
        assert_eq!(track.cues.len(), 2);
        assert_eq!(track.cues[0].text, "Hello\nworld");
        assert_eq!(track.cues[0].start, Duration::from_millis(1000));
        assert_eq!(track.cues[0].end, Duration::from_millis(3500));
        assert_eq!(track.cues[1].text, "Second, with comma");
    }

    #[test]
    fn rejects_ass_without_events() {
        assert!(matches!(
            SubtitleTrack::from_ass("[Script Info]\nTitle: x"),
            Err(SubtitleError::InvalidAss { .. })
        ));
    }

    #[test]
    fn loads_a_local_subtitle_file() {
        let path = std::env::temp_dir().join(format!("javdl-subtitle-{}.srt", std::process::id()));
        std::fs::write(&path, "1\n00:00:01,000 --> 00:00:02,000\n你好\n").unwrap();
        let track = load_subtitle_file(&path).unwrap();
        assert_eq!(track.cues.len(), 1);
        assert_eq!(track.cues[0].text, "你好");
        let _ = std::fs::remove_file(&path);
    }
}
