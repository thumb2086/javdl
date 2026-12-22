//! ffmpeg 重新封裝。
//!
//! 對照 `_remux_to_mp4`：`-fflags +genpts -c copy -movflags +faststart
//! -avoid_negative_ts make_zero`。只 remux，不重編。

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// 找 ffmpeg：先看執行檔旁，再看 PATH。
pub fn locate_ffmpeg() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Ok(executable) = std::env::current_exe()
        && let Some(directory) = executable.parent()
    {
        let candidate = directory.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|directory| directory.join(name))
            .find(|candidate| candidate.is_file())
    })
}

/// 把合併後的 TS 重新封裝成可拖曳的 MP4。
///
/// 回傳 `Ok(true)` 代表 ffmpeg 成功且輸出非空；呼叫端失敗時應保留原始合併檔。
pub fn remux_to_mp4(ffmpeg: &Path, input: &Path, output: &Path) -> io::Result<bool> {
    let never = AtomicBool::new(false);
    remux_to_mp4_cancellable(ffmpeg, input, output, &never)
}

/// 與 [`remux_to_mp4`] 相同，但取消時會終止 ffmpeg 並刪除半成品。
pub fn remux_to_mp4_cancellable(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    cancel: &AtomicBool,
) -> io::Result<bool> {
    let mut command = remux_command(ffmpeg, input, output);
    let mut child = command.spawn()?;
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_file(output);
            return Err(io::Error::new(io::ErrorKind::Interrupted, "已取消轉檔"));
        }
        match child.try_wait()? {
            Some(status) => {
                return Ok(status.success()
                    && output
                        .metadata()
                        .map(|metadata| metadata.len() > 0)
                        .unwrap_or(false));
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// 建立 remux 的 ffmpeg 指令。
fn remux_command(ffmpeg: &Path, input: &Path, output: &Path) -> Command {
    let mut command = Command::new(ffmpeg);
    command
        .args([
            "-y",
            "-hide_banner",
            "-loglevel",
            "error",
            "-fflags",
            "+genpts",
            "-i",
        ])
        .arg(input)
        .args([
            "-c",
            "copy",
            "-movflags",
            "+faststart",
            "-avoid_negative_ts",
            "make_zero",
        ])
        .arg(output);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW：不要跳出主控台視窗。
        command.creation_flags(0x0800_0000);
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_directory(name: &str) -> PathBuf {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(name);
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn remuxes_when_ffmpeg_is_available() {
        let Some(ffmpeg) = locate_ffmpeg() else {
            return;
        };
        let directory = test_directory("media-remux");
        let input = directory.join("input.ts");
        let output = directory.join("output.mp4");

        // 用 ffmpeg 自己產生 1 秒的測試 TS。
        let generated = Command::new(&ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=1:size=128x72:rate=10",
                "-c:v",
                "mpeg2video",
                "-f",
                "mpegts",
            ])
            .arg(&input)
            .status()
            .unwrap();
        assert!(generated.success());

        assert!(remux_to_mp4(&ffmpeg, &input, &output).unwrap());
        assert!(output.metadata().unwrap().len() > 0);
    }
}
