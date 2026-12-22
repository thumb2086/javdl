//! 分段快取與合併。
//!
//! 對照：
//! - `_seg_savename`：index 檔名，不用 URL basename。
//! - `_reusable_ts`：續傳前只讀前 188 bytes 驗證。
//! - `_copy_cached_segment`：合併時逐段驗證。
//! - `_mergeMp4Chunks`：合併到 `.part` 後原子發佈。

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use javdl_hls::is_valid_ts_segment;

/// 單一分段最少要有的位元組數（一個 TS 封包）。
const TS_PACKET: usize = 188;

/// 一個下載工作的分段資料夾。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentStore {
    directory: PathBuf,
}

impl SegmentStore {
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// 分段檔名用**播放清單索引**，不是 URL basename。
    ///
    /// 原版註解：`seg.ts?n=1` 與 `seg.ts?n=2` 會撞名，第二段會被誤判已完成。
    /// 副檔名沿用原版的 `.mp4`（內容其實是 TS）。
    pub fn segment_path(&self, index: usize) -> PathBuf {
        self.directory.join(format!("{index:06}.mp4"))
    }

    fn partial_path(&self, index: usize) -> PathBuf {
        self.directory.join(format!("{index:06}.mp4.part"))
    }

    /// 建立資料夾。
    pub fn ensure_directory(&self) -> io::Result<()> {
        fs::create_dir_all(&self.directory)
    }

    /// 對照 `_reusable_ts`：檔案存在、至少一個 TS 封包、開頭是 0x47。
    ///
    /// 只讀前 188 bytes，不重讀整個影片。
    pub fn is_reusable(&self, index: usize) -> bool {
        let path = self.segment_path(index);
        let Ok(metadata) = fs::metadata(&path) else {
            return false;
        };
        if !metadata.is_file() || metadata.len() < TS_PACKET as u64 {
            return false;
        }
        let mut head = [0_u8; TS_PACKET];
        match File::open(&path).and_then(|mut file| file.read_exact(&mut head)) {
            Ok(()) => is_valid_ts_segment(&head),
            Err(_) => false,
        }
    }

    /// 先寫 `.part`，再原子替換；磁碟錯誤不會留下看似可續傳的半檔。
    pub fn write_segment(&self, index: usize, data: &[u8]) -> io::Result<()> {
        self.ensure_directory()?;
        let part = self.partial_path(index);
        let final_path = self.segment_path(index);
        {
            let mut file = BufWriter::new(File::create(&part)?);
            file.write_all(data)?;
            file.flush()?;
        }
        fs::rename(&part, &final_path)
    }

    /// 刪除已快取的分段（合併成功後）。
    pub fn remove_segments(&self, count: usize) {
        for index in 0..count {
            let _ = fs::remove_file(self.segment_path(index));
            let _ = fs::remove_file(self.partial_path(index));
        }
    }

    /// 依索引順序合併所有分段，逐段驗證，成功後才原子發佈到 `destination`。
    ///
    /// 對照 `_mergeMp4Chunks` 的前半段；ffmpeg 重新封裝是另一個步驟。
    pub fn merge(&self, count: usize, destination: &Path) -> io::Result<()> {
        let never = AtomicBool::new(false);
        self.merge_with_cancel(count, destination, &never)
    }

    /// 與 [`SegmentStore::merge`] 相同，但會檢查取消旗標並中止合併。
    pub fn merge_with_cancel(
        &self,
        count: usize,
        destination: &Path,
        cancel: &AtomicBool,
    ) -> io::Result<()> {
        let part = destination.with_extension(format!(
            "{}part",
            destination
                .extension()
                .map(|extension| format!("{}.", extension.to_string_lossy()))
                .unwrap_or_default()
        ));
        if let Some(parent) = part.parent() {
            fs::create_dir_all(parent)?;
        }
        let interrupted = || io::Error::new(io::ErrorKind::Interrupted, "已取消合併");
        {
            let mut output = BufWriter::new(File::create(&part)?);
            for index in 0..count {
                if cancel.load(Ordering::Relaxed) {
                    drop(output);
                    let _ = fs::remove_file(&part);
                    return Err(interrupted());
                }
                let path = self.segment_path(index);
                let mut input = BufReader::new(File::open(&path)?);
                let mut block = vec![0_u8; 1024 * 1024];
                let read = input.read(&mut block)?;
                if !is_valid_ts_segment(&block[..read]) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("分段 {index} 不是有效的 TS"),
                    ));
                }
                output.write_all(&block[..read])?;
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        drop(output);
                        let _ = fs::remove_file(&part);
                        return Err(interrupted());
                    }
                    let read = input.read(&mut block)?;
                    if read == 0 {
                        break;
                    }
                    output.write_all(&block[..read])?;
                }
            }
            output.flush()?;
        }
        fs::rename(&part, destination)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 測試用資料夾放在 workspace 的 target 底下，不碰系統暫存目錄。
    fn test_directory(name: &str) -> PathBuf {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(name);
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn writes_and_reuses_valid_segments() {
        let store = SegmentStore::new(test_directory("store-reuse"));
        let data = vec![0x47_u8; 188 * 2];
        store.write_segment(3, &data).unwrap();

        assert_eq!(store.segment_path(3).file_name().unwrap(), "000003.mp4");
        assert!(store.is_reusable(3));
        assert!(!store.is_reusable(4));

        store.write_segment(4, &[0_u8; 188]).unwrap();
        assert!(!store.is_reusable(4), "開頭不是 0x47 必須視為不可續傳");
    }

    #[test]
    fn merge_concatenates_in_index_order_and_validates() {
        let store = SegmentStore::new(test_directory("store-merge"));
        let mut first = vec![0x47_u8; 188];
        first[1] = 1;
        let mut second = vec![0x47_u8; 188];
        second[1] = 2;
        store.write_segment(0, &first).unwrap();
        store.write_segment(1, &second).unwrap();

        let output = store.directory().join("out.ts");
        store.merge(2, &output).unwrap();
        let merged = fs::read(&output).unwrap();
        assert_eq!(merged.len(), 376);
        assert_eq!(merged[0], 0x47);
        assert_eq!(merged[1], 1);
        assert_eq!(merged[188], 0x47);
        assert_eq!(merged[189], 2);
    }

    #[test]
    fn merge_fails_on_invalid_segment() {
        let store = SegmentStore::new(test_directory("store-merge-invalid"));
        store.write_segment(0, &[0_u8; 188]).unwrap();
        let output = store.directory().join("out.ts");
        assert!(store.merge(1, &output).is_err());
        assert!(!output.exists(), "失敗時不能發佈成品");
    }

    #[test]
    fn removes_cached_segments() {
        let store = SegmentStore::new(test_directory("store-remove"));
        store.write_segment(0, &[0x47_u8; 188]).unwrap();
        store.write_segment(1, &[0x47_u8; 188]).unwrap();
        store.remove_segments(2);
        assert!(!store.segment_path(0).exists());
        assert!(!store.segment_path(1).exists());
    }
}
