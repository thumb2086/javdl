# HTTP／TLS／HLS 下載依賴研究

版本快照：2026-12-21，直接查 docs.rs／crates.io／官方 repo。以下每個「crate 是否支援某功能」的結論都附一手來源；不憑訓練資料推測。

對照的 Python 來源：

- `upstream/UAV-Downloader/requirements.txt`、`upstream/FetchJAV_Public/requirements.txt`：`requests`、`PySocks`、`m3u8`、`pycryptodome`、`cloudscraper`、`curl_cffi`、`imageio-ffmpeg`
- `upstream/UAV-Downloader/src/uav_downloader/sites/base.py`：HTTP session、m3u8 解析、AES-128-CBC、分段下載、續傳
- `upstream/UAV-Downloader/src/uav_downloader/core/hls_cache.py`：以 playlist 指紋綁定分段快取
- `upstream/FetchJAV_Public/M3U8Sites/M3U8Crawler.py`：`cf_clearance` override、mirror 輪替

---

## 0. 結論摘要

| 領域 | 建議 | 理由（詳見各節） |
|---|---|---|
| HTTP client | `wreq 0.16.5`（穩定線）＋ `wreq-util 0.2` 的 `Emulation` | 目前唯一「維護中、有 BoringSSL TLS/JA3/JA4 與 HTTP/2 指紋模擬、Windows CI、完整 proxy scheme、內建 cookie jar」的高階 client |
| 純 HTTP（不需模擬） | `reqwest 0.13.5` | 生態最成熟；但沒有 TLS 指紋模擬 |
| 備援指紋模擬 | `curl` crate ＋ `curl-impersonate` 的 libcurl | 可行但整合成本高，Windows 沒有官方 Rust 整合路徑 |
| HLS 解析 | `m3u8-rs 6.0.1` 當 parser，外層自建正規化模型 | 欄位齊全（Key／Map／ByteRange／Discontinuity），但 key/map 不會自動延續，必須自己補 |
| AES-128-CBC | `aes 0.9` ＋ `cbc 0.2` | RustCrypto 官方，`Pkcs7`／`NoPadding` 都有 |
| TS→MP4 | `ffmpeg-sidecar 2.7.1` ＋ 自帶 `ffmpeg.exe` | 不必在 Windows 上編 FFmpeg 原生庫；上游本來就用外部 ffmpeg binary |
| 並發 | `tokio` 的 `Semaphore` ＋ `futures::StreamExt::buffer_unordered` | 官方文件就是這樣示範 |

---

## 1. HTTP client 選擇

### 1.1 一覽

| 項目 | reqwest | rquest | wreq | curl |
|---|---|---|---|---|
| 最新狀態 | 0.13.5（docs.rs 現行版） | 已停止：最後 5.2.0（2025-07-11），crates.io 標記 yanked，repo 已改導向 `netty` | 0.16.5 穩定（2026-11-25）另有 6.0.0-rc 線 | 0.4.51（docs.rs 現行版） |
| TLS 指紋模擬 | ❌ 無 | 曾是它的賣點（JA3/JA4） | ✅ BoringSSL，可自訂 TLS/JA3/JA4 與 HTTP/2 簽章 | 只有連到 `curl-impersonate` 版的 libcurl 才有 |
| Proxy | HTTP/HTTPS；`socks` feature | HTTP/HTTPS；`socks` feature | http、https、socks4、socks4a、socks5、socks5h（`socks` feature） | 由 libcurl 支援（HTTP/HTTPS/SOCKS4/4a/5/5h） |
| Cookie store | ✅ `cookies` feature、`cookie_store`／`cookie_provider` | ✅ `cookies` feature | ✅ 內建 `Jar`／`CookieStore`／`cookie_provider` | libcurl cookie engine |
| 憑證來源 | 預設 rustls ＋ `rustls-platform-verifier`（Windows 用系統憑證）；可 `add_root_certificate`；`native-tls` 走 schannel | `webpki-roots` 預設，`native-roots` feature 用 `rustls-native-certs` | 預設 `webpki-roots`；關 default features 可用系統憑證；`tls_cert_store` 可自訂 | libcurl／OpenSSL 的 CA，可用 `CURLOPT_CAINFO` 指到 certifi bundle |
| Windows | 一等公民 | 不明（專案已終止） | README 的 CI 有 Windows 編譯工作流 | `curl-sys` 在 Windows 先找 vcpkg，否則自行編 libcurl |

### 1.2 reqwest 0.13.5

- 官方 docs 明列 async／blocking、redirect policy、proxy、cookie、TLS：[docs.rs/reqwest/0.13.5](https://docs.rs/reqwest/0.13.5/reqwest/)
- 功能旗標（`socks`、`cookies`、`rustls`、`native-tls`、`stream`、`system-proxy` 等）與 default 組合：[docs.rs/crate/reqwest/0.13.5/features](https://docs.rs/crate/reqwest/0.13.5/features)
- TLS backend 說明：`default-tls` 目前是 `rustls`，且 rustls backend 以 `rustls-platform-verifier` 驗證：[reqwest::tls](https://docs.rs/reqwest/0.13.5/reqwest/tls/index.html)
- Proxy 官方說明只示範 `socks5://`，並要求開啟 `socks` feature：[reqwest::Proxy](https://docs.rs/reqwest/0.13.5/reqwest/struct.Proxy.html)
- 原始碼註解（第一手）寫「Supported schemes: HTTP, HTTPS, (SOCKS4, SOCKS5, SOCKS5H if `socks` feature is enabled)」：[src/proxy.rs#L710](https://github.com/seanmonstar/reqwest/blob/master/src/proxy.rs#L710)。同一檔案裡 `Proxy::basic_auth` 對 `Socks4` 會 `panic!("Socks4 is not supported for this method")`：[src/proxy.rs#L638-L643](https://github.com/seanmonstar/reqwest/blob/master/src/proxy.rs#L638-L643)
- **沒有** TLS 指紋模擬：它能調整 TLS 版本、憑證、ALPN 等，但不能模仿瀏覽器的 ClientHello 擴充順序。這是設計取捨，不是缺少 feature flag（功能列表上沒有任何 impersonate 項目：[features](https://docs.rs/crate/reqwest/0.13.5/features)）。

結論：reqwest 適合一般下載；遇到 Cloudflare／WAF 指紋檢查時無能為力。

### 1.3 rquest（不要採用）

- crates.io API 顯示 `rquest` 最新 5.2.0，且 `yanked: true`：[crates.io/api/v1/crates/rquest](https://crates.io/api/v1/crates/rquest)
- `https://github.com/0x676e67/rquest` 現在重新導向到 `0x676e67/netty`：[GitHub 重新導向結果](https://github.com/0x676e67/rquest)
- `https://docs.rs/rquest/latest/rquest/` 無法取得（404）：[docs.rs/rquest](https://docs.rs/rquest)
- 作者另外維護 `wreq`（rquest 的後繼，硬分叉自 reqwest）：[wreq README「Accolades」](https://github.com/0x676e67/wreq)

結論：rquest 只能當歷史參考，不可放進新專案。

### 1.4 wreq 0.16.5

- 官方 docs：BoringSSL、TLS/JA3/JA4、HTTP/2 signature、cookie store、rotating proxies、certificate store：[docs.rs/wreq/0.16.5](https://docs.rs/wreq/0.16.5/wreq/)
- Proxy scheme 官方列表：`http://`、`https://`、`socks4://`、`socks4a://`、`socks5://`、`socks5h://`，`socks` feature 開啟 SOCKS：[wreq Proxies 段](https://docs.rs/wreq/0.16.5/wreq/#proxies)
- Cookie：`Jar` 依 RFC 6265 儲存與選取，`CookieStore` 可自訂 backend：[wreq::cookie](https://docs.rs/wreq/0.16.5/wreq/cookie/index.html)；`Jar` 有 `add`、`set_cookies`、`cookies`、`remove`、`clear`：[wreq::cookie::Jar](https://docs.rs/wreq/0.16.5/wreq/cookie/struct.Jar.html)
- `ClientBuilder` 有 `emulation`、`cookie_store`、`cookie_provider`、`proxy`、`no_proxy`、`tls_cert_store`、`tls_cert_verification`：[wreq::ClientBuilder](https://docs.rs/wreq/0.16.5/wreq/struct.ClientBuilder.html)
- 憑證：預設用 Mozilla 根憑證（`webpki-roots`），關掉 default features 可改系統憑證路徑；另有自訂 certificate store（Root CA、peer cert、self-signed pinning）：[wreq Certificate Store 段](https://docs.rs/wreq/0.16.5/wreq/#certificate-store)
- 瀏覽器設定檔：`wreq-util::Emulation` 提供 Chrome、Firefox、Safari、Opera、OkHttp 等主流瀏覽器與版本，README 說 `wreq-util` 內維護 100+ 個裝置模擬 profile：[wreq-util docs](https://docs.rs/wreq-util/0.2.1/wreq_util/)、[Emulation](https://docs.rs/wreq-util/0.2.1/wreq_util/emulate/struct.Emulation.html)
- Windows：README 明說 repo 的 CI 工作流可在 Linux、Windows、macOS 編譯；BoringSSL 預設從 vendored source 編譯：[wreq README](https://github.com/0x676e67/wreq)、[boring crate docs](https://docs.rs/boring/latest/boring/)
- `system-proxy` feature 會帶入 `windows-registry`，即 Windows 系統代理設定：[wreq features](https://docs.rs/crate/wreq/0.16.5/features)

注意：wreq 是 reqwest 的硬分叉，API 相近但不是 drop-in；版本線有 0.16 穩定與 6.0.0-rc 並行，應固定 0.16.5。

### 1.5 curl crate

- 官方 docs：Rust bindings to libcurl；`curl-sys` 負責取得／連結 libcurl，找不到就從原始碼編：[docs.rs/curl/0.4.51](https://docs.rs/curl/0.4.51/curl/)
- `curl` 的 default feature 是 `ssl`，而 `ssl` 會帶入 `openssl-probe` 與 `openssl-sys`；另有 `static-curl`、`static-ssl`、`windows-static-ssl`：[curl features](https://docs.rs/crate/curl/0.4.51/features)
- `curl-sys` 的 build script：非 `static-curl` 時，非 Windows 用 pkg-config 探測系統 libcurl；**Windows 用 vcpkg**；都沒有才自行編 vendored libcurl：[curl-sys/build.rs#L60-L76](https://github.com/alexcrichton/curl-rust/blob/master/curl-sys/build.rs#L60-L76)
- curl-impersonate 是「打過補丁的 curl」，README 明說除了 CLI 也能「as a library that can be integrated instead of the regular libcurl」；lexiforest 的 fork 提供包含 Windows 的預編譯二進位：[curl-impersonate README](https://github.com/lexiforest/curl-impersonate)

結論：`curl` crate 本身沒有指紋模擬；要嘛把 curl-impersonate 的 libcurl 包成 vcpkg／pkg-config 可找到的套件，要嘛直接叫 curl-impersonate 的 CLI。前者沒有官方 Rust 文件，屬於自訂整合。

### 1.6 建議

1. 主要 client：`wreq 0.16.5`，開 `cookies`、`socks`、`gzip`／`brotli`、`stream`、`system-proxy`（若要讀 Windows 系統代理）。
2. 定義我們自己的 `HttpClient` trait（`get`、`get_stream`、`get_range`、`cookie_jar`），wreq 當實作；若 Windows 建置出問題，可換 reqwest 而不動 HLS 引擎。
3. 只有在 wreq 的 Chrome profile 被站點認出而失敗時，才評估 curl-impersonate CLI 作 fallback。

---

## 2. Cloudflare clearance cookie 的匯入與重用

### 2.1 官方對 `cf_clearance` 的說法

Cloudflare 官方 cookie 文件：

- `cf_clearance` 是 JavaScript detections 所需，challenge 狀態存在此 cookie。
- 它被設為 `SameSite=None; Secure; Partitioned`，以在跨站請求間保留 challenge 狀態（CHIPS）。
- 「Clearance Cookie stores the proof of challenge passed. It is used to no longer issue a challenge if present. It is required to reach an origin server.」

來源：[Cloudflare Cookies（官方）](https://developers.cloudflare.com/fundamentals/reference/policies-compliances/cloudflare-cookies/)

### 2.2 Rust 端可行做法

wreq 提供完整 cookie jar：

```rust
use wreq::cookie::Jar;
use std::sync::Arc;

let jar = Arc::new(Jar::default());
// cf_clearance 由使用者瀏覽器匯出，值與 User-Agent 必須成對保存
jar.add("https://www.jable.tv/", "cf_clearance=<value>; Path=/; Secure; SameSite=None");

let client = wreq::Client::builder()
    .cookie_provider(jar)
    .user_agent("<與取得 cookie 時相同的 UA>")
    .emulation(wreq_util::Emulation::Chrome147)
    .build()?;
```

API 依據：[wreq::cookie::Jar](https://docs.rs/wreq/0.16.5/wreq/cookie/struct.Jar.html)、[ClientBuilder::cookie_provider](https://docs.rs/wreq/0.16.5/wreq/struct.ClientBuilder.html)。

等效的 reqwest 寫法（備援）：`cookie_store(true)` 或 `cookie_provider`：[reqwest ClientBuilder](https://docs.rs/reqwest/0.13.5/reqwest/struct.ClientBuilder.html)。

### 2.3 操作要點與限制

- **只重用、不生成**：`cf_clearance` 是 challenge 已通過的證明（官方文件），不是可以離線算出來的 token。
- **UA 必須一致**：匯入 cookie 時要連同當時的 User-Agent 一起存；換 UA 等於換一個 client。這是實務經驗，Cloudflare 官方文件未明講綁定規則，因此列為待驗證假設。
- **IP 盡量一致**：換出口 IP 常見會失效；若要配代理，cookie 應與代理地區一起使用。同上，屬待驗證。
- **按 host 儲存**：等同 FetchJAV 的 `cf_overrides.json`（`config.get_cf_override(host)`，見 `upstream/FetchJAV_Public/M3U8Sites/M3U8Crawler.py:174-181`）。
- **Partitioned cookie**：官方說它是 `Partitioned`；自行組 `Cookie:` header 可以繞過 jar 分區規則，但用 jar 時要注意 top-level site 分區。若出問題，可先用 `header(COOKIE, ...)` 明確送出。
- TLS 指紋模擬（wreq）只降低被挑戰的機率，不能取代已通過的 clearance。

---

## 3. HLS 解析：m3u8-rs、hls_m3u8 或自寫

### 3.1 需求清單（來自上游 Python）

`base.py` 需要：

- master／media playlist 與 variant 選擇（`m3u8obj.playlists`、`select_variant`）
- `EXT-X-MEDIA-SEQUENCE`（隱含 IV 的起始值）
- 每個 segment 的 `EXT-X-KEY`（method、URI、IV、KEYFORMAT）
- `EXT-X-BYTERANGE`
- `EXT-X-MAP`
- `EXT-X-DISCONTINUITY`

（`upstream/UAV-Downloader/src/uav_downloader/sites/base.py:893-961`、`hls_cache.py:36-47`）

### 3.2 m3u8-rs 6.0.1

官方 docs：Master 與 Media 兩種 playlist 都有 parser；`MediaSegment` 欄位包含 `byte_range`、`discontinuity`、`key`、`map`、`program_date_time`、`daterange`；`Key` 有 `method`、`uri`、`iv`、`keyformat`、`keyformatversions`；`ByteRange { length: u64, offset: Option<u64> }`：

- [m3u8-rs docs](https://docs.rs/m3u8-rs/6.0.1/m3u8_rs/)
- [MediaSegment](https://docs.rs/m3u8-rs/6.0.1/m3u8_rs/struct.MediaSegment.html)
- [Key](https://docs.rs/m3u8-rs/6.0.1/m3u8_rs/struct.Key.html)
- [ByteRange](https://docs.rs/m3u8-rs/6.0.1/m3u8_rs/struct.ByteRange.html)

**重要語意陷阱（已查原始碼）**：parser 在每收到一個 segment URI 後就把 `encryption_key` 與 `map` 設回 `None`：

```rust
SegmentTag::Uri(u) => {
    next_segment.key = encryption_key.clone();
    next_segment.map = map.clone();
    ...
    encryption_key = None;
    map = None;
}
```

來源：[m3u8-rs/src/parser.rs#L437-L459](https://github.com/rutgersc/m3u8-rs/blob/master/src/parser.rs#L437-L459)

但 HLS 規格說 `EXT-X-KEY` 套用到「它與下一個 EXT-X-KEY 之間」的所有 segment，`EXT-X-MAP` 也是套用到下一個 MAP 之前：[RFC 8216 §4.3.2.4](https://www.rfc-editor.org/rfc/rfc8216.html#section-4.3.2.4)、[§4.3.2.5](https://www.rfc-editor.org/rfc/rfc8216.html#section-4.3.2.5)。所以**呼叫端必須自己把最近一次的 key／map 延續到後續 segment**，不能只看 `seg.key`。

另外 `Key.iv` 是 `Option<String>`（原始十六進位字串，例如 `0x...`），m3u8-rs 不負責解析成 16 bytes，也不計算隱含 IV。

### 3.3 hls_m3u8 0.7.0

官方 docs：完整 RFC 8216 tag 模型；`MediaSegment` 直接帶 `keys: Vec<ExtXKey>`、`map`、`byte_range`、`has_discontinuity`、`program_date_time`，並實作 `Decryptable` 取得每個 segment 的 `DecryptionKey`：

- [hls_m3u8 docs](https://docs.rs/hls_m3u8/0.7.0/hls_m3u8/)
- [MediaSegment](https://docs.rs/hls_m3u8/0.7.0/hls_m3u8/struct.MediaSegment.html)
- [tags 模組（ExtXKey／ExtXMap／ExtXByteRange）](https://docs.rs/hls_m3u8/0.7.0/hls_m3u8/tags/index.html)

官方對 key 的語意說明：「Any unencrypted segment that is preceded by an encrypted segment must have an `ExtXKey::empty`. Otherwise, the client will misinterpret those segments as encrypted.」也就是它把「目前的 key」放進每個 segment，呼叫端不必自己延續（[MediaSegment.keys](https://docs.rs/hls_m3u8/0.7.0/hls_m3u8/struct.MediaSegment.html#structfield.keys)）。

Master playlist 也有 `video_streams()`、`audio_streams()`、`associated_with()` 等高階 accessor：[MasterPlaylist](https://docs.rs/hls_m3u8/0.7.0/hls_m3u8/struct.MasterPlaylist.html)。

### 3.4 建議

- 用 `m3u8-rs` 當低階 parser（已由 `sdroege` 維護，6.0.1 於 2026-07-30 發布：[crates.io](https://crates.io/crates/m3u8-rs)）。
- 在 `javdl-hls` 內建一個正規化模型 `HlsSegment { url, key_uri, iv, byterange, map_uri, discontinuity }`，解析時自己沿 playlist 走訪、延續 key／map、套用 RFC 8216 的 IV 規則。
- 若之後發現 m3u8-rs 對某些 tag 太寬鬆，可換 `hls_m3u8`；兩者 API 不同，但正規化層不變。
- 不要依賴任何 crate 幫你算隱含 IV 或下載 key；那是我們的工作。

---

## 4. AES-128-CBC 解密

### 4.1 規格要求

RFC 8216 §4.3.2.4 明確規定 AES-128：

> An encryption method of AES-128 signals that Media Segments are completely encrypted using the Advanced Encryption Standard (AES) with a 128-bit key, Cipher Block Chaining (CBC), and Public-Key Cryptography Standards #7 (PKCS7) padding. CBC is restarted on each segment boundary, using either the Initialization Vector (IV) attribute value or the Media Sequence Number as the IV.

來源：[RFC 8216 §4.3.2.4](https://www.rfc-editor.org/rfc/rfc8216.html#section-4.3.2.4)

沒有 IV attribute 時，IV 是該 segment 的 Media Sequence Number，以 16 bytes big-endian、左側補零表示：[RFC 8216 §5.2](https://www.rfc-editor.org/rfc/rfc8216.html#section-5.2)。

### 4.2 Rust 用法

`aes 0.9.4` 是純 Rust AES block cipher，`cbc 0.2.1` 是 CBC mode，官方範例：

```rust
use aes::cipher::{block_padding::Pkcs7, BlockModeDecrypt, KeyIvInit};

type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

let plaintext = Aes128CbcDec::new(&key.into(), &iv.into())
    .decrypt_padded_vec::<Pkcs7>(&ciphertext)?;
```

來源：[cbc 0.2.1 docs](https://docs.rs/cbc/0.2.1/cbc/)、[aes 0.9.4 docs](https://docs.rs/aes/0.9.4/aes/)

`block-padding` 提供 `Pkcs7`、`NoPadding`、`ZeroPadding`、`AnsiX923`、`Iso7816`、`Iso10126`：[block-padding docs](https://docs.rs/block-padding/latest/block_padding/)

### 4.3 實作要點

- **每個 segment 新建一個 cipher**：CBC 在 segment 邊界重新開始（RFC 規定），也不能把同一個 cipher 狀態跨 thread 共用（上游註解 `base.py:945-961` 也這樣寫）。
- **IV 推導**：

```rust
fn segment_iv(explicit: Option<&str>, media_sequence: u64, index: u64) -> [u8; 16] {
    match explicit {
        Some(hex) => {
            let hex = hex.trim_start_matches("0x").trim_start_matches("0X");
            let mut out = [0u8; 16];
            let padded = format!("{hex:0>32}");
            for i in 0..16 {
                out[i] = u8::from_str_radix(&padded[i * 2..i * 2 + 2], 16).unwrap_or(0);
            }
            out
        }
        None => {
            let mut out = [0u8; 16];
            out[8..].copy_from_slice(&(media_sequence + index).to_be_bytes());
            out
        }
    }
}
```

- **Padding 防禦**：RFC 說 PKCS7，但上游註解與程式碼指出有些 provider 給的是「已去掉 padding 的 TS」。上游只在「去掉 padding 後剛好對齊 188 bytes TS packet」時才去 padding（`base.py:1205-1211`）。Rust 端建議：
  1. 先試 `decrypt_padded::<Pkcs7>`；
  2. 失敗或長度不是 188 的倍數時，改用 `NoPadding`（要求 ciphertext 長度為 16 的倍數）再檢查 TS sync。
- **不要用 `aes-gcm`**：HLS AES-128 沒有認證，`cbc` 的 hazmat 警告是真的；我們靠 TS 結構驗證（sync byte 0x47）而不是靠 padding oracle。

---

## 5. TS → MP4 合併

### 5.1 三個 crate 的差別

| crate | 最新 | 做法 | 需要 FFmpeg 開發庫？ | 授權 |
|---|---|---|---|---|
| `ffmpeg-sidecar` | 2.7.1 | 包裝獨立 `ffmpeg`／`ffprobe` 執行檔，Iterator／事件 API | ❌ 只需 binary | MIT |
| `ffmpeg-next` | 9.1.0 | 直接綁 FFmpeg C libraries 的安全 wrapper | ✅ 要 headers／libs | WTFPL |
| `ac-ffmpeg` | 0.19.0 | 另一個安全的 FFmpeg libraries 介面 | ✅ 要 headers／libs | MIT |

來源：

- [ffmpeg-sidecar docs](https://docs.rs/ffmpeg-sidecar/2.7.1/ffmpeg_sidecar/)：「Wrap a standalone FFmpeg binary in an intuitive Iterator interface」。
- [ffmpeg-next docs](https://docs.rs/ffmpeg-next/9.1.0/ffmpeg_next/) 與 [rust-ffmpeg README](https://github.com/zmwangx/rust-ffmpeg)：README 明說 crate「in maintenance mode」，build 說明在 wiki。
- [ac-ffmpeg docs](https://docs.rs/ac-ffmpeg/0.19.0/ac_ffmpeg/)、[crates.io metadata](https://crates.io/crates/ac-ffmpeg)：描述為「Simple and safe Rust interface for FFmpeg libraries」。

### 5.2 Windows 上如何捆綁 ffmpeg

`ffmpeg-sidecar` 官方提供下載與解壓工具：

- `auto_download()`／`auto_download_with_progress()`：檢查系統是否有 FFmpeg，沒有就下載並解壓；「The binaries will be placed in the same directory as the Rust executable」，自動選擇 Windows／Linux／macOS 版本。
- 相關函式：`download_ffmpeg_package`、`unpack_ffmpeg`、`ffmpeg_download_url`。
- 預設 feature 就是 `download_ffmpeg`；若我們自己在安裝檔內附 `ffmpeg.exe`，應 `default-features = false`。

來源：[ffmpeg-sidecar::download](https://docs.rs/ffmpeg-sidecar/2.7.1/ffmpeg_sidecar/download/index.html)、[crates.io features](https://crates.io/crates/ffmpeg-sidecar)

建議：

1. 發佈時把 LGPL 版的 `ffmpeg.exe`（以及 `ffprobe.exe`）放在 app 執行檔旁邊，由 sidecar 的 paths 邏輯找到（官方 docs：`paths` 模組用 `env::current_exe` 所在位置尋找，[paths 模組](https://docs.rs/ffmpeg-sidecar/2.7.1/ffmpeg_sidecar/paths/index.html)）。
2. 合併指令用 stream copy，不要重編：

```text
ffmpeg -hide_banner -loglevel error -f concat -safe 0 -i list.txt -c copy -movflags +faststart out.mp4
```

（`concat` demuxer 是 FFmpeg 官方格式說明：[FFmpeg formats, concat](https://ffmpeg.org/ffmpeg-formats.html#concat-1)）

3. 若必須用 `ffmpeg-next`／`ac-ffmpeg`，Windows 得先有 FFmpeg 開發環境（vcpkg／MSYS2 或自編），比 sidecar 重得多；且 `ffmpeg-next` 官方 README 已表明維護模式。
4. 授權：FFmpeg 預設是 LGPL 2.1+，若編進 GPL 元件則整體為 GPL 2+：[FFmpeg License and Legal Considerations](https://ffmpeg.org/legal.html)。散佈時要附授權與原始碼取得方式。

---

## 6. 斷點續傳、分段快取、並發下載

### 6.1 分段層級續傳（HLS 主路徑）

上游就是這樣做：每個 segment 一個檔案，以 playlist index 命名，已存在就跳過（`base.py:963-976`）；先寫 `.part` 再 `os.replace` 原子發佈（`base.py:1214-1221`）；快取以 playlist 指紋綁定（`hls_cache.py:36-47`）。

Rust 對應：

- 檔名 `{index:06d}.ts`（**不要用 URL basename**，上游註解說明同名 segment 會互相覆蓋，`base.py:963-969`）。
- 下載到 `NNNNNN.part`，驗證（TS sync）後 `tokio::fs::rename`。
- Resume 檢查：檔案存在且大小／內容雜湊符合才跳過；不要只看存在。

### 6.2 Range 請求（單檔資源或 BYTERANGE）

- `Range: bytes=start-end`；伺服器可以忽略，此時回 `200 OK` 與完整內容；支援時回 `206 Partial Content` 並帶 `Content-Range`。
- 官方規格：[RFC 9110 §14.2 Range](https://www.rfc-editor.org/rfc/rfc9110.html#section-14.2)、[§15.3.7 206](https://www.rfc-editor.org/rfc/rfc9110.html#section-15.3.7)。
- HLS 的 `EXT-X-BYTERANGE` 規格：[RFC 8216 §4.3.2.2](https://www.rfc-editor.org/rfc/rfc8216.html#section-4.3.2.2)；`o` 省略時，接在前一個同資源子範圍之後。
- reqwest 0.13.5 的 `RequestBuilder` **沒有** `range()` 方法（官方 method 清單只有 `header`／`headers` 等）：[RequestBuilder](https://docs.rs/reqwest/0.13.5/reqwest/struct.RequestBuilder.html)。用 `.header(reqwest::header::RANGE, ...)` 自己送。

驗證：

```rust
let resp = client.get(url).header(RANGE, format!("bytes={start}-{end}")).send().await?;
match resp.status() {
    StatusCode::PARTIAL_CONTENT => { /* 驗證 Content-Range 與長度 */ }
    StatusCode::OK => { /* 伺服器忽略 Range：只能丟棄前 start bytes 或整段重下 */ }
    _ => { /* 錯誤 */ }
}
```

### 6.2.1 BYTERANGE 語意

- `ByteRange { length, offset: Option<u64> }`（m3u8-rs）。
- offset 省略時，需要為「同一個 URI」維護「上一個子範圍結束位置」的游標（RFC 8216 §4.3.2.2）。
- 不同 URI 不共用游標。

### 6.3 並發下載

官方建議的兩種寫法：

1. **`tokio::sync::Semaphore`**：限制同時進行的請求數；`acquire_owned()` 可把 permit 移進 `tokio::spawn` 的 task。官方文件有「Limit the number of outgoing requests being sent at the same time」範例：[Semaphore](https://docs.rs/tokio/1.54.2/tokio/sync/struct.Semaphore.html)。
2. **`futures::StreamExt::buffer_unordered(n)`**：把 segment 的 future 串成 stream，最多 n 個同時跑、完成順序回傳：[StreamExt::buffer_unordered](https://docs.rs/futures/0.3.34/futures/stream/trait.StreamExt.html#method.buffer_unordered)。

```rust
use futures::{stream, StreamExt};
use std::sync::Arc;
use tokio::sync::Semaphore;

let sem = Arc::new(Semaphore::new(max_workers));
let results: Vec<_> = stream::iter(segments)
    .map(|seg| {
        let sem = sem.clone();
        async move {
            let _permit = sem.acquire_owned().await?;
            download_one(seg).await
        }
    })
    .buffer_unordered(max_workers)
    .collect()
    .await;
```

實務建議：

- 全局限速器（上游 `_SpeedLimiter`）＋每站 per-host 並發上限分開。
- 讀取 response 用 `Response::bytes_stream()`（需 `stream` feature）或 `chunk()`，邊收邊寫檔，避免整段進記憶體：[reqwest Response](https://docs.rs/reqwest/0.13.5/reqwest/struct.Response.html)。
- 失敗重試分開處理 `403`／`429`（退避、換 mirror／proxy）與 `5xx`／連線錯誤（指數退避）。
- 快取指紋要包含：variant URL、media sequence、每個 segment 的 URL（去敏感 query）、duration、byterange、discontinuity、key URI、key 的 SHA-256、IV（對照上游 `hls_cache.fingerprint`）。

---

## 7. 語意陷阱清單

按嚴重度排序；每項附來源。

1. **`m3u8-rs` 的 key／map 不會延續**
   parser 在每個 URI 後把 `encryption_key`／`map` 清空（[parser.rs#L437-L459](https://github.com/rutgersc/m3u8-rs/blob/master/src/parser.rs#L437-L459)），與 HLS 規格「套用到下一個 KEY／MAP」不符（[RFC 8216 §4.3.2.4](https://www.rfc-editor.org/rfc/rfc8216.html#section-4.3.2.4)）。必須自己沿 playlist 延續。

2. **隱含 IV 起點是 `EXT-X-MEDIA-SEQUENCE`，不是 0**
   沒有 `IV` attribute 時，IV = Media Sequence Number（16 bytes big-endian、左補零）（[RFC 8216 §5.2](https://www.rfc-editor.org/rfc/rfc8216.html#section-5.2)）。上游 `base.py:903-905` 也特別註明。

3. **PKCS7 padding 不一定存在**
   RFC 規定 PKCS7（[§4.3.2.4](https://www.rfc-editor.org/rfc/rfc8216.html#section-4.3.2.4)），但上游實測有 provider 給已去 padding 的 TS（`base.py:1205-1211`）。只在「去 padding 後對齊 188」時才去。

4. **`Content-Length` 可能缺失**
   chunked transfer 或連線關閉界定 body；`Response::content_length()` 是 `Option<u64>`（[Response](https://docs.rs/reqwest/0.13.5/reqwest/struct.Response.html)）。不可用它判斷下載完成；以串流讀到 EOF＋TS 驗證為準（[RFC 9110 §8.6](https://www.rfc-editor.org/rfc/rfc9110.html#section-8.6)）。

5. **Range 被忽略時會回 200 全部內容**
   伺服器 MAY ignore Range（[RFC 9110 §14.2](https://www.rfc-editor.org/rfc/rfc9110.html#section-14.2)）。必須檢查 status 與 `Content-Range`，不能假設 206。

6. **重導向後的 base URL**
   相對 URI 要用「最終 response URL」解析；`Response::url()` 提供最終 URL（[Response](https://docs.rs/reqwest/0.13.5/reqwest/struct.Response.html)）。上游 `_load_m3u8` 就是因為 `m3u8.base_uri` 只保留目錄才自行記錄 final URL（`base.py:875-880`）。用 `url::Url::join` 可正確處理 query-only 相對路徑（[url crate](https://docs.rs/url/latest/url/)）。

7. **重導向時的標頭**
   reqwest 預設自動跟隨最多 10 次（[redirect::Policy](https://docs.rs/reqwest/0.13.5/reqwest/redirect/struct.Policy.html)）。RFC 9110 §15.4 要求跟隨重導向時移除 `Authorization`、`Cookie`、`Proxy-Authorization` 等 resource-specific 標頭，再依新目標重建（[RFC 9110 §15.4](https://www.rfc-editor.org/rfc/rfc9110.html#section-15.4)）。不要無腦把上一個 host 的 cookie／referer 帶到新 host。

8. **SOCKS 的細節**
   reqwest 文件只承諾 SOCKS5（[features](https://docs.rs/crate/reqwest/0.13.5/features)），原始碼雖接受 `socks4`／`socks4a`／`socks5h`（[proxy.rs#L710](https://github.com/seanmonstar/reqwest/blob/master/src/proxy.rs#L710)），但 `basic_auth` 對 Socks4 會 panic（[proxy.rs#L638-L643](https://github.com/seanmonstar/reqwest/blob/master/src/proxy.rs#L638-L643)）。`socks5` 在本機解析 DNS，`socks5h` 交給 proxy 解析；站點被 DNS 污染時要選 `socks5h`（wreq 官方 scheme 列表有明列兩者：[wreq Proxies](https://docs.rs/wreq/0.16.5/wreq/#proxies)）。

9. **憑證來源與企業 TLS 攔截**
   reqwest 0.13 預設 rustls＋platform verifier（[reqwest::tls](https://docs.rs/reqwest/0.13.5/reqwest/tls/index.html)），Windows 會信任系統安裝的根憑證；wreq 預設 webpki-roots（[wreq Certificate Store](https://docs.rs/wreq/0.16.5/wreq/#certificate-store)），若使用公司／校園代理的 MITM 憑證會失敗。要嘛關 default features 用系統憑證，要嘛用 `tls_cert_store` 加入憑證，或用 `rustls-native-certs` 讀 Windows store（[rustls-native-certs docs](https://docs.rs/rustls-native-certs/0.8.5/rustls_native_certs/)）。`certifi` 的對應物是 `webpki-roots`（Mozilla 靜態 bundle，[webpki-roots](https://docs.rs/webpki-roots/latest/webpki_roots/)）。

10. **`cf_clearance` 是 `Partitioned`／`SameSite=None`**
    官方文件明列（[Cloudflare Cookies](https://developers.cloudflare.com/fundamentals/reference/policies-compliances/cloudflare-cookies/)）。自行用 `Cookie` header 送出最可控；用 jar 時要確認 domain／path／partition 都對。

11. **Cloudflare 的 HTML 可能以 200 回傳**
    上游先檢查 `#EXTM3U` 與 CF 標記，再解析（`base.py:866-874`）；segment 也要驗 TS sync（`_is_valid_ts_segment`，`base.py:1203`）。不要只信 status code。

12. **TS 驗證**
    MPEG-TS 每個封包 188 bytes、sync byte `0x47`。AES 解密錯、padding 錯、拿到 HTML 都會在這裡現形。這是我們取代 pycryptodome 之後最重要的安全網。

13. **Discontinuity**
    `EXT-X-DISCONTINUITY` 代表時間戳／track 改變（[RFC 8216 §4.3.2.3](https://www.rfc-editor.org/rfc/rfc8216.html#section-4.3.2.3)）。不要假設 segment 時間連續；合併交給 ffmpeg concat，並保留 discontinuity 記號供除錯。

14. **`EXT-X-MAP` 是 fMP4 的 init segment**
    有 MAP 時，init segment 必須先於 media segments 解碼（[RFC 8216 §4.3.2.5](https://www.rfc-editor.org/rfc/rfc8216.html#section-4.3.2.5)）。m3u8-rs 同樣不會延續 map（第 1 點），要自己補。

15. **`EXT-X-KEY` 可能有多個 KEYFORMAT**
    `identity` 才是我們能解的 AES-128；`SAMPLE-AES` 或 DRM keyformat 要明確拒絕（上游 `base.py:916-919`；[RFC 8216 §4.3.2.4](https://www.rfc-editor.org/rfc/rfc8216.html#section-4.3.2.4)）。

16. **Key URL 也要帶相同 headers／cookies**
    上游 key 下載走同一個 `_media_get`（`base.py:925`）。CDN 對 key 與 segment 的檢查可能不同，快取 key 時用 URI 當 key（`key_cache`）。

17. **分段檔名不能用 URL basename**
    上游註解：`seg.ts?n=1` 與 `seg.ts?n=2` 會碰撞，第二段被當成已完成而跳過（`base.py:963-969`）。用 index。

18. **`.part` 原子發佈**
    磁碟錯誤不能留下看似可續傳的半檔（`base.py:1214-1221`）。Rust：寫入 `File`、`flush`／`sync_all` 後 `rename`。

19. **壓縮與 Range 互斥**
    對影片／TS 內容不要開 `gzip`／`brotli` 解壓：`Content-Encoding` 會讓 byte offset 與 `Content-Range` 對不上。reqwest／wreq 的壓縮是 feature 控制的（[reqwest features](https://docs.rs/crate/reqwest/0.13.5/features)、[wreq features](https://docs.rs/crate/wreq/0.16.5/features)），媒體請求應關閉或只對 playlist 開啟。

20. **HTTP/2 指紋不只看 TLS**
    wreq README 說明 JA3／JA4／Akamai 指紋需要同時控制 TLS 擴充與 HTTP/2 settings；curl-impersonate 也是同時 patch 兩者（[wreq README](https://github.com/0x676e67/wreq)、[curl-impersonate README](https://github.com/lexiforest/curl-impersonate)）。

21. **Cookie 與 UA 的成對保存**
    FetchJAV 的 `cf_overrides.json` 存 `{ua, cookie}`（`M3U8Crawler.py:174-181`）。只存 cookie 不存 UA，等於無效。Cloudflare 官方未公開綁定細節，此項列為待驗證。

22. **Windows 路徑與檔名**
    上游有完整的 Windows 保留名／非法字元處理（`base.py:60-84`）。Rust 匯入時要保留同樣行為，並注意長路徑（`MAX_PATH`）。

---

## 8. 建議的 Cargo 依賴

```toml
# HTTP
wreq = { version = "0.16.5", features = ["cookies", "socks", "stream", "gzip", "brotli", "system-proxy"] }
wreq-util = "0.2"
# 備援（若 wreq 不可用）
# reqwest = { version = "0.13.5", features = ["cookies", "socks", "stream", "rustls"] }

# HLS
m3u8-rs = "6.0.1"

# crypto
aes = "0.9"
cbc = "0.2"

# async
tokio = { version = "1", features = ["rt-multi-thread", "macros", "fs", "sync", "time"] }
futures = "0.3"

# ffmpeg
ffmpeg-sidecar = { version = "2.7.1", default-features = false }
```

備註：

- `ffmpeg-sidecar` 關掉 `download_ffmpeg` 是假設我們自己散佈 binary；開發期可保留預設 feature 讓它自動下載。
- `wreq` 的 `system-proxy` 只在需要讀 Windows 系統代理設定時開啟。
- 若不用 wreq，`reqwest` 的 `rustls` 已預設開啟（`default-tls` → `rustls`）。

---

## 9. 待驗證（需要 spike 的項目）

1. wreq 0.16.5 在 `x86_64-pc-windows-msvc` 的實際編譯時間與 BoringSSL 工具鏈需求（官方 CI 有 Windows job，但專案沒有保證最小工具鏈）。
2. wreq 的 `Emulation::Chrome147` 等 profile 對 JableTV／MissAV／SupJav 的實際通過率；需以真實站點測試，不能只看文件。
3. `cf_clearance` 重用時 UA／IP／cookie 分區的實際約束（官方文件未公開細節）。
4. curl-impersonate 的 Windows libcurl 是否能直接餵給 `curl-sys`（目前 build script 只支援 pkg-config／vcpkg／vendored）。
5. HLS 站點是否出現 `EXT-X-MAP`（fMP4）或 `SAMPLE-AES`；目前上游假設 identity AES-128。

---

## 10. 來源索引

HTTP client：

- reqwest：<https://docs.rs/reqwest/0.13.5/reqwest/>、<https://docs.rs/crate/reqwest/0.13.5/features>、<https://docs.rs/reqwest/0.13.5/reqwest/struct.Proxy.html>、<https://github.com/seanmonstar/reqwest/blob/master/src/proxy.rs>
- rquest：<https://crates.io/api/v1/crates/rquest>、<https://github.com/0x676e67/rquest>、<https://docs.rs/rquest>
- wreq：<https://docs.rs/wreq/0.16.5/wreq/>、<https://docs.rs/wreq-util/0.2.1/wreq_util/>、<https://github.com/0x676e67/wreq>、<https://docs.rs/boring/latest/boring/>
- curl：<https://docs.rs/curl/0.4.51/curl/>、<https://docs.rs/crate/curl/0.4.51/features>、<https://github.com/alexcrichton/curl-rust/blob/master/curl-sys/build.rs>、<https://github.com/lexiforest/curl-impersonate>

Cloudflare：

- <https://developers.cloudflare.com/fundamentals/reference/policies-compliances/cloudflare-cookies/>
- <https://docs.rs/wreq/0.16.5/wreq/cookie/index.html>
- <https://docs.rs/wreq/0.16.5/wreq/cookie/struct.Jar.html>

HLS／RFC：

- <https://www.rfc-editor.org/rfc/rfc8216.html>（§4.3.2.2、§4.3.2.3、§4.3.2.4、§4.3.2.5、§5.2）
- <https://docs.rs/m3u8-rs/6.0.1/m3u8_rs/>
- <https://github.com/rutgersc/m3u8-rs/blob/master/src/parser.rs>
- <https://docs.rs/hls_m3u8/0.7.0/hls_m3u8/>
- <https://docs.rs/hls_m3u8/0.7.0/hls_m3u8/struct.MediaSegment.html>

Crypto：

- <https://docs.rs/aes/0.9.4/aes/>
- <https://docs.rs/cbc/0.2.1/cbc/>
- <https://docs.rs/block-padding/latest/block_padding/>

FFmpeg：

- <https://docs.rs/ffmpeg-sidecar/2.7.1/ffmpeg_sidecar/>
- <https://docs.rs/ffmpeg-sidecar/2.7.1/ffmpeg_sidecar/download/index.html>
- <https://docs.rs/ffmpeg-next/9.1.0/ffmpeg_next/>
- <https://github.com/zmwangx/rust-ffmpeg>
- <https://docs.rs/ac-ffmpeg/0.19.0/ac_ffmpeg/>
- <https://ffmpeg.org/legal.html>
- <https://ffmpeg.org/ffmpeg-formats.html#concat-1>

並發／HTTP 語意：

- <https://docs.rs/tokio/1.54.2/tokio/sync/struct.Semaphore.html>
- <https://docs.rs/futures/0.3.34/futures/stream/trait.StreamExt.html#method.buffer_unordered>
- <https://www.rfc-editor.org/rfc/rfc9110.html>（§8.6、§14.2、§15.4）
- <https://docs.rs/rustls-native-certs/0.8.5/rustls_native_certs/>
- <https://docs.rs/webpki-roots/latest/webpki_roots/>
