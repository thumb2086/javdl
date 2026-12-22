# 字幕引擎 Rust 綁定研究

日期：2026-12-21
目標平台：`x86_64-pc-windows-msvc`（ADR-007）
對照上游：`upstream/UAV-Downloader`（字幕流程）與 `upstream/FetchJAV_Public`（線上字幕來源）

本文件只查一手來源：docs.rs／crates.io 的 crate 官方文件、專案上游 repo 與官方文件站
（k2-fsa、ggml-org、OpenNMT、Microsoft ONNX Runtime、OpenCC、Hugging Face 模型卡）。
本機 `upstream/` 內的既有 Python 實作只當作「目前行為」的證據，不當作外部宣稱。

---

## 摘要（先看這張表）

| 能力 | 建議 | 版本 | 一句話理由 |
|---|---|---|---|
| 日語 ASR（主路徑） | `sherpa-onnx` | 2.0.4 | k2-fsa 官方 Rust API；Windows x64 有預編譯；ReazonSpeech K2 v2 是 transducer；同一個 crate 還內建 Silero VAD |
| ASR（備援／高精度） | `whisper-rs` | 0.16.0 | whisper.cpp 的 Rust 綁定；可吃既有 q5 ggml 模型；可選 CUDA／Vulkan |
| 翻譯 | `ct2rs`（開 `sentencepiece`） | 0.12.0 | CTranslate2 官方模型格式；原生支援 Marian-MT／OPUS-MT；直接讀 `source.spm`／`target.spm` |
| 通用 ONNX 備援 | `ort` | 2.0.0-rc.15 | ONNX Runtime 1.31 的安全封裝；有 CUDA／DirectML feature |
| VAD | `sherpa-onnx` 內建，或 `whisper-rs` 內建 | 同上 | 已經有推論後端時不要再多養一個 VAD runtime |
| OpenCC | `ferrous-opencc` | 0.4.0 | 純 Rust、內建 `S2twp` 等標準字典、MSVC 不需編 C++ |
| 音訊抽取 | `ffmpeg-sidecar` | 2.7.1 | 包裝專案既有的 ffmpeg；Windows 會自動不跳 console 視窗 |
| 線上字幕 HTTP | `reqwest` ＋ `serde_json`（＋ `flate2` 或 reqwest 的 `gzip`） | 0.13.5 | OpenSubtitles 本質是 HTTP＋JSON；沒有成熟且維護中的專用 SDK |

---

## 0. 上游流程（先固定「等價」的基準）

上游的預設管線（`upstream/UAV-Downloader/docs/ai-subtitles.md`）：

1. 從 MP4 抽音訊。
2. Silero VAD 當語音閘門，保留原時間軸。
3. 日語 ASR：預設 ReazonSpeech K2 v2（sherpa-onnx），可選 whisper.cpp 的
   large-v3-turbo q5／small q5／base q5。
4. 翻譯：FuguMT（ja→en）→ OPUS-MT（en→zh）→ OpenCC（繁化）。
5. 輸出 `.ja.srt`、`.en.srt`、`.zh-TW.srt`。

來源：<https://github.com/…>（本機檔案 `upstream/UAV-Downloader/docs/ai-subtitles.md`）

實際使用的模型與版本（本機證據）：

- ReazonSpeech pack：sherpa-onnx `v1.13.4`、Windows x64 shared，
  模型是 `encoder-epoch-99-avg-1.int8.onnx`（154.7 MB）、
  `decoder-epoch-99-avg-1.onnx`（11.8 MB）、`joiner-epoch-99-avg-1.int8.onnx`（2.7 MB）
  加 `tokens.txt`。來源：`upstream/UAV-Downloader/scripts/build_reazonspeech_asr_pack.py`
- 翻譯 pack：CTranslate2 `4.8.1`、`int8`，模型檔含 `model.bin`、`config.json`、
  `shared_vocabulary.json`、`source.spm`、`target.spm`（FuguMT 另有 `vocab.json`）。
  來源：`upstream/UAV-Downloader/scripts/build_local_translation_pack.py`
- 繁化設定是 `OpenCC('s2twp')`。來源：`upstream/UAV-Downloader/src/uav_downloader/subtitles/engine.py`
  （第 3864–3865 行）

這代表 Rust 版不需要重新選模型；第一目標是「用 Rust 綁定載入同一批模型檔」。

---

## 1. ASR

### 1.1 現況：`sherpa-rs` 已不是官方，且已封存

- `sherpa-rs` 是 thewh1teagle 的**第三方**綁定，不是 k2-fsa 官方專案；
  GitHub 上已標示 **Public archive**，並註明「Deprecated」。
  來源：<https://github.com/thewh1teagle/sherpa-rs>
- 它的 README 明確寫：上游 sherpa-onnx 現在提供官方 Rust API，請改用
  <https://docs.rs/sherpa-onnx>。
  來源：<https://github.com/thewh1teagle/sherpa-rs>
- k2-fsa 官方 Rust API 位於 sherpa-onnx repo 的 `sherpa-onnx/rust`，發佈為
  `sherpa-onnx` crate。來源：<https://k2-fsa.github.io/sherpa/onnx/rust-api/index.html>、
  <https://docs.rs/sherpa-onnx/latest/sherpa_onnx/>

結論：新專案不要再加 `sherpa-rs`；用 `sherpa-onnx`。

### 1.2 `sherpa-onnx`（k2-fsa 官方）

- docs.rs 上的版本是 **2.0.4**，描述為「Safe Rust bindings for the public sherpa-onnx
  inference APIs」，提供 `OfflineRecognizer`、`OnlineRecognizer`、`VoiceActivityDetector`、
  `OfflineTts`、喇叭嵌入／分段、標點、降噪、音訊標記與 WAV I/O。
  來源：<https://docs.rs/sherpa-onnx/latest/sherpa_onnx/>
- **Windows MSVC 支援**：crate 文件列出 Windows x64 的預編譯 `-lib` archive，
  靜態版檔名是 `sherpa-onnx-v2.0.4-win-x64-static-MT-Release-lib.tar.bz2`，
  共用版是 `sherpa-onnx-v2.0.4-win-x64-shared-MT-Release-lib.tar.bz2`；
  預設 `static`，可用 `shared` feature 切換。
  來源：<https://docs.rs/sherpa-onnx/latest/sherpa_onnx/>（Setup 段）
- 建置時若 `SHERPA_ONNX_LIB_DIR` 未設定，build script 會從 GitHub releases 下載對應 archive；
  也可以設 `SHERPA_ONNX_ARCHIVE_DIR` 使用已下載的檔案，或 `SHERPA_ONNX_LIB_DIR` 指向自己的 lib。
  來源：<https://k2-fsa.github.io/sherpa/onnx/rust-api/advanced-install.html>
- 共用模式在 Windows 會自動把必要 DLL 複製到 Cargo 產物旁邊。
  來源：<https://k2-fsa.github.io/sherpa/onnx/rust-api/advanced-install.html>
- 上游本身支援 Windows x64，且把 Rust 列為支援語言。
  來源：<https://github.com/k2-fsa/sherpa-onnx>（Supported platforms／languages）

**模型格式相容性**

- sherpa-onnx 吃 ONNX。ReazonSpeech K2 v2 是 RNN-T／Zipformer transducer，
  Rust API 的 `OfflineTransducerModelConfig` 欄位正好是 `encoder`、`decoder`、`joiner`。
  來源：<https://docs.rs/sherpa-onnx/latest/sherpa_onnx/struct.OfflineTransducerModelConfig.html>
- 同一份 `OfflineModelConfig` 還要給 `tokens`（上游 pack 的 `tokens.txt`）。
  範例可見 <https://docs.rs/sherpa-onnx/latest/sherpa_onnx/>。
- ReazonSpeech K2 v2 模型卡：character-based RNN-T、Zipformer、159.34M 參數、
  Apache-2.0，且**一條音訊最多約 30 秒**。
  來源：<https://huggingface.co/reazon-research/reazonspeech-k2-v2>
- sherpa-onnx 自己也有日語 ReazonSpeech 模型（Zipformer），代表這條模型家族本來就被支援。
  來源：<https://github.com/k2-fsa/sherpa-onnx>（`sherpa-onnx-zipformer-ja-reazonspeech-2024-08-01`）、
  <https://k2-fsa.github.io/sherpa/onnx/pretrained_models/index.html>

**CPU／CUDA**

- Rust crate 2.0.4 的 feature 只有 `default`、`static`、`shared`，**沒有 CUDA feature**。
  來源：<https://docs.rs/crate/sherpa-onnx/latest/features>
- 預設下載的是 CPU 預編譯 archive（檔名沒有 cuda 字樣）。
  來源：<https://docs.rs/sherpa-onnx/latest/sherpa_onnx/>（Setup 段）
- 若要自建 CUDA 版，理論上可自行編譯 sherpa-onnx 並用 `SHERPA_ONNX_LIB_DIR` 指向它；
  crate 文件只保證這個覆寫機制存在，**沒有保證 CUDA 後端**。這是推論，需實測。
  來源：<https://k2-fsa.github.io/sherpa/onnx/rust-api/advanced-install.html>
- 上游預設本來就強調 ReazonSpeech 是「一般 CPU 即可、不需要獨顯」。
  來源：`upstream/UAV-Downloader/docs/ai-subtitles.md`

### 1.3 `whisper-rs`

- docs.rs 上是 **0.16.0**，是 whisper.cpp 的 Rust 綁定。
  來源：<https://docs.rs/whisper-rs/latest/whisper_rs/>
- GitHub repo 已封存並遷移到 Codeberg；作者說 `whisper-rs` 在
  <https://codeberg.org/tazz4843/whisper-rs> 仍持續維護。
  來源：<https://github.com/tazz4843/whisper-rs>
- **模型格式**：whisper.cpp 專用的 ggml `.bin`（內含權重、mel filter、詞表），
  可用 `quantize` 產生 q5_0 等量化版；**不是 ONNX，也不是 GGUF**。
  來源：<https://github.com/ggml-org/whisper.cpp>（`ggml` format、Quantization 段）
- **Windows MSVC**：whisper.cpp 官方支援 Windows 的 MSVC 與 MinGW。
  來源：<https://github.com/ggml-org/whisper.cpp>（Supported platforms）
  但 `whisper-rs` 的 BUILDING.md 主要寫 MSYS2 流程，MSVC 只寫
  「It has been reported that it is also possible…」，且需要 Visual Studio C++、
  CMake、LLVM(clang)。
  來源：<https://raw.githubusercontent.com/tazz4843/whisper-rs/master/BUILDING.md>
- bindgen 失敗時可設 `WHISPER_DONT_GENERATE_BINDINGS=1` 跳過產生綁定。
  來源：<https://github.com/tazz4843/whisper-rs>（Troubleshooting）
- **CPU／CUDA**：feature 有 `cuda`、`vulkan`、`openblas`、`metal`、`hipblas`
  （hipBLAS 只限 Linux）。來源：<https://github.com/tazz4843/whisper-rs>（Feature flags）
  whisper.cpp 的 CUDA 建置是 `-DGGML_CUDA=1`。
  來源：<https://github.com/ggml-org/whisper.cpp>（NVIDIA GPU support）
- **記憶體**：whisper.cpp README 的實測表：base 約 388 MB、small 約 852 MB、
  large 約 3.9 GB。來源：<https://github.com/ggml-org/whisper.cpp>（Memory usage）

### 1.4 哪個最適合

對本專案：**`sherpa-onnx` 為主，`whisper-rs` 為備援。**

理由：

1. 上游預設就是 ReazonSpeech＋sherpa-onnx，模型授權是 Apache-2.0，且 CPU 即可。
   來源：<https://huggingface.co/reazon-research/reazonspeech-k2-v2>、
   `upstream/UAV-Downloader/docs/ai-subtitles.md`
2. `sherpa-onnx` 是 k2-fsa 官方維護，不是第三方的 `sherpa-rs`。
   來源：<https://docs.rs/sherpa-onnx/latest/sherpa_onnx/>
3. 同一個 crate 還有 VAD、標點，可少一個推論後端。
   來源：<https://docs.rs/sherpa-onnx/latest/sherpa_onnx/>
4. whisper-rs 的價值是「使用者已經有 whisper 模型」或需要更高精度的多語模型；
   它的 Windows MSVC 建置比 sherpa 麻煩，且模型大很多。
   來源：<https://raw.githubusercontent.com/tazz4843/whisper-rs/master/BUILDING.md>、
   <https://github.com/ggml-org/whisper.cpp>（Memory usage）

---

## 2. 翻譯（FuguMT ja→en、OPUS-MT en→zh）

### 2.1 模型是什麼

- FuguMT 是 **Marian-NMT**，Hugging Face 上使用 transformers＋sentencepiece。
  來源：<https://huggingface.co/staka/fugumt-ja-en>
- OPUS-MT en-zh 是 transformer，前處理為 normalization＋SentencePiece（spm32k）。
  來源：<https://huggingface.co/Helsinki-NLP/opus-mt-en-zh>

### 2.2 `ct2rs`（CTranslate2 綁定）可用

- docs.rs 上是 **0.12.0**，提供 `Translator`、`Generator`、`Whisper` 與 tokenizer 整合。
  來源：<https://docs.rs/ct2rs/latest/ct2rs/>
- 已測試支援的模型包含 **Marian-MT**、NLLB、T5、Whisper 等。
  來源：<https://docs.rs/ct2rs/latest/ct2rs/>（Supported Models）
- CTranslate2 官方文件也有 Marian 與 OPUS-MT 轉換指南。
  來源：<https://opennmt.net/CTranslate2/guides/marian.html>、
  <https://opennmt.net/CTranslate2/guides/opus_mt.html>
- **Windows**：建置需要 CMake 與 C++ 編譯器；README 明確說 Windows 上可能需要
  `RUSTFLAGS=-C target-feature=+crt-static`。
  來源：<https://github.com/jkawamoto/ctranslate2-rs>（Additional notes for Windows）
- CTranslate2 的 Python wheel 官方支援 Windows x86-64；GPU 需 CUDA 12.x，
  卷積層（例如語音辨識）另需 cuDNN 8。
  來源：<https://opennmt.net/CTranslate2/installation.html>

### 2.3 `ort`（ONNX Runtime）是否更適合

- docs.rs 上是 **2.0.0-rc.15**，封裝 ONNX Runtime 1.31；feature 有 `cuda`、
  `directml`、`download-binaries`、`copy-dylibs`、`load-dynamic` 等。
  來源：<https://docs.rs/crate/ort/latest/features>、<https://docs.rs/ort/latest/ort/>
- ONNX Runtime 官方支援 Windows，並有 DirectML（Windows）與 CUDA execution provider。
  來源：<https://onnxruntime.ai/docs/execution-providers/>

**判斷：對「直接重用上游 FuguMT／OPUS-MT int8 CT2 模型」而言，`ct2rs` 明顯更適合。**
`ort` 只提供算子與 session，seq2seq 的 encoder／decoder、beam search、KV cache、
目標端 tokenizer 都要自己寫；而且還得先把 Marian 模型匯出成 ONNX。
`ct2rs` 的 `Translator` 已經把這些包好，並且直接支援 CT2 的模型目錄。
來源：<https://docs.rs/ct2rs/latest/ct2rs/>、<https://docs.rs/ort/latest/ort/>

`ort` 的合理用途：如果決定「VAD、翻譯、自訂模型全部用同一個 ONNX Runtime」，
或要跑不是 CT2 格式的 ONNX 模型。它不是拿來省事跑 CT2 模型的。

### 2.4 Tokenizer：`sentencepiece` 還是 `tokenizers`

- `sentencepiece` 0.14.0：直接讀 `.model`，但它是 C++ sentencepiece 的綁定，
  feature 有 `static`／`system`，需要 CMake／C++ 工具鏈。
  來源：<https://docs.rs/sentencepiece/latest/sentencepiece/>、
  <https://crates.io/crates/sentencepiece>
- `tokenizers` 1.0.0：支援 Unigram 模型，但 API 是讀 `tokenizer.json`
  （`from_file`／`from_json_file`），文件沒有提供直接讀 `.spm` 的介面。
  來源：<https://docs.rs/tokenizers/latest/tokenizers/>
- `spm_precompiled` 0.1.4：只解析 SentencePiece 的 `precompiled_charsmap`（normalizer），
  不是完整 tokenizer。
  來源：<https://docs.rs/spm_precompiled/latest/spm_precompiled/>
- `ct2rs` 的 `sentencepiece` tokenizer 正好是為這個情境設計：
  `Tokenizer::new(dir)` 讀取目錄中的 `source.spm` 與 `target.spm`，
  `from_file(src, target)` 可分開指定。
  來源：<https://docs.rs/ct2rs/latest/ct2rs/tokenizers/sentencepiece/struct.Tokenizer.html>

建議：用 `ct2rs` 的 `sentencepiece` feature 直接讀 `.spm`。
若之後改用 `ort`，再考慮把 `.spm` 離線轉成 `tokenizer.json` 給 `tokenizers`，
或自行接 `spm_precompiled`＋Unigram。

---

## 3. VAD（Silero）

上游用的是 whisper.cpp 內建的 VAD，模型是 `ggml-silero-v6.2.0.bin`
（來自 `ggml-org/whisper-vad`）。來源：`upstream/UAV-Downloader/src/uav_downloader/subtitles/engine.py`
（`VAD_MODEL_NAME`）、<https://github.com/ggml-org/whisper.cpp>（Voice Activity Detection）

Rust 的做法有三類：

| 做法 | 模型格式 | 何時用 | 來源 |
|---|---|---|---|
| `whisper-rs` 的 `WhisperVadContext` | ggml `.bin` | 已經用 whisper-rs 跑 ASR 時，直接沿用同一個模型 | <https://docs.rs/whisper-rs/latest/whisper_rs/struct.WhisperVadContext.html> |
| `sherpa-onnx` 的 `VoiceActivityDetector` | ONNX | 已經用 sherpa-onnx 跑 ASR 時，用 `VadModelConfig { silero_vad: SileroVadModelConfig { model, threshold, min_silence_duration, min_speech_duration, window_size, max_speech_duration }, sample_rate, num_threads, provider, debug }` | <https://docs.rs/sherpa-onnx/latest/sherpa_onnx/struct.VoiceActivityDetector.html>、<https://docs.rs/sherpa-onnx/latest/sherpa_onnx/struct.VadModelConfig.html>、<https://docs.rs/sherpa-onnx/latest/sherpa_onnx/struct.SileroVadModelConfig.html> |
| 獨立 crate：`silero-vad-rust` 6.2.2／`silero-vad-crs` 0.4.0 | ONNX／C 模型 | 不想拉 sherpa 或 whisper 時 | <https://docs.rs/silero-vad-rust/latest/silero_vad_rust/>、<https://docs.rs/silero-vad-crs/latest/silero_vad_crs/> |

- `silero-vad-rust` 6.2.2：內附 ONNX 模型，透過 ONNX Runtime 執行，可選 GPU provider。
  來源：<https://docs.rs/silero-vad-rust/latest/silero_vad_rust/>
- `silero-vad-crs` 0.4.0：build.rs 編譯內附 C 實作，執行期不需要額外 DLL，支援 SIMD。
  來源：<https://docs.rs/silero-vad-crs/latest/silero_vad_crs/>
- 16 kHz 下每次餵 512 samples 是這些實作的常規視窗。
  來源：<https://docs.rs/silero-vad-rust/latest/silero_vad_rust/>（streaming 範例用 512）

建議：

- 若 ASR 用 sherpa-onnx → 用 sherpa 的 VAD，少一個 runtime。
- 若 ASR 用 whisper-rs → 用 `WhisperVadContext`，可直接讀上游同一個 ggml Silero 模型。
- **不要混用**：ggml `.bin` 不能丟給 sherpa 的 ONNX VAD，反之亦然。

---

## 4. OpenCC（繁簡／台灣正體轉換）

- 上游用 `s2twp`（簡體 → 台灣正體，含台灣詞彙）。
  來源：`upstream/UAV-Downloader/src/uav_downloader/subtitles/engine.py`（第 3864–3865 行）、
  OpenCC 官方設定說明 <https://github.com/BYVoid/OpenCC>
- OpenCC 官方支援 Windows：有 MSVC CI、Windows x64 portable 發行檔、WinGet 套件。
  來源：<https://github.com/BYVoid/OpenCC>
- `opencc-rust` 2.0.2：是 OpenCC C++ 的綁定，必須先編譯／連結 OpenCC 本體，
  需設 `OPENCC_LIB_DIRS`、`OPENCC_LIBS`、`OPENCC_INCLUDE_DIRS` 等；
  `static-dictionaries` feature 只嵌入字典檔，仍然需要 OpenCC 程式庫。
  來源：<https://docs.rs/opencc-rust/latest/opencc_rust/>
- `ferrous-opencc` 0.4.0：**純 Rust**，沒有 C++ 依賴，內建標準字典，
  `BuiltinConfig` 包含 `S2twp`、`S2tw`、`S2t`、`Tw2sp` 等，也有 `Jp2t`／`T2jp`。
  來源：<https://docs.rs/ferrous-opencc/latest/ferrous_opencc/>、
  <https://docs.rs/ferrous-opencc/latest/ferrous_opencc/config/enum.BuiltinConfig.html>、
  <https://github.com/apoint123/ferrous-opencc>
- 其他純 Rust 選項（crates.io 上有）：`opencc-fmmseg`、`opencc-jieba-rs`、`zhhz`、`zhconv`。
  來源：<https://crates.io/search?q=opencc>

建議：Windows MSVC 優先 `ferrous-opencc` 的 `S2twp`。它是重新實作，
上線前要用一段真實字幕語料與 OpenCC C++ `s2twp` 做輸出差異比對。

---

## 5. 音訊抽取（ffmpeg）

- `ffmpeg-sidecar` 2.7.1 是包裝一個「獨立的 FFmpeg 執行檔」，不是內嵌 FFmpeg。
  來源：<https://docs.rs/ffmpeg-sidecar/latest/ffmpeg_sidecar/>
- `FfmpegCommand` 提供 `input`、`output`、`arg`／`args`、`no_video`（`-vn`）、
  `codec_audio`（`-c:a`）、`spawn`、`iter` 等介面。
  來源：<https://docs.rs/ffmpeg-sidecar/latest/ffmpeg_sidecar/command/struct.FfmpegCommand.html>
- Windows 上建構時會自動呼叫 `create_no_window()`，從 GUI 啟動不會跳 console。
  來源：<https://docs.rs/ffmpeg-sidecar/latest/ffmpeg_sidecar/command/struct.FfmpegCommand.html>
- `download` 模組可以自動下載 FFmpeg，但若要隨 App 散佈，應自行管理版本與授權。
  來源：<https://docs.rs/ffmpeg-sidecar/latest/ffmpeg_sidecar/download/>
- 本專案上游本來就有自己的 ffmpeg 打包流程（`upstream/UAV-Downloader/packaging/ffmpeg/`），
  所以應該用 `FfmpegCommand::new_with_path(自己的 ffmpeg.exe)`，不要另外下載一份。

建議指令（16 kHz、單聲道、16-bit PCM，Whisper 與 sherpa 都吃）：

```text
ffmpeg -hide_banner -nostdin -y -i <input> -vn -ac 1 -ar 16000 -c:a pcm_s16le <out.wav>
```

FFmpeg 參數意義：`-vn` 不要視訊、`-ac` 聲道數、`-ar` 取樣率、`-c:a` 音訊編碼器。
來源：<https://ffmpeg.org/ffmpeg.html>

Rust 草稿：

```rust
let mut child = FfmpegCommand::new_with_path(&ffmpeg_exe)
    .hide_banner()
    .arg("-nostdin")
    .overwrite()
    .input(input_path)
    .no_video()
    .codec_audio("pcm_s16le")
    .args(["-ar", "16000", "-ac", "1"])
    .output(wav_path)
    .spawn()?;

for event in child.iter()? {
    // 收集 Log／Progress，遇到 FfmpegEvent::Log(LogLevel::Error, msg) 就回報
}
```

`whisper-rs` 需要 f32 PCM，可用 `convert_integer_to_float_audio` 把 16-bit 轉 f32；
`sherpa-onnx` 則有 `Wave::read` 可直接讀 WAV。
來源：<https://docs.rs/whisper-rs/latest/whisper_rs/>、
<https://docs.rs/sherpa-onnx/latest/sherpa_onnx/>

---

## 6. 線上字幕庫（OpenSubtitles 等）的 Rust HTTP client

### 6.1 上游現在的實際行為

`upstream/FetchJAV_Public/subtitle/providers/opensubtitles.py`：

- 端點是舊版 REST：`https://rest.opensubtitles.org/search/query-<urlencoded>`
- 標頭：`User-Agent: TemporaryUserAgent v1.0`、`Accept: application/json`
- 解析 JSON 陣列欄位：`SubFileName`、`SubLanguageID`／`ISO639`、
  `SubDownloadLink`／`ZipDownloadLink`、`SubtitlesLink`
- 下載後若內容開頭是 gzip magic（`1f 8b`）就解壓

`podnapisi.py` 則是抓 HTML 搜尋頁再解析連結，下載 ZIP。

### 6.2 官方 API 與 Rust 客戶端

- OpenSubtitles 官方 REST API 文件入口：
  <https://opensubtitles.stoplight.io/docs/opensubtitles-api/>
  （本次環境的 Stoplight 頁面是 JS 動態內容，抓不到內文；`api.opensubtitles.com`
  也無法連線。**這部分標為未驗證**，需要在可連線的環境查證認證流程。）
- crates.io 上沒有成熟、維護中的 OpenSubtitles 專用 SDK：
  `subtitle` 最後更新是 2021 年，`ostdl` 是 2018 年。
  來源：<https://crates.io/crates/subtitle>、<https://crates.io/crates/ostdl>
- 建議直接用 `reqwest` 0.13.5：它同時有 async 與 blocking client、JSON、
  gzip／brotli／zstd／deflate feature，且 Windows 預設會讀系統 proxy。
  來源：<https://docs.rs/reqwest/latest/reqwest/>
- 若沿用上游的舊端點，行為最容易等價（ADR-004）；若改用新版 API，另外開一個
  provider 實作即可。

Rust 草稿（blocking，保留上游的 gzip magic 判斷）：

```rust
let client = reqwest::blocking::Client::builder()
    .user_agent("TemporaryUserAgent v1.0")
    .timeout(std::time::Duration::from_secs(15))
    .build()?;

let mut url = reqwest::Url::parse("https://rest.opensubtitles.org")?;
let segment = format!("query-{query}");
url.path_segments_mut().unwrap().extend(["search", segment.as_str()]);

let res = client.get(url).header("Accept", "application/json").send()?;
let items: Vec<OpenSubtitleItem> = res.json()?; // serde 反序列化
```

下載字幕時，若不想自己判斷 gzip，可開 `reqwest` 的 `gzip` feature 讓它自動解壓；
若要完全複製上游行為，就保留 magic-byte 判斷，用 `flate2` 解。
來源：<https://docs.rs/reqwest/latest/reqwest/>、<https://docs.rs/flate2/latest/flate2/>

TLS／proxy 注意：上游的 `SharedSSLAdapter` 是為了自訂 CA 與 proxy。
`reqwest` 可用 `Certificate` 加自訂 CA、`Proxy` 覆寫系統 proxy；不要用
「關閉憑證驗證」來繞過企業 SSL 攔截。
來源：<https://docs.rs/reqwest/latest/reqwest/>

---

## 7. 語意陷阱（這個專案特別容易踩）

| # | 陷阱 | 症狀 | 對策 | 來源 |
|---|---|---|---|---|
| T1 | **模型格式不是通用的** | 把 whisper 的 ggml `.bin` 丟給 sherpa，或把 CT2 `model.bin` 丟給 ort | 每個引擎用自己的格式；轉換是離線步驟，不要想在執行期互換 | <https://github.com/ggml-org/whisper.cpp>（ggml format）、<https://docs.rs/sherpa-onnx/latest/sherpa_onnx/>、<https://opennmt.net/CTranslate2/conversion.html> |
| T2 | **版本不是同一個** | 上游 pack 是 sherpa-onnx 1.13.4，Rust crate 是 2.0.4 | 先實測同一批 ReazonSpeech ONNX 檔能否載入 2.0.4；不行才重新打包 | `upstream/UAV-Downloader/scripts/build_reazonspeech_asr_pack.py`、<https://docs.rs/sherpa-onnx/latest/sherpa_onnx/> |
| T3 | **CT2 模型與轉換器版本** | 用 4.8.1 轉的 int8 模型，載入到不同 CT2 版本 | CT2 官方保證「已轉換模型」向後相容；仍應在 CI 用固定模型做煙霧測試 | <https://opennmt.net/CTranslate2/versioning.html> |
| T4 | **執行緒超賣** | ASR、VAD、翻譯同時吃滿 CPU，反而變慢、風扇狂轉 | 全域限制：sherpa `num_threads`、whisper `n_threads`、CT2 `intra_threads`（預設 4）／`inter_threads`、ORT intra／inter-op 分開設；一次只跑一個階段 | <https://docs.rs/sherpa-onnx/latest/sherpa_onnx/struct.VadModelConfig.html>、<https://raw.githubusercontent.com/ggml-org/whisper.cpp/master/include/whisper.h>（`n_threads`）、<https://opennmt.net/CTranslate2/parallel.html>、<https://onnxruntime.ai/docs/performance/tune-performance/threading.html> |
| T5 | **記憶體加總** | ReazonSpeech＋FuguMT＋OPUS-MT＋VAD＋ORT／CT2 同時載入，32-bit 或小記憶體機器爆掉 | 模型依需求載入、用完釋放；保留一個 recognizer 實例重複用；監控 peak working set | <https://github.com/ggml-org/whisper.cpp>（memory 表）、<https://opennmt.net/CTranslate2/quantization.html> |
| T6 | **Windows DLL 載入** | `找不到 onnxruntime.dll`、`找不到 sherpa-onnx.dll`、啟動即 0xc0000135 | 把 DLL 放在 exe 同目錄；sherpa shared 模式會自動複製；ort 用預設 `copy-dylibs` 或 `load-dynamic`＋`preload-dylibs`；不要依賴 cwd | <https://k2-fsa.github.io/sherpa/onnx/rust-api/advanced-install.html>、<https://docs.rs/crate/ort/latest/features> |
| T7 | **CUDA 不是每個 crate 都有** | 以為 sherpa-onnx Rust 能開 GPU | sherpa-onnx Rust 只有 static／shared；要 GPU 用 whisper-rs（`cuda`／`vulkan`）、ort（`cuda`／`directml`）、ct2rs（`cuda`／`cudnn`） | <https://docs.rs/crate/sherpa-onnx/latest/features>、<https://github.com/tazz4843/whisper-rs>、<https://docs.rs/crate/ort/latest/features>、<https://github.com/jkawamoto/ctranslate2-rs> |
| T8 | **int8 在 x86-64 需要 MKL／oneDNN** | CT2 int8 模型在 Windows 上沒有加速，甚至回退 float32 | 用 `ct2rs-platform` 或明確開 `mkl`／`dnnl`；純 `ruy` 的 int8 最佳化是 ARM64 | <https://opennmt.net/CTranslate2/quantization.html>、<https://github.com/jkawamoto/ctranslate2-rs> |
| T9 | **VAD 模型格式與視窗** | ggml Silero 丟給 sherpa，或 window 不是 512／取樣率不是 16k | 用對應 runtime 的模型；16 kHz 下 512 samples；`SileroVadModelConfig.window_size` 要設對 | <https://github.com/ggml-org/whisper.cpp>（VAD）、<https://docs.rs/sherpa-onnx/latest/sherpa_onnx/struct.SileroVadModelConfig.html>、<https://docs.rs/silero-vad-rust/latest/silero_vad_rust/> |
| T10 | **取樣率與時間軸** | 字幕整體偏移或變快／變慢 | ffmpeg 只轉一次：`-ar 16000 -ac 1`；ASR 回傳的段落時間要加回 VAD 切掉的 offset | <https://ffmpeg.org/ffmpeg.html>、`upstream/UAV-Downloader/docs/ai-subtitles.md` |
| T11 | **Source／Target tokenizer 不同** | 譯文亂碼、截斷、重複 | FuguMT 的 `source.spm` 與 `target.spm` 是不同檔案；用 `ct2rs` 的 `Tokenizer::new(dir)` 或 `from_file(src, target)`，不要一個 spm 用兩邊 | <https://docs.rs/ct2rs/latest/ct2rs/tokenizers/sentencepiece/struct.Tokenizer.html> |
| T12 | **`.spm` 不等於 `tokenizer.json`** | 以為 `tokenizers` 可以直讀 `.spm` | `tokenizers` 只讀 `tokenizer.json`；要嘛用 `sentencepiece`／`ct2rs` 的 sentencepiece feature，要嘛離線轉檔 | <https://docs.rs/tokenizers/latest/tokenizers/>、<https://docs.rs/sentencepiece/latest/sentencepiece/> |
| T13 | **whisper-rs 的 bindgen 需要 LLVM** | MSVC 建置時 `libclang` 找不到 | 安裝 LLVM／Clang、設 `LIBCLANG_PATH`；必要時 `WHISPER_DONT_GENERATE_BINDINGS=1` | <https://raw.githubusercontent.com/tazz4843/whisper-rs/master/BUILDING.md>、<https://github.com/tazz4843/whisper-rs>（Troubleshooting） |
| T14 | **sherpa 靜態 archive 是 MT（靜態 CRT）** | 連結時 CRT 符號重複或 `LNK2005` | 先試預設 static；若衝突，改用 `shared` feature（Windows 會自動複製 DLL） | <https://docs.rs/sherpa-onnx/latest/sherpa_onnx/>（archive 檔名含 `static-MT`）、<https://k2-fsa.github.io/sherpa/onnx/rust-api/advanced-install.html> |
| T15 | **OpenMP runtime 衝突** | 載入多個引擎時崩潰或卡死 | 統一 OpenMP runtime；CT2 的 `openmp-runtime-*`、ORT 的執行緒設定、sherpa 的 `num_threads` 一起規劃 | <https://opennmt.net/CTranslate2/parallel.html>、<https://github.com/jkawamoto/ctranslate2-rs> |
| T16 | **模型授權** | 發佈時漏附授權 | FuguMT 是 CC-BY-SA-4.0；OPUS-MT 是 Apache-2.0；ReazonSpeech 是 Apache-2.0；OpenCC 是 Apache-2.0；whisper.cpp 是 MIT | <https://huggingface.co/staka/fugumt-ja-en>、<https://huggingface.co/Helsinki-NLP/opus-mt-en-zh>、<https://huggingface.co/reazon-research/reazonspeech-k2-v2>、<https://github.com/BYVoid/OpenCC>、<https://github.com/ggml-org/whisper.cpp> |
| T17 | **Whisper 30 秒窗口** | 長片一次丟進去，時間戳被壓縮或尾段遺失 | 依 VAD 切段，每段 ≤ 30 秒，再把段落時間映射回原片；ReazonSpeech 也有 30 秒上限 | <https://github.com/ggml-org/whisper.cpp>（`WHISPER_CHUNK_SIZE 30`）、<https://huggingface.co/reazon-research/reazonspeech-k2-v2> |

---

## 8. 建議的依賴草案

先只加「真的要用」的 crate，Phase 5 再逐步打開：

```toml
[dependencies]
# ASR：官方 Rust API，Windows x64 預編譯
sherpa-onnx = "2.0.4"

# ASR 備援／高精度（可選）
# whisper-rs = "0.16"

# 翻譯：CTranslate2 ＋ SentencePiece
# ct2rs = { version = "0.12", features = ["sentencepiece"] }

# 通用 ONNX（可選，若不用 ct2rs）
# ort = "2.0.0-rc.15"

# 繁化
ferrous-opencc = "0.4"

# 音訊
ffmpeg-sidecar = "2.7"

# 線上字幕 HTTP
reqwest = { version = "0.13", features = ["blocking", "json", "gzip"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
```

注意：`ct2rs` 不在第一個 PR 打開，因為它會在 Windows 上編譯 CTranslate2＋SentencePiece，
建置時間長；先確定翻譯單元要做了再開。

---

## 9. 待實測驗證（不要當成已確定）

1. `sherpa-onnx` 2.0.4 能否直接載入上游 v1.13.4 pack 的 ReazonSpeech hybrid int8／fp32 模型與 `tokens.txt`。
2. `ct2rs` 在 `x86_64-pc-windows-msvc` 上建置 CTranslate2＋SentencePiece 的時間、
   是否需要 `+crt-static`、以及與 ORT／sherpa 的 OpenMP runtime 是否衝突。
3. `whisper-rs` 在 MSVC＋CUDA 的實際建置流程（BUILDING.md 只說「reported possible」）。
4. `ferrous-opencc` 的 `S2twp` 與 OpenCC C++ `s2twp` 在真實字幕上的差異率。
5. OpenSubtitles 新版 API 的認證與端點細節（本機無法取得官方文件內容）。
6. sherpa-onnx 的 CPU provider 是否能配合 ONNX Runtime 的 DirectML／CUDA DLL（Rust crate 沒有對應 feature）。

---

## 參考來源（依主題）

**ASR**

- <https://github.com/thewh1teagle/sherpa-rs>（已封存，非官方）
- <https://docs.rs/sherpa-onnx/latest/sherpa_onnx/>
- <https://docs.rs/crate/sherpa-onnx/latest/features>
- <https://k2-fsa.github.io/sherpa/onnx/rust-api/index.html>
- <https://k2-fsa.github.io/sherpa/onnx/rust-api/install.html>
- <https://k2-fsa.github.io/sherpa/onnx/rust-api/advanced-install.html>
- <https://github.com/k2-fsa/sherpa-onnx>
- <https://docs.rs/sherpa-onnx/latest/sherpa_onnx/struct.OfflineTransducerModelConfig.html>
- <https://huggingface.co/reazon-research/reazonspeech-k2-v2>
- <https://github.com/tazz4843/whisper-rs>
- <https://codeberg.org/tazz4843/whisper-rs>
- <https://docs.rs/whisper-rs/latest/whisper_rs/>
- <https://raw.githubusercontent.com/tazz4843/whisper-rs/master/BUILDING.md>
- <https://github.com/ggml-org/whisper.cpp>
- <https://raw.githubusercontent.com/ggml-org/whisper.cpp/master/include/whisper.h>

**翻譯**

- <https://docs.rs/ct2rs/latest/ct2rs/>
- <https://github.com/jkawamoto/ctranslate2-rs>
- <https://docs.rs/ct2rs/latest/ct2rs/tokenizers/index.html>
- <https://docs.rs/ct2rs/latest/ct2rs/tokenizers/sentencepiece/struct.Tokenizer.html>
- <https://opennmt.net/CTranslate2/guides/marian.html>
- <https://opennmt.net/CTranslate2/guides/opus_mt.html>
- <https://opennmt.net/CTranslate2/installation.html>
- <https://opennmt.net/CTranslate2/quantization.html>
- <https://opennmt.net/CTranslate2/parallel.html>
- <https://opennmt.net/CTranslate2/versioning.html>
- <https://docs.rs/ort/latest/ort/>
- <https://docs.rs/crate/ort/latest/features>
- <https://onnxruntime.ai/docs/execution-providers/>
- <https://onnxruntime.ai/docs/performance/tune-performance/threading.html>
- <https://huggingface.co/staka/fugumt-ja-en>
- <https://huggingface.co/Helsinki-NLP/opus-mt-en-zh>
- <https://docs.rs/sentencepiece/latest/sentencepiece/>
- <https://docs.rs/tokenizers/latest/tokenizers/>
- <https://docs.rs/spm_precompiled/latest/spm_precompiled/>

**VAD**

- <https://docs.rs/sherpa-onnx/latest/sherpa_onnx/struct.VoiceActivityDetector.html>
- <https://docs.rs/sherpa-onnx/latest/sherpa_onnx/struct.VadModelConfig.html>
- <https://docs.rs/sherpa-onnx/latest/sherpa_onnx/struct.SileroVadModelConfig.html>
- <https://docs.rs/whisper-rs/latest/whisper_rs/struct.WhisperVadContext.html>
- <https://docs.rs/silero-vad-rust/latest/silero_vad_rust/>
- <https://docs.rs/silero-vad-crs/latest/silero_vad_crs/>
- <https://github.com/ggml-org/whisper.cpp>（VAD 段）

**OpenCC**

- <https://github.com/BYVoid/OpenCC>
- <https://docs.rs/opencc-rust/latest/opencc_rust/>
- <https://docs.rs/ferrous-opencc/latest/ferrous_opencc/>
- <https://docs.rs/ferrous-opencc/latest/ferrous_opencc/config/enum.BuiltinConfig.html>
- <https://github.com/apoint123/ferrous-opencc>

**音訊**

- <https://docs.rs/ffmpeg-sidecar/latest/ffmpeg_sidecar/>
- <https://docs.rs/ffmpeg-sidecar/latest/ffmpeg_sidecar/command/struct.FfmpegCommand.html>
- <https://docs.rs/ffmpeg-sidecar/latest/ffmpeg_sidecar/download/>
- <https://ffmpeg.org/ffmpeg.html>

**線上字幕**

- <https://docs.rs/reqwest/latest/reqwest/>
- <https://docs.rs/flate2/latest/flate2/>
- <https://opensubtitles.stoplight.io/docs/opensubtitles-api/>（官方 API 文件入口；本次未能取得內文）
- `upstream/FetchJAV_Public/subtitle/providers/opensubtitles.py`
- `upstream/FetchJAV_Public/subtitle/providers/podnapisi.py`
- <https://crates.io/crates/subtitle>
- <https://crates.io/crates/ostdl>
