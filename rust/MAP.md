# 移植地圖（MAP）

## 目標

一個統一的 Rust 桌面 App，涵蓋 UAV-Downloader 與 FetchJAV 的功能聯集：下載引擎、站點 adapter、佇列、無人值守監控、字幕流程、桌面 UI。

## 目前狀態

- 決策：Round 1 已定案（見 `DECISIONS.md` ADR-001 ~ ADR-008）
- 下一個單元：`hls-engine`
- 原版位置：`upstream/UAV-Downloader`、`upstream/FetchJAV_Public`（唯讀參考）

## ADR 索引

| 編號 | 主題 |
|---|---|
| ADR-001 | 統一成一個 Rust App |
| ADR-002 | GUI 採 Tauri 2 |
| ADR-003 | 功能範圍：核心五站，之後 30+ |
| ADR-004 | 等價標準 |
| ADR-005 | 自有設定／佇列／歷史格式 |
| ADR-006 | 字幕先隔離、後接 |
| ADR-007 | Windows 優先 |
| ADR-008 | 自主增量開發 |
| ADR-009 | 安裝版本與自動更新 |
| ADR-010 | 內建 MCP server |
| ADR-011 | CI/CD |

## 單元

狀態值：`open`、`claimed by <session> <date>`、`done`。

| 單元 | 對照來源 | Wave | 狀態 |
|---|---|---|---|
| `http-client` | UAV `core/ssl.py`、`sites/base.py`；FetchJAV `ssl_util.py`、`M3U8Sites/` | 0 | claimed by this session 2026-12-21（wreq client 完成） |
| `ci-cd` | 新基礎設施：GitHub Actions、快取、release | 0 | claimed by this session 2026-12-21 |
| `storage-paths` | UAV `core/paths.py`、`core/storage.py`；FetchJAV `config.py` | 0 | claimed by this session 2026-12-21（Windows 安全檔名完成） |
| `config-model` | UAV `core/config.py`；FetchJAV `config.py` | 0 | done（javdl-config：版本化 JSON、原子寫入、桌面 App 已接） |
| `logging-crash` | UAV `core/crashlog.py`；FetchJAV `crashlog.py` | 0 | open |
| `hls-engine` | UAV `sites/base.py`、`core/hls_cache.py`；FetchJAV `M3U8Sites/M3U8Crawler.py` | 1 | claimed by this session 2026-12-21（解析器完成） |
| `download-queue` | UAV `apps/downloads.py`；FetchJAV 下載管理器 | 1 | claimed by this session 2026-12-21（分段快取／續傳驗證完成，下載迴圈待做） |
| `media-merge` | UAV `core/media_concat.py`、`core/partial_export.py`；FetchJAV `M3U8Sites/` | 1 | claimed by this session 2026-12-21（合併＋ffmpeg remux 完成，partial export 待做） |
| `video-identity` | UAV `core/video_identity.py`；FetchJAV `video_identity.py` | 1 | claimed by this session 2026-12-21（純函式完成） |
| `metadata-fetcher` | FetchJAV `metadata_fetcher.py` | 3 | done（javdl-metadata，17 tests；桌面 UI 已接） |
| `site-base` | UAV `sites/base.py`；FetchJAV `M3U8Sites/__init__.py` | 2 | claimed by this session 2026-12-21（adapter 介面完成） |
| `site-jabletv` | UAV `sites/jabletv.py`；FetchJAV `SiteJableTV.py` | 2 | done（179f67a） |
| `site-missav` | UAV `sites/missav.py`；FetchJAV `SiteMissAV.py` | 2 | done（b7835ef） |
| `site-supjav` | UAV `sites/supjav.py`；FetchJAV `SiteSupJav.py` | 2 | done（子代理 `port/supjav` b75fd3c，合併 fde86a1） |
| `site-hanime1` | UAV `sites/hanime1.py`；FetchJAV `SiteHanime1.py` | 2 | done（子代理 `port/hanime1` bdd17e1，合併 1cbda50） |
| `site-huangguo` | UAV `sites/huangguo.py` | 2 | done（子代理 `port/huangguo` 4a9bd09） |
| `cli` | UAV `cli/`；FetchJAV `args.py`、`docker_cli.py` | 3 | claimed by this session 2026-12-21（`download` 子命令可端到端執行） |
| `service-api` | 新架構：下載流程與工作管理，供 CLI／GUI／MCP 共用 | 3 | claimed by this session 2026-12-21（下載流程與 JobManager 完成） |
| `mcp-server` | 新功能：MCP stdio＋本機 HTTP，共用核心 API | 3 | done（stdio＋本機 HTTP＋4 個工具） |
| `watcher` | UAV `apps/watch.py`、`watch_categories.py` | 3 | open |
| `browser-service` | UAV `apps/browse.py` | 3 | claimed by this session 2026-12-21（五站列表解析＋browse 服務＋桌面 UI 完成） |
| `preview-server` | FetchJAV `video_preview.py`；UAV `ui/preview.py` | 4 | claimed by this session 2026-12-21（本機 HLS 代理＋hls.js 播放器完成） |
| `desktop-ui` | Tauri 前端＋命令層 | 4 | claimed by this session 2026-12-21（Tauri 殼、下載表單、佇列、後端命令完成；打包待做） |
| `subtitle-domain` | UAV `subtitles/domain.py`；FetchJAV `subtitle_domain.py` | 5 | done（子代理 `port/subtitle-domain` b52eabd，合併 1d7d86a） |
| `subtitle-providers` | FetchJAV `subtitle/providers/`、`subtitle/sources/` | 5 | done（子代理 `port/subtitle-providers` 1ae5ea1，合併 bf71a0a） |
| `subtitle-asr` | UAV `subtitles/engine.py`；FetchJAV `subtitle_engine.py` | 5 | open（需要原生引擎） |
| `subtitle-mt` | 同上（翻譯段） | 5 | open（需要原生模型） |
| `subtitle-llm` | UAV `subtitles/llm.py`；FetchJAV `llm_translation.py` | 5 | done（子代理 `port/subtitle-llm` 1c557ea，合併 01e13b6） |
| `remaining-sites` | 其餘站點（HanimeTV、TnaFlix、91Porn、JavDB） | 6 | done（9 個站點 adapter 全部完成，134 tests） |
| `docker-headless` | 兩邊的 Docker／CLI 模式 | 6 | open |
| `i18n` | UAV `i18n/`；FetchJAV `locales.py`、`site_i18n.py` | 6 | open |
| `updater` | UAV `core/updater.py`；FetchJAV `updater.py` | 6 | claimed by this session 2026-12-21（Tauri updater＋簽章金鑰完成，待公開 repo） |
| `installer-updater` | 新功能：NSIS／MSI 安裝包、每使用者安裝、自動更新簽章 | 6 | claimed by this session 2026-12-21（安裝包與簽章設定完成） |

## 未決問題

- 字幕功能是否保留？（ADR-006 預設保留，Phase 5）
- 舊版資料是否需要匯入？（ADR-005 目前不做）

## 不在範圍（現階段）

- macOS／Linux 的打包與驗證
- 已失效站點的 adapter
- 舊 Python 設定檔的無痛移轉
