import { invoke } from "@tauri-apps/api/core";
import { getVersion } from "@tauri-apps/api/app";
import { readText } from "@tauri-apps/plugin-clipboard-manager";
import {
  isPermissionGranted,
  requestPermission,
  sendNotification,
} from "@tauri-apps/plugin-notification";
import type Hls from "hls.js";

import { applyLanguage, currentLang, setLanguage, t } from "./i18n";

interface JobSnapshot {
  id: string;
  url: string;
  state: "queued" | "running" | "completed" | "failed" | "cancelled";
  completed: number;
  total: number;
  bytes: number;
  speed_bps: number;
  output: string | null;
  error: string | null;
}

type Filter = "all" | "active" | "done" | "failed";

const form = document.querySelector<HTMLFormElement>("#download-form")!;
const urlInput = document.querySelector<HTMLInputElement>("#url")!;
const qualitySelect = document.querySelector<HTMLSelectElement>("#quality")!;
const workersInput = document.querySelector<HTMLInputElement>("#workers")!;
const nameInput = document.querySelector<HTMLInputElement>("#name")!;
const formMessage = document.querySelector<HTMLElement>("#form-message")!;
const jobsContainer = document.querySelector<HTMLElement>("#jobs")!;
const jobCount = document.querySelector<HTMLElement>("#job-count")!;
const filters = document.querySelector<HTMLElement>("#filters")!;
const outputRoot = document.querySelector<HTMLElement>("#output-root")!;
const subtitleQuery = document.querySelector<HTMLInputElement>("#subtitle-query")!;
const subtitleLanguage = document.querySelector<HTMLSelectElement>("#subtitle-language")!;
const subtitleName = document.querySelector<HTMLInputElement>("#subtitle-name")!;
const subtitleButton = document.querySelector<HTMLButtonElement>("#subtitle-button")!;
const subtitleMessage = document.querySelector<HTMLElement>("#subtitle-message")!;
const historyContainer = document.querySelector<HTMLElement>("#history")!;
const clearHistoryButton = document.querySelector<HTMLButtonElement>("#clear-history")!;
const cancelAllButton = document.querySelector<HTMLButtonElement>("#cancel-all")!;
const clearFinishedButton = document.querySelector<HTMLButtonElement>("#clear-finished")!;
const browseUrl = document.querySelector<HTMLInputElement>("#browse-query")!;
const browseSection = document.querySelector<HTMLSelectElement>("#browse-section")!;
const browseButton = document.querySelector<HTMLButtonElement>("#browse-button")!;
const browseMessage = document.querySelector<HTMLElement>("#browse-message")!;
const browseResults = document.querySelector<HTMLElement>("#browse-results")!;
const watchUrl = document.querySelector<HTMLInputElement>("#watch-url")!;
const watchInterval = document.querySelector<HTMLInputElement>("#watch-interval")!;
const watchQuality = document.querySelector<HTMLSelectElement>("#watch-quality")!;
const watchAdd = document.querySelector<HTMLButtonElement>("#watch-add")!;
const watchCheck = document.querySelector<HTMLButtonElement>("#watch-check")!;
const watchMessage = document.querySelector<HTMLElement>("#watch-message")!;
const watchTargets = document.querySelector<HTMLElement>("#watch-targets")!;
const settingsOutput = document.querySelector<HTMLInputElement>("#settings-output")!;
const settingsWorkers = document.querySelector<HTMLInputElement>("#settings-workers")!;
const settingsConcurrent = document.querySelector<HTMLInputElement>("#settings-concurrent")!;
const settingsQuality = document.querySelector<HTMLSelectElement>("#settings-quality")!;
const settingsProxy = document.querySelector<HTMLInputElement>("#settings-proxy")!;
const settingsProxyMode = document.querySelector<HTMLSelectElement>("#settings-proxy-mode")!;
const settingsSubtitleEnabled = document.querySelector<HTMLSelectElement>("#settings-subtitle-enabled")!;
const settingsSubtitleLanguages = document.querySelector<HTMLInputElement>("#settings-subtitle-languages")!;
const settingsSubtitleTranslation = document.querySelector<HTMLSelectElement>("#settings-subtitle-translation")!;
const settingsSubtitleProvider = document.querySelector<HTMLSelectElement>("#settings-subtitle-provider")!;
const settingsSubtitleModel = document.querySelector<HTMLInputElement>("#settings-subtitle-model")!;
const settingsSubtitleTarget = document.querySelector<HTMLSelectElement>("#settings-subtitle-target")!;
const settingsFilenameMode = document.querySelector<HTMLSelectElement>("#settings-filename-mode")!;
const settingsSpeed = document.querySelector<HTMLInputElement>("#settings-speed")!;
const settingsSave = document.querySelector<HTMLButtonElement>("#settings-save")!;
const settingsMessage = document.querySelector<HTMLElement>("#settings-message")!;
const cfHost = document.querySelector<HTMLInputElement>("#cf-host")!;
const cfCookie = document.querySelector<HTMLInputElement>("#cf-cookie")!;
const cfUserAgent = document.querySelector<HTMLInputElement>("#cf-ua")!;
const cfAdd = document.querySelector<HTMLButtonElement>("#cf-add")!;
const cfOpen = document.querySelector<HTMLButtonElement>("#cf-open")!;
const cfCapture = document.querySelector<HTMLButtonElement>("#cf-capture")!;
const cfList = document.querySelector<HTMLElement>("#cf-list")!;

interface CfOverride {
  host: string;
  cookie: string;
  user_agent: string | null;
}

interface SettingsView {
  output_root: string;
  workers: number;
  concurrent_jobs: number;
  quality: string;
  proxy: string | null;
  proxy_mode: string;
  update_endpoint: string | null;
  speed_limit_kbps: number;
  subtitle_enabled: boolean;
  subtitle_languages: string[];
  subtitle_translation: string;
  subtitle_provider: string;
  subtitle_model: string;
  subtitle_target: string;
  filename_mode: string;
  cf_overrides: CfOverride[];
}

const STATE_LABELS: Record<JobSnapshot["state"], string> = {
  queued: "排隊中",
  running: "下載中",
  completed: "完成",
  failed: "失敗",
  cancelled: "已取消",
};

// 狀態標籤要跟著語言切換。
function stateLabel(state: JobSnapshot["state"]): string {
  return t(STATE_LABELS[state]);
}

const languageSelect = document.querySelector<HTMLSelectElement>("#language")!;
// `?lang=ja` 方便測試（會像使用者手動切換一樣記住）。
const queryLang = new URLSearchParams(location.search).get("lang");
if (queryLang && ["zh", "en", "zh-Hans", "ja", "ko"].includes(queryLang)) {
  setLanguage(queryLang as typeof currentLang);
}
languageSelect.value = currentLang;
languageSelect.addEventListener("change", () => {
  setLanguage(languageSelect.value as typeof currentLang);
  renderJobs();
  renderHistoryEntries();
});
applyLanguage();

let currentFilter: Filter = "all";
let currentJobs: JobSnapshot[] = [];

function matchesFilter(job: JobSnapshot, filter: Filter): boolean {
  switch (filter) {
    case "active":
      return job.state === "queued" || job.state === "running";
    case "done":
      return job.state === "completed";
    case "failed":
      return job.state === "failed" || job.state === "cancelled";
    default:
      return true;
  }
}

form.addEventListener("submit", async (event) => {
  event.preventDefault();
  const url = urlInput.value.trim();
  if (!url) {
    return;
  }
  formMessage.textContent = "加入中…";
  try {
    const id = await invoke<string>("enqueue_download", {
      url,
      quality: qualitySelect.value,
      workers: Number(workersInput.value) || 4,
      name: nameInput.value.trim() || null,
    });
    formMessage.textContent = `已加入 ${id}`;
    urlInput.value = "";
    nameInput.value = "";
    await refresh();
  } catch (error) {
    formMessage.textContent = String(error);
  }
});

filters.addEventListener("click", (event) => {
  const target = event.target as HTMLElement | null;
  const chip = target?.closest<HTMLButtonElement>(".chip");
  if (!chip) {
    return;
  }
  currentFilter = (chip.dataset.filter as Filter | undefined) ?? "all";
  for (const element of filters.querySelectorAll(".chip")) {
    element.classList.toggle("active", element === chip);
  }
  renderJobs();
});

async function cancel(jobId: string): Promise<void> {
  await invoke<boolean>("cancel_job", { jobId });
  await refresh();
}

cancelAllButton.addEventListener("click", async () => {
  cancelAllButton.disabled = true;
  try {
    await invoke<number>("cancel_all_jobs");
    await refresh();
  } finally {
    cancelAllButton.disabled = false;
  }
});

clearFinishedButton.addEventListener("click", async () => {
  clearFinishedButton.disabled = true;
  try {
    await invoke<number>("clear_finished_jobs");
    await refresh();
  } finally {
    clearFinishedButton.disabled = false;
  }
});

async function fetchSubtitle(): Promise<void> {
  const query = subtitleQuery.value.trim();
  if (!query) {
    subtitleMessage.textContent = "請先輸入番號或標題";
    return;
  }
  subtitleButton.disabled = true;
  subtitleMessage.textContent = "搜尋中…";
  try {
    const outcome = await invoke<{
      path: string;
      provider: string;
      language: string;
      cue_count: number;
    }>("fetch_subtitle", {
      query,
      language: subtitleLanguage.value || null,
      baseName: subtitleName.value.trim() || null,
    });
    subtitleMessage.textContent = `${outcome.provider} · ${outcome.language} · ${outcome.cue_count} cue → ${outcome.path}`;
    // 下載好的字幕可以直接載入播放器。
    playerSubtitlePath.value = outcome.path;
  } catch (error) {
    subtitleMessage.textContent = String(error);
  } finally {
    subtitleButton.disabled = false;
  }
}

subtitleButton.addEventListener("click", () => void fetchSubtitle());

// ── 字幕翻譯（LLM） ─────────────────────────────────────────

const translatePath = document.querySelector<HTMLInputElement>("#translate-path")!;
const translateProvider = document.querySelector<HTMLSelectElement>("#translate-provider")!;
const translateTarget = document.querySelector<HTMLSelectElement>("#translate-target")!;
const translateModel = document.querySelector<HTMLInputElement>("#translate-model")!;
const translateKey = document.querySelector<HTMLInputElement>("#translate-key")!;
const translateEndpoint = document.querySelector<HTMLInputElement>("#translate-endpoint")!;
const translateButton = document.querySelector<HTMLButtonElement>("#translate-button")!;
const translateMessage = document.querySelector<HTMLElement>("#translate-message")!;

translateButton.addEventListener("click", async () => {
  const path = translatePath.value.trim();
  if (!path) {
    translateMessage.textContent = "請先輸入字幕檔路徑";
    return;
  }
  translateButton.disabled = true;
  translateMessage.textContent = "翻譯中…";
  try {
    const written = await invoke<string>("translate_subtitle", {
      path,
      provider: translateProvider.value,
      model: translateModel.value.trim() || null,
      apiKey: translateKey.value || null,
      target: translateTarget.value,
      source: null,
      endpoint: translateEndpoint.value.trim() || null,
    });
    translateMessage.textContent = `已寫出 ${written}`;
  } catch (error) {
    translateMessage.textContent = String(error);
  } finally {
    translateButton.disabled = false;
  }
});

function renderJob(job: JobSnapshot): HTMLElement {
  const card = document.createElement("article");
  card.className = `job ${job.state}`;

  const head = document.createElement("div");
  head.className = "job-head";

  const title = document.createElement("div");
  title.className = "job-title";
  const id = document.createElement("strong");
  id.textContent = job.id;
  const state = document.createElement("span");
  state.className = "state";
  state.textContent = stateLabel(job.state);
  title.append(id, state);

  const actions = document.createElement("div");
  actions.className = "job-actions";
  if (job.state === "queued" || job.state === "running") {
    const button = document.createElement("button");
    button.className = "ghost";
    button.textContent = "取消";
    button.addEventListener("click", () => void cancel(job.id));
    actions.append(button);
  } else {
    if (job.state === "failed" || job.state === "cancelled") {
      const retry = document.createElement("button");
      retry.className = "ghost";
      retry.textContent = "重試";
      retry.addEventListener("click", async () => {
        retry.disabled = true;
        await invoke<string | null>("retry_job", { jobId: job.id });
        await refresh();
      });
      actions.append(retry);
    }
    const remove = document.createElement("button");
    remove.className = "ghost";
    remove.textContent = "移除";
    remove.addEventListener("click", async () => {
      remove.disabled = true;
      await invoke<boolean>("remove_job", { jobId: job.id });
      await refresh();
    });
    actions.append(remove);
  }
  head.append(title, actions);

  const url = document.createElement("p");
  url.className = "url";
  url.textContent = job.url;

  const track = document.createElement("div");
  track.className = "track";
  const fill = document.createElement("div");
  fill.className = "fill";
  const percent = job.total > 0 ? Math.min(100, Math.round((job.completed / job.total) * 100)) : 0;
  fill.style.width = `${percent}%`;
  track.append(fill);

  const meta = document.createElement("p");
  meta.className = "meta";
  const parts = [
    job.total > 0 ? `${job.completed}/${job.total} 分段（${percent}%）` : "準備中",
    `${(job.bytes / 1024 / 1024).toFixed(1)} MB`,
  ];
  if (job.state === "running" && job.speed_bps > 0) {
    parts.push(`${(job.speed_bps / 1024 / 1024).toFixed(2)} MB/s`);
  }
  if (job.output) {
    parts.push(job.output);
  }
  if (job.error) {
    parts.push(job.error);
  }
  meta.textContent = parts.join(" · ");

  card.append(head, url, track, meta);
  return card;
}

function renderJobs(): void {
  const visible = currentJobs.filter((job) => matchesFilter(job, currentFilter));
  if (visible.length === 0) {
    const empty = document.createElement("p");
    empty.className = "empty";
    empty.textContent =
      currentJobs.length === 0 ? "目前沒有工作。" : "這個篩選沒有工作。";
    jobsContainer.replaceChildren(empty);
    return;
  }
  jobsContainer.replaceChildren(...visible.map(renderJob));
}

function renderSummary(): void {
  const active = currentJobs.filter((job) => matchesFilter(job, "active")).length;
  const done = currentJobs.filter((job) => job.state === "completed").length;
  const failed = currentJobs.filter((job) => matchesFilter(job, "failed")).length;
  const parts = [];
  if (active > 0) {
    parts.push(`${active} 進行中`);
  }
  if (done > 0) {
    parts.push(`${done} 完成`);
  }
  if (failed > 0) {
    parts.push(`${failed} 失敗`);
  }
  jobCount.textContent = parts.join(" · ");
}

async function refresh(): Promise<void> {
  try {
    currentJobs = await invoke<JobSnapshot[]>("list_jobs");
    renderSummary();
    renderJobs();
    notifyFinished();
  } catch (error) {
    formMessage.textContent = String(error);
  }
}

// ── 完成通知 ─────────────────────────────────────────────────

/** 已通知過的工作；null 表示還沒完成第一次載入。 */
let notifiedJobs: Set<string> | null = null;

/// 有新完成的工作時發系統通知（第一次載入不通知既有項目）。
function notifyFinished(): void {
  const completed = currentJobs.filter((job) => job.state === "completed");
  if (notifiedJobs === null) {
    notifiedJobs = new Set(completed.map((job) => job.id));
    return;
  }
  for (const job of completed) {
    if (notifiedJobs.has(job.id)) {
      continue;
    }
    notifiedJobs.add(job.id);
    void notify("下載完成", job.output ?? job.url);
  }
}

async function notify(title: string, body: string): Promise<void> {
  try {
    let granted = await isPermissionGranted();
    if (!granted) {
      granted = (await requestPermission()) === "granted";
    }
    if (granted) {
      sendNotification({ title, body });
    }
  } catch {
    // 系統不支援通知時忽略。
  }
}

async function loadSettings(): Promise<void> {
  try {
    applySettings(await invoke<SettingsView>("get_settings"));
  } catch (error) {
    outputRoot.textContent = String(error);
  }
}

function applySettings(settings: SettingsView): void {
  outputRoot.textContent = settings.output_root;
  workersInput.value = String(settings.workers);
  qualitySelect.value = settings.quality;
  settingsOutput.value = settings.output_root;
  settingsWorkers.value = String(settings.workers);
  settingsConcurrent.value = String(settings.concurrent_jobs);
  settingsQuality.value = settings.quality;
  settingsProxy.value = settings.proxy ?? "";
  settingsProxyMode.value = settings.proxy_mode;
  settingsSubtitleEnabled.value = settings.subtitle_enabled ? "on" : "off";
  settingsSubtitleLanguages.value = settings.subtitle_languages.join(",");
  settingsSubtitleTranslation.value = settings.subtitle_translation;
  settingsSubtitleProvider.value = settings.subtitle_provider;
  settingsSubtitleModel.value = settings.subtitle_model;
  settingsSubtitleTarget.value = settings.subtitle_target;
  settingsFilenameMode.value = settings.filename_mode;
  // 翻譯卡片沿用設定頁的預設值。
  translateProvider.value = settings.subtitle_provider;
  translateTarget.value = settings.subtitle_target;
  if (settings.subtitle_model && !translateModel.value) {
    translateModel.value = settings.subtitle_model;
  }
  settingsSpeed.value = String(settings.speed_limit_kbps);
  renderCfOverrides(settings.cf_overrides);
}

// 憑證只顯示長度／前綴，不顯示完整值。
function maskSecret(value: string): string {
  if (!value) {
    return "（空）";
  }
  if (value.length <= 12) {
    return `（已設定，${value.length} 字元）`;
  }
  return `${value.slice(0, 6)}…（${value.length} 字元）`;
}

function renderCfOverrides(overrides: CfOverride[]): void {
  if (overrides.length === 0) {
    const empty = document.createElement("p");
    empty.className = "empty";
    empty.textContent = "沒有 clearance 設定。";
    cfList.replaceChildren(empty);
    return;
  }
  cfList.replaceChildren(
    ...overrides.map((override) => {
      const card = document.createElement("article");
      card.className = "job";
      const head = document.createElement("div");
      head.className = "job-head";
      const title = document.createElement("div");
      title.className = "job-title";
      const host = document.createElement("strong");
      host.textContent = override.host;
      title.append(host);
      const remove = document.createElement("button");
      remove.type = "button";
      remove.className = "ghost";
      remove.textContent = "移除";
      remove.addEventListener("click", async () => {
        applySettings(await invoke<SettingsView>("remove_cf_override", { host: override.host }));
      });
      head.append(title, remove);
      const meta = document.createElement("p");
      meta.className = "meta";
      meta.textContent = [
        `Cookie: ${maskSecret(override.cookie)}`,
        override.user_agent ? `UA: ${override.user_agent}` : "UA: 未指定",
      ].join(" · ");
      card.append(head, meta);
      return card;
    }),
  );
}

settingsSave.addEventListener("click", async () => {
  settingsMessage.textContent = "儲存中…";
  try {
    const settings = await invoke<SettingsView>("save_settings", {
      settings: {
        output_root: settingsOutput.value,
        workers: Number(settingsWorkers.value) || 4,
        concurrentJobs: Number(settingsConcurrent.value) || 2,
        quality: settingsQuality.value,
        proxy: settingsProxy.value,
        proxyMode: settingsProxyMode.value,
        speedLimitKbps: Number(settingsSpeed.value) || 0,
        subtitleEnabled: settingsSubtitleEnabled.value === "on",
        subtitleLanguages: settingsSubtitleLanguages.value
          .split(",")
          .map((language) => language.trim())
          .filter(Boolean),
        subtitleTranslation: settingsSubtitleTranslation.value,
        subtitleProvider: settingsSubtitleProvider.value,
        subtitleModel: settingsSubtitleModel.value.trim(),
        subtitleTarget: settingsSubtitleTarget.value,
        filenameMode: settingsFilenameMode.value,
      },
    });
    applySettings(settings);
    settingsMessage.textContent = "已儲存";
  } catch (error) {
    settingsMessage.textContent = String(error);
  }
});

cfAdd.addEventListener("click", async () => {
  try {
    applySettings(
      await invoke<SettingsView>("set_cf_override", {
        host: cfHost.value,
        cookie: cfCookie.value,
        userAgent: cfUserAgent.value.trim() || null,
      }),
    );
    cfCookie.value = "";
    cfUserAgent.value = "";
  } catch (error) {
    settingsMessage.textContent = String(error);
  }
});

// 在獨立視窗通過 Cloudflare 驗證，再把 WebView 的 cookie 擷取回來。
cfOpen.addEventListener("click", async () => {
  const host = cfHost.value.trim();
  if (!host) {
    settingsMessage.textContent = "請先輸入 Host";
    return;
  }
  try {
    await invoke("open_login_window", { url: `https://${host}/` });
    settingsMessage.textContent = "在開啟的視窗完成驗證後，按「擷取 Cookie」";
  } catch (error) {
    settingsMessage.textContent = String(error);
  }
});

cfCapture.addEventListener("click", async () => {
  try {
    applySettings(
      await invoke<SettingsView>("capture_login_cookies", { host: cfHost.value }),
    );
    settingsMessage.textContent = "已擷取並套用";
  } catch (error) {
    settingsMessage.textContent = String(error);
  }
});

void loadSettings();
void refresh();
window.setInterval(() => {
  void refresh();
  // 新產生的節點是中文，套用目前語言。
  applyLanguage();
}, 1000);

// ── 下載歷史 ───────────────────────────────────────────────────

interface HistoryEntry {
  id: string;
  url: string;
  state: string;
  output: string | null;
  bytes: number;
  segments: number;
  finished_at: number;
}

const HISTORY_LABELS: Record<string, string> = {
  completed: "完成",
  failed: "失敗",
  cancelled: "已取消",
};

function renderHistoryEntry(entry: HistoryEntry): HTMLElement {
  const card = document.createElement("article");
  card.className = `job ${entry.state}`;

  const head = document.createElement("div");
  head.className = "job-head";
  const title = document.createElement("div");
  title.className = "job-title";
  const id = document.createElement("strong");
  id.textContent = entry.id;
  const state = document.createElement("span");
  state.className = "state";
  state.textContent = HISTORY_LABELS[entry.state] ?? entry.state;
  title.append(id, state);
  head.append(title);

  const url = document.createElement("p");
  url.className = "url";
  url.textContent = entry.url;

  const meta = document.createElement("p");
  meta.className = "meta";
  const parts = [
    new Date(entry.finished_at * 1000).toLocaleString(),
    `${(entry.bytes / 1024 / 1024).toFixed(1)} MB`,
    `${entry.segments} 分段`,
  ];
  if (entry.output) {
    parts.push(entry.output);
  }
  meta.textContent = parts.join(" · ");

  card.append(head, url, meta);
  return card;
}

let historyEntries: HistoryEntry[] = [];

function renderHistoryEntries(): void {
  if (historyEntries.length === 0) {
    const empty = document.createElement("p");
    empty.className = "empty";
    empty.textContent = "還沒有紀錄。";
    historyContainer.replaceChildren(empty);
    return;
  }
  historyContainer.replaceChildren(
    ...historyEntries.slice(0, 50).map(renderHistoryEntry),
  );
}

async function refreshHistory(): Promise<void> {
  try {
    historyEntries = await invoke<HistoryEntry[]>("list_history");
    renderHistoryEntries();
  } catch (error) {
    subtitleMessage.textContent = String(error);
  }
}

clearHistoryButton.addEventListener("click", async () => {
  try {
    await invoke("clear_history");
    await refreshHistory();
  } catch (error) {
    subtitleMessage.textContent = String(error);
  }
});

void refreshHistory();
window.setInterval(() => void refreshHistory(), 5000);

// ── 觀看歷史 ────────────────────────────────────────────────

interface ViewEntry {
  url: string;
  title: string | null;
  viewed_at: number;
}

const viewHistoryContainer = document.querySelector<HTMLElement>("#view-history")!;
const clearViewHistoryButton = document.querySelector<HTMLButtonElement>("#clear-view-history")!;

function renderViewEntry(entry: ViewEntry): HTMLElement {
  const card = document.createElement("article");
  card.className = "job";
  const head = document.createElement("div");
  head.className = "job-head";
  const title = document.createElement("div");
  title.className = "job-title";
  const name = document.createElement("strong");
  name.textContent = entry.title ?? entry.url;
  const when = document.createElement("span");
  when.className = "state";
  when.textContent = new Date(entry.viewed_at * 1000).toLocaleString();
  title.append(name, when);
  const open = document.createElement("button");
  open.type = "button";
  open.className = "ghost";
  open.textContent = "帶入";
  open.addEventListener("click", () => {
    urlInput.value = entry.url;
    switchTab("download");
  });
  head.append(title, open);
  const url = document.createElement("p");
  url.className = "url";
  url.textContent = entry.url;
  card.append(head, url);
  return card;
}

async function refreshViewHistory(): Promise<void> {
  try {
    const items = await invoke<ViewEntry[]>("list_view_history");
    if (items.length === 0) {
      const empty = document.createElement("p");
      empty.className = "empty";
      empty.textContent = "還沒有觀看紀錄。";
      viewHistoryContainer.replaceChildren(empty);
      return;
    }
    viewHistoryContainer.replaceChildren(...items.map(renderViewEntry));
  } catch (error) {
    viewHistoryContainer.textContent = String(error);
  }
}

clearViewHistoryButton.addEventListener("click", async () => {
  try {
    await invoke("clear_view_history");
    await refreshViewHistory();
  } catch (error) {
    viewHistoryContainer.textContent = String(error);
  }
});

void refreshViewHistory();
window.setInterval(() => void refreshViewHistory(), 5000);

// ── 瀏覽列表 ──────────────────────────────────────────────────

interface ListingItem {
  url: string;
  title: string;
  cover: string | null;
  duration: string | null;
  date: string | null;
}

function renderListingItem(item: ListingItem, site?: string): HTMLElement {
  const card = document.createElement("article");
  card.className = "video-card";

  if (item.cover) {
    const image = document.createElement("img");
    image.loading = "lazy";
    image.src = item.cover;
    image.alt = item.title;
    card.append(image);
  } else {
    const placeholder = document.createElement("div");
    placeholder.className = "cover-placeholder";
    placeholder.textContent = "無封面";
    card.append(placeholder);
  }

  const body = document.createElement("div");
  body.className = "video-body";
  if (site) {
    const badge = document.createElement("span");
    badge.className = "site-badge";
    badge.textContent = site;
    body.append(badge);
  }
  const title = document.createElement("p");
  title.className = "video-title";
  title.textContent = item.title;
  title.title = item.title;
  // 點封面或標題：跳到下載頁，自動載入資訊與預覽。
  const openDetail = () => {
    urlInput.value = item.url;
    switchTab("download");
    metadataButton.click();
    previewButton.click();
  };
  title.addEventListener("click", openDetail);
  if (item.cover) {
    card.querySelector("img")?.addEventListener("click", openDetail);
  }
  const meta = document.createElement("p");
  meta.className = "meta";
  meta.textContent = [item.duration, item.date].filter(Boolean).join(" · ");
  const button = document.createElement("button");
  button.type = "button";
  button.className = "ghost";
  button.textContent = "下載";
  button.addEventListener("click", async () => {
    button.disabled = true;
    try {
      const id = await invoke<string>("enqueue_download", {
        url: item.url,
        quality: qualitySelect.value,
        workers: Number(workersInput.value) || 4,
        name: null,
      });
      button.textContent = id;
      await refresh();
    } catch (error) {
      button.textContent = String(error);
      button.disabled = false;
    }
  });

  const bookmark = document.createElement("button");
  bookmark.type = "button";
  bookmark.className = "ghost";
  bookmark.textContent = "書籤";
  bookmark.addEventListener("click", async () => {
    try {
      const added = await invoke<boolean>("add_bookmark", {
        url: item.url,
        title: item.title,
        cover: item.cover,
      });
      bookmark.textContent = added ? "已加入" : "已在書籤";
      bookmark.disabled = true;
      await refreshBookmarks();
    } catch (error) {
      bookmark.textContent = String(error);
    }
  });

  const select = document.createElement("label");
  select.className = "select-toggle";
  const checkbox = document.createElement("input");
  checkbox.type = "checkbox";
  checkbox.dataset.selectUrl = item.url;
  checkbox.checked = selected.has(item.url);
  checkbox.addEventListener("change", () => {
    if (checkbox.checked) {
      selected.add(item.url);
    } else {
      selected.delete(item.url);
    }
    updateSelectionUi();
  });
  select.append(checkbox, "選取");

  const actions = document.createElement("div");
  actions.className = "job-actions";
  actions.append(select, button, bookmark);

  body.append(title, meta, actions);
  card.append(body);
  return card;
}

let browseSeq = 0;
let currentBaseUrl: string | null = null;
let currentPage = 1;
let hasNextPage = false;

const pagePrevButtons = document.querySelectorAll<HTMLButtonElement>(".page-prev");
const pageNextButtons = document.querySelectorAll<HTMLButtonElement>(".page-next");
const pageLabels = document.querySelectorAll<HTMLElement>(".page-label");

/// 更新分頁列（上下兩組一起）：頁碼、上一頁／下一頁是否可用。
function updatePager(): void {
  pageLabels.forEach((label) => {
    label.textContent = `第 ${currentPage} 頁`;
  });
  pagePrevButtons.forEach((button) => {
    button.disabled = currentPage <= 1;
  });
  pageNextButtons.forEach((button) => {
    button.disabled = !hasNextPage;
  });
}

async function browseAt(url: string, page = 1): Promise<void> {
  const seq = ++browseSeq;
  browseButton.disabled = true;
  browseMessage.textContent = "載入中…";
  try {
    const items = await invoke<ListingItem[]>("browse_page", { url, page });
    if (seq !== browseSeq) {
      return; // 使用者已切換到別的站點／分類，丟棄過期結果。
    }
    if (page === 1) {
      currentBaseUrl = url;
    }
    currentPage = page;
    // 對照原版：一頁有 12 部以上就假設還有下一頁。
    hasNextPage = items.length >= 12;
    currentItems = items;
    selected.clear();
    updateSelectionUi();
    updatePager();
    browseMessage.textContent = `找到 ${items.length} 部影片`;
    browseResults.replaceChildren(...items.map((item) => renderListingItem(item)));
    layoutCards(browseResults, items.length);
  } catch (error) {
    if (seq === browseSeq) {
      browseMessage.textContent = String(error);
    }
  } finally {
    if (seq === browseSeq) {
      browseButton.disabled = false;
    }
  }
}

pagePrevButtons.forEach((button) =>
  button.addEventListener("click", () => {
    if (currentBaseUrl && currentPage > 1) {
      void browseAt(currentBaseUrl, currentPage - 1);
    }
  }),
);
pageNextButtons.forEach((button) =>
  button.addEventListener("click", () => {
    if (currentBaseUrl && hasNextPage) {
      void browseAt(currentBaseUrl, currentPage + 1);
    }
  }),
);

/// 自動排版：欄數依視窗寬度決定，但優先選能整除卡片數的欄數，避免最後一排留空。
function layoutCards(container: HTMLElement, count: number): void {
  const gap = 16;
  const minWidth = 230;
  const width = container.clientWidth || 1200;
  const maxColumns = Math.max(1, Math.floor((width + gap) / (minWidth + gap)));
  let columns = maxColumns;
  if (count > 0) {
    for (let candidate = maxColumns; candidate >= 2; candidate -= 1) {
      if (count % candidate === 0) {
        columns = candidate;
        break;
      }
    }
  }
  container.style.gridTemplateColumns = `repeat(${columns}, minmax(0, 1fr))`;
}

window.addEventListener("resize", () => layoutCards(browseResults, currentItems.length));

async function browse(): Promise<void> {
  const query = browseUrl.value.trim();
  if (selectedSite === "ALL") {
    if (!query) {
      browseMessage.textContent = "請輸入關鍵字";
      return;
    }
    await browseAll(query);
    return;
  }
  let url = browseSection.value;
  if (query) {
    if (!searchTemplate) {
      browseMessage.textContent = `${selectedSite} 沒有搜尋功能`;
      return;
    }
    url = searchTemplate.replace("{query}", encodeURIComponent(query));
  }
  if (!url) {
    browseMessage.textContent = "請選擇分類或輸入關鍵字";
    return;
  }
  await browseAt(url);
}

// ── 跨站搜尋 ────────────────────────────────────────────────

interface SearchAllView {
  site: string;
  items: ListingItem[];
  error: string | null;
}

async function browseAll(query: string): Promise<void> {
  const seq = ++browseSeq;
  browseButton.disabled = true;
  browseMessage.textContent = "搜尋全部站點…";
  try {
    const groups = await invoke<SearchAllView[]>("browse_search_all", { query });
    if (seq !== browseSeq) {
      return;
    }
    currentItems = groups.flatMap((group) => group.items);
    selected.clear();
    updateSelectionUi();
    currentBaseUrl = null;
    currentPage = 1;
    hasNextPage = false;
    updatePager();
    const failures = groups.filter((group) => group.error);
    browseMessage.textContent =
      `找到 ${currentItems.length} 部影片` +
      (failures.length > 0 ? `（${failures.length} 站失敗）` : "");
    browseResults.replaceChildren(
      ...groups.flatMap((group) =>
        group.items.map((item) => renderListingItem(item, group.site)),
      ),
    );
    layoutCards(browseResults, currentItems.length);
  } catch (error) {
    if (seq === browseSeq) {
      browseMessage.textContent = String(error);
    }
  } finally {
    if (seq === browseSeq) {
      browseButton.disabled = false;
    }
  }
}

browseButton.addEventListener("click", () => void browse());
// 換分類就直接載入，不必再按「搜尋」。
browseSection.addEventListener("change", () => void browse());

// ── 監控 ──────────────────────────────────────────────────────

interface WatchTarget {
  id: string;
  listing_url: string;
  interval_minutes: number;
  quality: string;
  enabled: boolean;
  last_checked: number;
  last_error: string | null;
}

function renderWatchTarget(target: WatchTarget): HTMLElement {
  const card = document.createElement("article");
  card.className = `job ${target.enabled ? "running" : "cancelled"}`;

  const head = document.createElement("div");
  head.className = "job-head";
  const title = document.createElement("div");
  title.className = "job-title";
  const id = document.createElement("strong");
  id.textContent = target.id;
  const state = document.createElement("span");
  state.className = "state";
  state.textContent = target.enabled ? "監控中" : "已停用";
  title.append(id, state);

  const actions = document.createElement("div");
  actions.className = "job-actions";
  const toggle = document.createElement("button");
  toggle.type = "button";
  toggle.className = "ghost";
  toggle.textContent = target.enabled ? "停用" : "啟用";
  toggle.addEventListener("click", async () => {
    await invoke("set_watch_enabled", { id: target.id, enabled: !target.enabled });
    await refreshWatchTargets();
  });
  const remove = document.createElement("button");
  remove.type = "button";
  remove.className = "ghost";
  remove.textContent = "移除";
  remove.addEventListener("click", async () => {
    await invoke("remove_watch_target", { id: target.id });
    await refreshWatchTargets();
  });
  actions.append(toggle, remove);
  head.append(title, actions);

  const url = document.createElement("p");
  url.className = "url";
  url.textContent = target.listing_url;

  const meta = document.createElement("p");
  meta.className = "meta";
  const parts = [
    `每 ${target.interval_minutes} 分鐘`,
    target.last_checked > 0
      ? `上次檢查 ${new Date(target.last_checked * 1000).toLocaleString()}`
      : "尚未檢查",
  ];
  if (target.last_error) {
    parts.push(target.last_error);
  }
  meta.textContent = parts.join(" · ");

  card.append(head, url, meta);
  return card;
}

async function refreshWatchTargets(): Promise<void> {
  try {
    const targets = await invoke<WatchTarget[]>("list_watch_targets");
    if (targets.length === 0) {
      const empty = document.createElement("p");
      empty.className = "empty";
      empty.textContent = "還沒有監控目標。";
      watchTargets.replaceChildren(empty);
      return;
    }
    watchTargets.replaceChildren(...targets.map(renderWatchTarget));
  } catch (error) {
    watchMessage.textContent = String(error);
  }
}

watchAdd.addEventListener("click", async () => {
  const url = watchUrl.value.trim();
  if (!url) {
    watchMessage.textContent = "請輸入列表頁網址";
    return;
  }
  try {
    await invoke("add_watch_target", {
      url,
      intervalMinutes: Number(watchInterval.value) || 60,
      quality: watchQuality.value,
    });
    watchUrl.value = "";
    watchMessage.textContent = "已加入";
    await refreshWatchTargets();
  } catch (error) {
    watchMessage.textContent = String(error);
  }
});

watchCheck.addEventListener("click", async () => {
  watchCheck.disabled = true;
  watchMessage.textContent = "檢查中…";
  try {
    const report = await invoke<{
      checked: number;
      new_videos: number;
      enqueued: string[];
      errors: string[];
    } | null>("check_watch_now");
    if (report === null) {
      watchMessage.textContent = "已有掃描進行中";
    } else {
      watchMessage.textContent = `檢查 ${report.checked} 個目標，新增 ${report.new_videos} 部，排入 ${report.enqueued.length} 個工作${report.errors.length > 0 ? `，${report.errors.length} 個錯誤` : ""}`;
    }
    await refreshWatchTargets();
    await refresh();
  } catch (error) {
    watchMessage.textContent = String(error);
  } finally {
    watchCheck.disabled = false;
  }
});

void refreshWatchTargets();
window.setInterval(() => void refreshWatchTargets(), 10000);

// ── 導覽與狀態列 ──────────────────────────────────────────────

const statusText = document.querySelector<HTMLElement>("#status-text")!;
const tabs = document.querySelectorAll<HTMLButtonElement>("[data-tab]");
const panels = document.querySelectorAll<HTMLElement>("[data-panel]");

/// 切換分頁（導覽列與卡片點擊共用）。
function switchTab(name: string): void {
  for (const tab of tabs) {
    tab.classList.toggle("active", tab.dataset.tab === name);
  }
  for (const panel of panels) {
    panel.classList.toggle("active", panel.dataset.panel === name);
  }
  // 離開下載頁就暫停預覽播放（querySelector 避免初始化順序問題）。
  if (name !== "download") {
    document.querySelector<HTMLVideoElement>("#preview-player")?.pause();
  }
}

for (const tab of tabs) {
  tab.addEventListener("click", () => switchTab(tab.dataset.tab ?? "browse"));
}

const sitePills = document.querySelectorAll<HTMLButtonElement>("[data-site]");
let selectedSite = "JableTV";
let searchTemplate: string | null = null;

interface SiteCatalog {
  sections: { label: string; url: string }[];
  search_template: string | null;
}

async function selectSite(site: string): Promise<void> {
  selectedSite = site;
  for (const other of sitePills) {
    other.classList.toggle("active", other.dataset.site === site);
  }
  if (site === "ALL") {
    searchTemplate = null;
    browseSection.replaceChildren();
    browseSection.disabled = true;
    tagSidebar.replaceChildren();
    browseMessage.textContent = "輸入關鍵字搜尋全部站點";
    return;
  }
  browseSection.disabled = false;
  try {
    const catalog = await invoke<SiteCatalog>("site_catalog", { site });
    searchTemplate = catalog.search_template;
    browseSection.replaceChildren(
      ...catalog.sections.map((section) => {
        const option = document.createElement("option");
        option.value = section.url;
        option.textContent = section.label;
        return option;
      }),
    );
    const groups = await invoke<TagGroup[]>("site_tags", { site });
    tagSidebar.replaceChildren(...groups.map(renderTagGroup));
    // 切換站點後直接載入預設分類，不必再按一次。
    await browse();
  } catch (error) {
    browseMessage.textContent = String(error);
  }
}

interface TagGroup {
  title: string;
  tags: { label: string; url: string }[];
}

const tagSidebar = document.querySelector<HTMLElement>("#tag-sidebar")!;

function renderTagGroup(group: TagGroup): HTMLElement {
  const container = document.createElement("div");
  container.className = "tag-group";
  const heading = document.createElement("h3");
  heading.textContent = group.title;
  const list = document.createElement("div");
  list.className = "tag-list";
  for (const tag of group.tags) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "tag";
    button.textContent = tag.label;
    button.addEventListener("click", () => void browseAt(tag.url));
    list.append(button);
  }
  container.append(heading, list);
  return container;
}

for (const pill of sitePills) {
  pill.addEventListener("click", () => void selectSite(pill.dataset.site ?? "JableTV"));
}

void selectSite("JableTV");

// 狀態列鏡射各區塊的最新訊息，不需要在每個流程手動更新。
for (const id of ["browse-message", "subtitle-message", "form-message", "watch-message", "settings-message"]) {
  const element = document.getElementById(id);
  if (!element) {
    continue;
  }
  new MutationObserver(() => {
    const text = element.textContent?.trim();
    if (text) {
      statusText.textContent = text;
    }
  }).observe(element, { childList: true, characterData: true, subtree: true });
}

// ── 串流預覽 ─────────────────────────────────────────────────

const previewButton = document.querySelector<HTMLButtonElement>("#preview-button")!;
const previewPlayer = document.querySelector<HTMLVideoElement>("#preview-player")!;
let previewHls: Hls | null = null;

previewButton.addEventListener("click", async () => {
  const url = urlInput.value.trim();
  if (!url) {
    formMessage.textContent = "請先輸入網址";
    return;
  }
  previewButton.disabled = true;
  formMessage.textContent = "解析中…";
  try {
    const preview = await invoke<{ url: string; kind: string }>("preview_url", { url });
    previewPlayer.classList.add("active");
    if (previewHls) {
      previewHls.destroy();
      previewHls = null;
    }
    if (preview.kind === "hls") {
      const { default: HlsPlayer } = await import("hls.js");
      if (HlsPlayer.isSupported()) {
        previewHls = new HlsPlayer();
        previewHls.loadSource(preview.url);
        previewHls.attachMedia(previewPlayer);
      } else {
        previewPlayer.src = preview.url;
      }
    } else {
      previewPlayer.src = preview.url;
    }    formMessage.textContent = "預覽已載入";
    await previewPlayer.play().catch(() => undefined);
  } catch (error) {
    formMessage.textContent = String(error);
  } finally {
    previewButton.disabled = false;
  }
});

// ── 影片資訊 ─────────────────────────────────────────────────

interface MetadataView {
  code: string | null;
  title: string | null;
  cover: string | null;
  actresses: string[];
  actress_urls: string[];
  studio: string | null;
  director: string | null;
  release_date: string | null;
  series: string | null;
  tags: string[];
  duration: string | null;
}

const metadataButton = document.querySelector<HTMLButtonElement>("#metadata-button")!;
const metadataPanel = document.querySelector<HTMLElement>("#metadata-panel")!;

function metadataTextRow(label: string, value: string): HTMLElement {
  const row = document.createElement("p");
  row.className = "meta-row";
  const name = document.createElement("span");
  name.className = "meta-label";
  name.textContent = label;
  const text = document.createElement("span");
  text.textContent = value;
  row.append(name, text);
  return row;
}

/// 可點的實體（女優／標籤）：切到瀏覽頁並用全部站點搜尋。
function entityChip(label: string): HTMLElement {
  const chip = document.createElement("button");
  chip.type = "button";
  chip.className = "tag";
  chip.textContent = label;
  chip.title = `搜尋「${label}」`;
  chip.addEventListener("click", () => {
    switchTab("browse");
    browseUrl.value = label;
    void (async () => {
      await selectSite("ALL");
      await browse();
    })();
  });
  return chip;
}

function metadataChipRow(label: string, values: string[]): HTMLElement {
  const row = document.createElement("p");
  row.className = "meta-row";
  const name = document.createElement("span");
  name.className = "meta-label";
  name.textContent = label;
  const list = document.createElement("span");
  list.className = "tag-list";
  list.append(...values.map(entityChip));
  row.append(name, list);
  return row;
}

function renderMetadata(metadata: MetadataView): void {
  const rows: HTMLElement[] = [];
  if (metadata.code) rows.push(metadataTextRow("番號", metadata.code));
  if (metadata.title) rows.push(metadataTextRow("標題", metadata.title));
  if (metadata.actresses.length > 0) rows.push(metadataChipRow("女優", metadata.actresses));
  if (metadata.studio) rows.push(metadataTextRow("片商", metadata.studio));
  if (metadata.director) rows.push(metadataTextRow("導演", metadata.director));
  if (metadata.release_date) rows.push(metadataTextRow("發行", metadata.release_date));
  if (metadata.series) rows.push(metadataTextRow("系列", metadata.series));
  if (metadata.duration) rows.push(metadataTextRow("片長", metadata.duration));
  if (metadata.tags.length > 0) rows.push(metadataChipRow("標籤", metadata.tags));

  metadataPanel.replaceChildren(...rows);
  metadataPanel.classList.toggle("active", rows.length > 0);
}

metadataButton.addEventListener("click", async () => {
  const url = urlInput.value.trim();
  if (!url) {
    formMessage.textContent = "請先輸入網址";
    return;
  }
  metadataButton.disabled = true;
  formMessage.textContent = "取得資訊中…";
  try {
    renderMetadata(await invoke<MetadataView>("video_metadata", { url }));
    formMessage.textContent = "資訊已取得";
  } catch (error) {
    formMessage.textContent = String(error);
  } finally {
    metadataButton.disabled = false;
  }
});

// ── 書籤 ─────────────────────────────────────────────────────

interface Bookmark {
  url: string;
  title: string;
  cover: string | null;
  added_at: number;
}

const bookmarksContainer = document.querySelector<HTMLElement>("#bookmarks")!;
const bookmarkCount = document.querySelector<HTMLElement>("#bookmark-count")!;

function renderBookmark(item: Bookmark): HTMLElement {
  const card = document.createElement("article");
  card.className = "job";

  const head = document.createElement("div");
  head.className = "job-head";
  const title = document.createElement("div");
  title.className = "job-title";
  const strong = document.createElement("strong");
  strong.textContent = item.title;
  title.append(strong);

  const actions = document.createElement("div");
  actions.className = "job-actions";

  const download = document.createElement("button");
  download.type = "button";
  download.className = "ghost";
  download.textContent = "下載";
  download.addEventListener("click", async () => {
    download.disabled = true;
    try {
      const id = await invoke<string>("enqueue_download", {
        url: item.url,
        quality: qualitySelect.value,
        workers: Number(workersInput.value) || 4,
        name: null,
      });
      download.textContent = id;
      await refresh();
    } catch (error) {
      download.textContent = String(error);
      download.disabled = false;
    }
  });

  const remove = document.createElement("button");
  remove.type = "button";
  remove.className = "ghost";
  remove.textContent = "移除";
  remove.addEventListener("click", async () => {
    await invoke<boolean>("remove_bookmark", { url: item.url });
    await refreshBookmarks();
  });

  actions.append(download, remove);
  head.append(title, actions);

  const url = document.createElement("p");
  url.className = "url";
  url.textContent = item.url;

  card.append(head, url);
  return card;
}

async function refreshBookmarks(): Promise<void> {
  try {
    const items = await invoke<Bookmark[]>("list_bookmarks");
    bookmarkCount.textContent = items.length > 0 ? `${items.length} 筆` : "";
    if (items.length === 0) {
      const empty = document.createElement("p");
      empty.className = "empty";
      empty.textContent = "還沒有書籤。";
      bookmarksContainer.replaceChildren(empty);
      return;
    }
    bookmarksContainer.replaceChildren(...items.map(renderBookmark));
  } catch (error) {
    formMessage.textContent = String(error);
  }
}

void refreshBookmarks();

// ── 書籤匯出／匯入（JSON） ────────────────────────────────────

const bookmarksExport = document.querySelector<HTMLButtonElement>("#bookmarks-export")!;
const bookmarksImport = document.querySelector<HTMLButtonElement>("#bookmarks-import")!;
const bookmarksImportFile = document.querySelector<HTMLInputElement>("#bookmarks-import-file")!;

bookmarksExport.addEventListener("click", async () => {
  try {
    const items = await invoke<Bookmark[]>("list_bookmarks");
    const blob = new Blob([JSON.stringify(items, null, 2)], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = "javdl-bookmarks.json";
    link.click();
    URL.revokeObjectURL(url);
    formMessage.textContent = `已匯出 ${items.length} 筆書籤`;
  } catch (error) {
    formMessage.textContent = String(error);
  }
});

bookmarksImport.addEventListener("click", () => bookmarksImportFile.click());

bookmarksImportFile.addEventListener("change", async () => {
  const file = bookmarksImportFile.files?.[0];
  if (!file) {
    return;
  }
  try {
    const items = JSON.parse(await file.text()) as Bookmark[];
    let added = 0;
    for (const item of items) {
      if (!item?.url) {
        continue;
      }
      await invoke<boolean>("add_bookmark", {
        url: item.url,
        title: item.title ?? item.url,
        cover: item.cover ?? null,
      });
      added += 1;
    }
    formMessage.textContent = `已匯入 ${added} 筆書籤`;
    await refreshBookmarks();
  } catch (error) {
    formMessage.textContent = `匯入失敗: ${String(error)}`;
  } finally {
    bookmarksImportFile.value = "";
  }
});

// ── 自動更新 ─────────────────────────────────────────────────

const updateCheck = document.querySelector<HTMLButtonElement>("#update-check")!;
const updateInstall = document.querySelector<HTMLButtonElement>("#update-install")!;
const updateMessage = document.querySelector<HTMLElement>("#update-message")!;

updateCheck.addEventListener("click", async () => {
  updateMessage.textContent = "檢查中…";
  updateInstall.disabled = true;
  try {
    const update = await invoke<{
      version: string;
      current_version: string;
      notes: string | null;
    } | null>("check_update");
    if (update) {
      updateInstall.disabled = false;
      updateMessage.textContent = `有新版本 ${update.version}（目前 ${update.current_version}）`;
    } else {
      updateMessage.textContent = "已是最新版本";
    }
  } catch (error) {
    updateMessage.textContent = String(error);
  }
});

updateInstall.addEventListener("click", async () => {
  updateInstall.disabled = true;
  updateMessage.textContent = "下載並安裝中…";
  try {
    await invoke("install_update");
  } catch (error) {
    updateMessage.textContent = String(error);
    updateInstall.disabled = false;
  }
});

// ── 多選下載 ─────────────────────────────────────────────────

let currentItems: ListingItem[] = [];
const selected = new Set<string>();
const selectAll = document.querySelector<HTMLButtonElement>("#select-all")!;
const clearSelection = document.querySelector<HTMLButtonElement>("#clear-selection")!;
const downloadSelected = document.querySelector<HTMLButtonElement>("#download-selected")!;

function updateSelectionUi(): void {
  downloadSelected.disabled = selected.size === 0;
  downloadSelected.textContent = `下載選取（${selected.size}）`;
  selectAll.textContent =
    currentItems.length > 0 && selected.size === currentItems.length ? "取消全選" : "全選";
}

function syncCheckboxes(): void {
  for (const checkbox of browseResults.querySelectorAll<HTMLInputElement>(
    "input[data-select-url]",
  )) {
    checkbox.checked = selected.has(checkbox.dataset.selectUrl ?? "");
  }
}

selectAll.addEventListener("click", () => {
  if (currentItems.length > 0 && selected.size === currentItems.length) {
    selected.clear();
  } else {
    for (const item of currentItems) {
      selected.add(item.url);
    }
  }
  syncCheckboxes();
  updateSelectionUi();
});

clearSelection.addEventListener("click", () => {
  selected.clear();
  syncCheckboxes();
  updateSelectionUi();
});

downloadSelected.addEventListener("click", async () => {
  downloadSelected.disabled = true;
  const urls = [...selected];
  let queued = 0;
  for (const url of urls) {
    try {
      await invoke<string>("enqueue_download", {
        url,
        quality: qualitySelect.value,
        workers: Number(workersInput.value) || 4,
        name: null,
      });
      queued += 1;
    } catch (error) {
      browseMessage.textContent = String(error);
      break;
    }
  }
  browseMessage.textContent = `已加入 ${queued} 部下載`;
  selected.clear();
  syncCheckboxes();
  updateSelectionUi();
  await refresh();
});

// ── 外部播放器（HEVC／MKV 等 WebView 不支援的格式）────────────

const previewExternal = document.querySelector<HTMLButtonElement>("#preview-external")!;

previewExternal.addEventListener("click", async () => {
  const url = urlInput.value.trim();
  if (!url) {
    formMessage.textContent = "請先輸入網址";
    return;
  }
  previewExternal.disabled = true;
  formMessage.textContent = "開啟播放器中…";
  try {
    const proxy = await invoke<string>("open_preview_external", { url });
    formMessage.textContent = `已交給系統播放器：${proxy}`;
  } catch (error) {
    formMessage.textContent = String(error);
  } finally {
    previewExternal.disabled = false;
  }
});

// WebView 播不動時提示改用外部播放器。
previewPlayer.addEventListener("error", () => {
  if (previewPlayer.classList.contains("active")) {
    formMessage.textContent =
      "這個格式 WebView 無法播放，請改用「用播放器開啟」（VLC 等）";
  }
});

// 版本徽章顯示實際 App 版本（不要寫死）。
const appVersion = document.querySelector<HTMLElement>("#app-version")!;
void getVersion().then((version) => {
  appVersion.textContent = `v${version}`;
  const aboutVersion = document.querySelector<HTMLElement>("#about-version");
  if (aboutVersion) {
    aboutVersion.textContent = `v${version}`;
  }
});

// ── 剪貼簿監聽 ────────────────────────────────────────────────
// 複製影片網址時自動帶入下載欄位（對照原版每 800ms 輪詢）。

const CLIPBOARD_KEY = "javdl.clipboard";
let clipboardEnabled = localStorage.getItem(CLIPBOARD_KEY) !== "off";
let lastClipboard = "";
const VIDEO_URL = /^https?:\/\/\S+$/;
const KNOWN_HOST = /(missav|jable|hanime1|hanime|huangguo|tnaflix|91porn|javdb|supjav)\./i;

const settingsClipboard = document.querySelector<HTMLInputElement>("#settings-clipboard");
if (settingsClipboard) {
  settingsClipboard.checked = clipboardEnabled;
  settingsClipboard.addEventListener("change", () => {
    clipboardEnabled = settingsClipboard.checked;
    localStorage.setItem(CLIPBOARD_KEY, clipboardEnabled ? "on" : "off");
  });
}

setInterval(() => {
  if (!clipboardEnabled) {
    return;
  }
  void (async () => {
    try {
      const text = (await readText())?.trim() ?? "";
      if (!text || text === lastClipboard) {
        return;
      }
      lastClipboard = text;
      if (!VIDEO_URL.test(text) || (!KNOWN_HOST.test(text) && !text.includes(".m3u8"))) {
        return;
      }
      urlInput.value = text;
      switchTab("download");
      formMessage.textContent = "已從剪貼簿帶入網址";
    } catch {
      // 讀不到剪貼簿就跳過這一輪。
    }
  })();
}, 800);

// ── 主題（深色／淺色／跟隨系統） ─────────────────────────────

const THEME_KEY = "javdl.theme";
type Theme = "dark" | "light" | "system";
const themeSelect = document.querySelector<HTMLSelectElement>("#theme-select");
const systemLight = window.matchMedia("(prefers-color-scheme: light)");

function applyTheme(theme: Theme): void {
  const light =
    theme === "light" || (theme === "system" && systemLight.matches);
  document.documentElement.dataset.theme = light ? "light" : "dark";
}

if (themeSelect) {
  // `?theme=light` 方便測試（不寫回 localStorage）。
  const queryTheme = new URLSearchParams(location.search).get("theme") as Theme | null;
  const savedTheme = queryTheme ?? (localStorage.getItem(THEME_KEY) as Theme | null) ?? "system";
  themeSelect.value = savedTheme;
  applyTheme(savedTheme);
  themeSelect.addEventListener("change", () => {
    const theme = themeSelect.value as Theme;
    localStorage.setItem(THEME_KEY, theme);
    applyTheme(theme);
  });
  systemLight.addEventListener("change", () => {
    if ((localStorage.getItem(THEME_KEY) as Theme | null) === "system") {
      applyTheme("system");
    }
  });
}

// ── 播放器字幕軌 ──────────────────────────────────────────────
// 載入本機字幕檔（SRT／VTT／ASS，後端統一轉成 SRT），轉成 WebVTT 後掛到播放器。

interface PlayerCue {
  start: number;
  end: number;
  text: string;
}

let playerCues: PlayerCue[] = [];
let playerSubtitleOffset = 0;
let playerSubtitleBlob: string | null = null;

const playerSubtitlePath = document.querySelector<HTMLInputElement>("#player-subtitle-path")!;
const playerSubtitleLoad = document.querySelector<HTMLButtonElement>("#player-subtitle-load")!;
const playerSubtitleEarlier = document.querySelector<HTMLButtonElement>("#player-subtitle-earlier")!;
const playerSubtitleLater = document.querySelector<HTMLButtonElement>("#player-subtitle-later")!;
const playerSubtitleOff = document.querySelector<HTMLButtonElement>("#player-subtitle-off")!;
const playerSubtitleMessage = document.querySelector<HTMLElement>("#player-subtitle-message")!;

function parseSrtTime(value: string): number | null {
  const match = value.trim().match(/^(?:(\d+):)?(\d+):(\d+)[,.](\d+)/);
  if (!match) {
    return null;
  }
  const [, hours = "0", minutes, seconds, fraction] = match;
  return (
    Number(hours) * 3_600_000 +
    Number(minutes) * 60_000 +
    Number(seconds) * 1000 +
    Number(fraction.padEnd(3, "0").slice(0, 3))
  );
}

function parseSrtCues(text: string): PlayerCue[] {
  const cues: PlayerCue[] = [];
  for (const block of text.replace(/\r\n?/g, "\n").split(/\n{2,}/)) {
    const lines = block.split("\n").filter((line) => line.length > 0);
    const timingIndex = lines.findIndex((line) => line.includes("-->"));
    if (timingIndex < 0) {
      continue;
    }
    const [startText, endText] = lines[timingIndex].split("-->");
    const start = parseSrtTime(startText);
    const end = parseSrtTime(endText);
    const text = lines.slice(timingIndex + 1).join("\n").trim();
    if (start !== null && end !== null && text) {
      cues.push({ start, end, text });
    }
  }
  return cues;
}

function formatVttTime(millis: number): string {
  const total = Math.max(0, Math.round(millis));
  const hours = Math.floor(total / 3_600_000);
  const minutes = Math.floor((total % 3_600_000) / 60_000);
  const seconds = Math.floor((total % 60_000) / 1000);
  const rest = total % 1000;
  const pad = (value: number, size = 2) => String(value).padStart(size, "0");
  return `${pad(hours)}:${pad(minutes)}:${pad(seconds)}.${pad(rest, 3)}`;
}

/// 依目前 cue 與位移重建播放器的字幕軌。
function applyPlayerSubtitle(): void {
  for (const track of previewPlayer.querySelectorAll("track")) {
    track.remove();
  }
  if (playerSubtitleBlob) {
    URL.revokeObjectURL(playerSubtitleBlob);
    playerSubtitleBlob = null;
  }
  if (playerCues.length === 0) {
    return;
  }
  const lines = ["WEBVTT", ""];
  for (const cue of playerCues) {
    const start = Math.max(0, cue.start + playerSubtitleOffset);
    const end = Math.max(start + 1, cue.end + playerSubtitleOffset);
    lines.push(`${formatVttTime(start)} --> ${formatVttTime(end)}`, cue.text, "");
  }
  const blob = new Blob([lines.join("\n")], { type: "text/vtt" });
  playerSubtitleBlob = URL.createObjectURL(blob);
  const track = document.createElement("track");
  track.kind = "subtitles";
  track.label = "字幕";
  track.srclang = "und";
  track.default = true;
  track.src = playerSubtitleBlob;
  track.addEventListener("load", () => {
    if (track.track) {
      track.track.mode = "showing";
    }
  });
  previewPlayer.append(track);
  playerSubtitleMessage.textContent =
    `已載入 ${playerCues.length} 個 cue（位移 ${(playerSubtitleOffset / 1000).toFixed(1)} 秒）`;
}

playerSubtitleLoad.addEventListener("click", async () => {
  const path = playerSubtitlePath.value.trim();
  if (!path) {
    playerSubtitleMessage.textContent = "請先輸入字幕檔路徑";
    return;
  }
  playerSubtitleLoad.disabled = true;
  try {
    const srt = await invoke<string>("read_subtitle_file", { path });
    playerCues = parseSrtCues(srt);
    playerSubtitleOffset = 0;
    applyPlayerSubtitle();
  } catch (error) {
    playerSubtitleMessage.textContent = String(error);
  } finally {
    playerSubtitleLoad.disabled = false;
  }
});

playerSubtitleEarlier.addEventListener("click", () => {
  playerSubtitleOffset -= 500;
  applyPlayerSubtitle();
});

playerSubtitleLater.addEventListener("click", () => {
  playerSubtitleOffset += 500;
  applyPlayerSubtitle();
});

playerSubtitleOff.addEventListener("click", () => {
  playerCues = [];
  playerSubtitleOffset = 0;
  applyPlayerSubtitle();
  playerSubtitleMessage.textContent = "已關閉字幕";
});

// ── 瀏覽器解析（執行站方播放器取得串流） ─────────────────────

const harvestButton = document.querySelector<HTMLButtonElement>("#harvest-button")!;

harvestButton.addEventListener("click", async () => {
  const url = urlInput.value.trim();
  if (!url) {
    formMessage.textContent = "請先輸入網址";
    return;
  }
  harvestButton.disabled = true;
  formMessage.textContent = "在隱藏瀏覽器中解析播放器…";
  try {
    const stream = await invoke<string>("harvest_stream_command", { page: url });
    urlInput.value = stream;
    formMessage.textContent = `解析到串流: ${stream}`;
  } catch (error) {
    formMessage.textContent = String(error);
  } finally {
    harvestButton.disabled = false;
  }
});
