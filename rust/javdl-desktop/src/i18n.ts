// 介面多語系（中文／英文），對照 FetchJAV 的 i18n。
//
// 做法：以既有中文介面文字為鍵做對照替換，不必在 HTML 裡到處加標記。
// 動態內容在每次重繪後再套用一次。Rust 端回傳的錯誤訊息維持中文。

export type Lang = "zh" | "en";

const EN: Record<string, string> = {
  // 導覽
  "瀏覽": "Browse",
  "下載": "Download",
  "字幕": "Subtitles",
  "監控": "Watch",
  "設定": "Settings",
  // 瀏覽
  "搜尋": "Search",
  "搜尋關鍵字（女優、番號；可留空）": "Search keyword (actress, code; optional)",
  "找到 0 部影片": "0 videos found",
  "上一頁": "Previous",
  "下一頁": "Next",
  "無封面": "No cover",
  // 下載
  "新增下載": "New download",
  "影片網址": "Video URL",
  "畫質": "Quality",
  "分段執行緒": "Workers",
  "檔名（選填）": "File name (optional)",
  "加入下載": "Add download",
  "預覽": "Preview",
  "資訊": "Info",
  "下載位置：": "Download folder:",
  "下載佇列": "Download queue",
  "全部": "All",
  "進行中": "Active",
  "完成": "Completed",
  "失敗": "Failed",
  "已取消": "Cancelled",
  "排隊中": "Queued",
  "下載中": "Downloading",
  "目前沒有工作。": "No jobs yet.",
  "下載歷史": "History",
  "清除": "Clear",
  "書籤": "Bookmarks",
  "還沒有紀錄。": "No records yet.",
  "還沒有書籤。": "No bookmarks yet.",
  "移除": "Remove",
  "取消": "Cancel",
  "已加入": "Added",
  "已在書籤": "Saved",
  // 字幕
  "番號或標題": "Code or title",
  "語言": "Language",
  "中文": "Chinese",
  "英文": "English",
  "日文": "Japanese",
  "搜尋並下載字幕": "Search & download subtitle",
  // 監控
  "列表頁網址": "Listing URL",
  "間隔（分鐘）": "Interval (min)",
  "加入監控": "Add watch",
  "立即檢查": "Check now",
  "還沒有監控目標。": "No watch targets yet.",
  "監控中": "Watching",
  "已停用": "Disabled",
  "停用": "Disable",
  "啟用": "Enable",
  // 設定
  "下載根目錄": "Download root",
  "預設執行緒": "Default workers",
  "預設畫質": "Default quality",
  "代理（選填）": "Proxy (optional)",
  "儲存": "Save",
  "Cloudflare clearance": "Cloudflare clearance",
  "Host": "Host",
  "Cookie": "Cookie",
  "User-Agent（選填）": "User-Agent (optional)",
  "新增／更新": "Add / update",
  "開啟登入視窗": "Open login window",
  "擷取 Cookie": "Capture cookies",
  "沒有 clearance 設定。": "No clearance entries.",
  "代理與下載目錄變更在重新啟動後生效。":
    "Proxy and download folder changes apply after restart.",
  // 畫質選項
  "最高": "Highest",
  "最低": "Lowest",
  // 狀態列
  "就緒": "Ready",
};

const ZH: Record<string, string> = {};
for (const [zh, en] of Object.entries(EN)) {
  if (!(en in ZH)) {
    ZH[en] = zh;
  }
}

const STORAGE_KEY = "javdl-language";

export let currentLang: Lang = (localStorage.getItem(STORAGE_KEY) as Lang) ?? "zh";

function dictionary(lang: Lang): Record<string, string> {
  return lang === "en" ? EN : ZH;
}

/// 翻譯一段文字，保留前後的空白。
export function t(text: string): string {
  const trimmed = text.trim();
  const translated = dictionary(currentLang)[trimmed];
  if (!translated) {
    return text;
  }
  const start = text.indexOf(trimmed);
  return text.slice(0, start) + translated + text.slice(start + trimmed.length);
}

const originalText = new WeakMap<Text, string>();

/// 把目前 DOM 的文字套用成目前語言。
export function applyLanguage(): void {
  const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (walker.nextNode()) {
    const node = walker.currentNode as Text;
    if (!originalText.has(node)) {
      originalText.set(node, node.nodeValue ?? "");
    }
    const source = originalText.get(node) ?? "";
    const next = t(source);
    if (node.nodeValue !== next) {
      node.nodeValue = next;
    }
  }
  for (const input of document.querySelectorAll<HTMLInputElement>("[placeholder]")) {
    const original = input.dataset.i18nPlaceholder ?? input.placeholder;
    input.dataset.i18nPlaceholder = original;
    input.placeholder = t(original);
  }
}

export function setLanguage(lang: Lang): void {
  currentLang = lang;
  localStorage.setItem(STORAGE_KEY, lang);
  applyLanguage();
}
