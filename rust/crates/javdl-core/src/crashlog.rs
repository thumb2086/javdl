//! 崩潰日誌：把 panic 訊息與回溯寫進檔案（對照原版 `crashlog.py`）。
//!
//! 只安裝一次；預設的 panic 輸出仍然保留。

use std::io::Write;
use std::path::PathBuf;
use std::sync::Once;
use std::time::{SystemTime, UNIX_EPOCH};

static INSTALL: Once = Once::new();

/// 安裝 panic hook：把訊息寫到執行檔旁的 `crash_log.txt`（不可寫時改寫到目前目錄）。
pub fn install() {
    INSTALL.call_once(|| {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let location = info
                .location()
                .map(|location| {
                    format!(
                        "{}:{}:{}",
                        location.file(),
                        location.line(),
                        location.column()
                    )
                })
                .unwrap_or_else(|| "<unknown>".to_owned());
            let thread = std::thread::current();
            let name = thread.name().unwrap_or("<unnamed>").to_owned();
            let message = payload_message(info.payload());
            let backtrace = std::backtrace::Backtrace::force_capture();
            if let Some(path) = writable_crash_log()
                && let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
            {
                let _ = writeln!(
                    file,
                    "[{}] thread '{name}' panicked at {location}: {message}",
                    timestamp()
                );
                let _ = writeln!(file, "{backtrace}");
            }
            default_hook(info);
        }));
    });
}

/// 崩潰日誌的位置：先試執行檔旁，再試目前目錄。
pub fn writable_crash_log() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(executable) = std::env::current_exe()
        && let Some(directory) = executable.parent()
    {
        candidates.push(directory.join("crash_log.txt"));
    }
    candidates.push(PathBuf::from("crash_log.txt"));
    candidates.into_iter().find(|path| {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .is_ok()
    })
}

/// panic 的訊息（`&str` 或 `String`）。
fn payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "<非文字訊息>".to_owned()
    }
}

/// 沒有日期函式庫，用 Unix 秒數（可讀秒即可對時）。
fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_payload_messages() {
        let text: &(dyn std::any::Any + Send) = &"boom";
        assert_eq!(payload_message(text), "boom");
        let owned: &(dyn std::any::Any + Send) = &String::from("壞了");
        assert_eq!(payload_message(owned), "壞了");
        let number: &(dyn std::any::Any + Send) = &42_u32;
        assert_eq!(payload_message(number), "<非文字訊息>");
    }
}
