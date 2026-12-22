// 介面多語系（中文／英文），對照 FetchJAV 的 i18n。
//
// 做法：以既有中文介面文字為鍵做對照替換，不必在 HTML 裡到處加標記。
// 動態內容在每次重繪後再套用一次。Rust 端回傳的錯誤訊息維持中文。

export type Lang = "zh" | "en" | "zh-Hans" | "ja" | "ko";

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
  "全選": "Select all",
  "清除選取": "Clear selection",
  "全部站點": "All sites",
  "請輸入關鍵字": "Enter a keyword",
  "觀看歷史": "View history",
  "匯出": "Export",
  "匯入": "Import",
  "同時下載數": "Concurrent downloads",
  "字幕與 AI 翻譯": "Subtitles & AI translation",
  "字幕功能": "Subtitle feature",
  "字幕語言（逗號分隔）": "Subtitle languages (comma separated)",
  "翻譯方式": "Translation mode",
  "翻譯供應商": "Translation provider",
  "翻譯模型": "Translation model",
  "目標語言": "Target language",
  "開啟": "On",
  "關閉": "Off",
  "本機": "Local",
  "繁體中文": "Traditional Chinese",
  "簡體中文": "Simplified Chinese",
  "代理模式": "Proxy mode",
  "手動": "Manual",
  "Windows 系統代理": "Windows system proxy",
  "直連": "Direct",
  "跟隨系統": "Follow system",
  "淺色": "Light",
  "深色": "Dark",
  "主題": "Theme",
  "載入字幕": "Load subtitle",
  "關閉字幕": "Turn off subtitles",
  "字幕檔路徑（SRT／VTT／ASS）": "Subtitle file path (SRT/VTT/ASS)",
  "瀏覽器解析": "Resolve in browser",
};

const ZH: Record<string, string> = {};
for (const [zh, en] of Object.entries(EN)) {
  if (!(en in ZH)) {
    ZH[en] = zh;
  }
}

const ZH_HANS_T: Record<string, string> = {
  "Browse": "浏览",
  "Download": "下载",
  "Subtitles": "字幕",
  "Watch": "监控",
  "Settings": "设置",
  "Search": "搜索",
  "Search keyword (actress, code; optional)": "搜索关键字（女优、番号；可留空）",
  "0 videos found": "找到 0 部影片",
  "Previous": "上一页",
  "Next": "下一页",
  "No cover": "无封面",
  "New download": "新建下载",
  "Video URL": "影片网址",
  "Quality": "画质",
  "Workers": "分段线程",
  "File name (optional)": "文件名（可选）",
  "Add download": "加入下载",
  "Preview": "预览",
  "Info": "信息",
  "Download folder:": "下载位置：",
  "Download queue": "下载队列",
  "All": "全部",
  "Active": "进行中",
  "Completed": "完成",
  "Failed": "失败",
  "Cancelled": "已取消",
  "Queued": "排队中",
  "Downloading": "下载中",
  "No jobs yet.": "目前没有工作。",
  "History": "下载历史",
  "Clear": "清除",
  "Bookmarks": "书签",
  "No records yet.": "还没有纪录。",
  "No bookmarks yet.": "还没有书签。",
  "Remove": "移除",
  "Cancel": "取消",
  "Added": "已加入",
  "Saved": "已保存",
  "Code or title": "番号或标题",
  "Language": "语言",
  "Chinese": "中文",
  "English": "英文",
  "Japanese": "日文",
  "Search & download subtitle": "搜索并下载字幕",
  "Listing URL": "列表页网址",
  "Interval (min)": "间隔（分钟）",
  "Add watch": "加入监控",
  "Check now": "立即检查",
  "No watch targets yet.": "还没有监控目标。",
  "Watching": "监控中",
  "Disabled": "已停用",
  "Disable": "停用",
  "Enable": "启用",
  "Download root": "下载根目录",
  "Default workers": "默认线程",
  "Default quality": "默认画质",
  "Proxy (optional)": "代理（可选）",
  "Save": "保存",
  "Cloudflare clearance": "Cloudflare clearance",
  "Host": "Host",
  "Cookie": "Cookie",
  "User-Agent (optional)": "User-Agent（可选）",
  "Add / update": "新增／更新",
  "Open login window": "打开登录窗口",
  "Capture cookies": "抓取 Cookie",
  "No clearance entries.": "没有 clearance 设置。",
  "Proxy and download folder changes apply after restart.": "代理与下载目录变更在重新启动后生效。",
  "Highest": "最高",
  "Lowest": "最低",
  "Ready": "准备完成",
  "Select all": "全选",
  "Clear selection": "清除选择",
  "All sites": "全部站点",
  "Enter a keyword": "请输入关键字",
  "View history": "观看历史",
  "Export": "导出",
  "Import": "导入",
  "Concurrent downloads": "同时下载数",
  "Subtitles & AI translation": "字幕与 AI 翻译",
  "Subtitle feature": "字幕功能",
  "Subtitle languages (comma separated)": "字幕语言（逗号分隔）",
  "Translation mode": "翻译方式",
  "Translation provider": "翻译供应商",
  "Translation model": "翻译模型",
  "Target language": "目标语言",
  "On": "开启",
  "Off": "关闭",
  "Local": "本机",
  "Traditional Chinese": "繁体中文",
  "Simplified Chinese": "简体中文",
  "Proxy mode": "代理模式",
  "Manual": "手动",
  "Windows system proxy": "Windows 系统代理",
  "Direct": "直连",
  "Follow system": "跟随系统",
  "Light": "浅色",
  "Dark": "深色",
  "Theme": "主题",
  "Load subtitle": "加载字幕",
  "Turn off subtitles": "关闭字幕",
  "Subtitle file path (SRT/VTT/ASS)": "字幕文件路径（SRT/VTT/ASS）",
  "Resolve in browser": "浏览器解析",
};

const JA_T: Record<string, string> = {
  "Browse": "閲覧",
  "Download": "ダウンロード",
  "Subtitles": "字幕",
  "Watch": "監視",
  "Settings": "設定",
  "Search": "検索",
  "Search keyword (actress, code; optional)": "検索キーワード（女優、品番；空欄可）",
  "0 videos found": "0 件見つかりました",
  "Previous": "前へ",
  "Next": "次へ",
  "No cover": "カバーなし",
  "New download": "新規ダウンロード",
  "Video URL": "動画 URL",
  "Quality": "画質",
  "Workers": "分割スレッド数",
  "File name (optional)": "ファイル名（任意）",
  "Add download": "ダウンロードに追加",
  "Preview": "プレビュー",
  "Info": "情報",
  "Download folder:": "ダウンロード先：",
  "Download queue": "ダウンロードキュー",
  "All": "すべて",
  "Active": "進行中",
  "Completed": "完了",
  "Failed": "失敗",
  "Cancelled": "キャンセル済み",
  "Queued": "待機中",
  "Downloading": "ダウンロード中",
  "No jobs yet.": "まだジョブはありません。",
  "History": "履歴",
  "Clear": "クリア",
  "Bookmarks": "ブックマーク",
  "No records yet.": "まだ記録はありません。",
  "No bookmarks yet.": "まだブックマークはありません。",
  "Remove": "削除",
  "Cancel": "キャンセル",
  "Added": "追加済み",
  "Saved": "保存済み",
  "Code or title": "品番またはタイトル",
  "Language": "言語",
  "Chinese": "中国語",
  "English": "英語",
  "Japanese": "日本語",
  "Search & download subtitle": "字幕を検索してダウンロード",
  "Listing URL": "一覧ページ URL",
  "Interval (min)": "間隔（分）",
  "Add watch": "監視に追加",
  "Check now": "今すぐ確認",
  "No watch targets yet.": "監視対象はまだありません。",
  "Watching": "監視中",
  "Disabled": "無効",
  "Disable": "無効化",
  "Enable": "有効化",
  "Download root": "ダウンロードルート",
  "Default workers": "既定のスレッド数",
  "Default quality": "既定の画質",
  "Proxy (optional)": "プロキシ（任意）",
  "Save": "保存",
  "Cloudflare clearance": "Cloudflare clearance",
  "Host": "ホスト",
  "Cookie": "Cookie",
  "User-Agent (optional)": "User-Agent（任意）",
  "Add / update": "追加／更新",
  "Open login window": "ログイン画面を開く",
  "Capture cookies": "Cookie を取得",
  "No clearance entries.": "clearance 設定はありません。",
  "Proxy and download folder changes apply after restart.": "プロキシと保存先の変更は再起動後に反映されます。",
  "Highest": "最高",
  "Lowest": "最低",
  "Ready": "準備完了",
  "Select all": "すべて選択",
  "Clear selection": "選択を解除",
  "All sites": "すべてのサイト",
  "Enter a keyword": "キーワードを入力",
  "View history": "視聴履歴",
  "Export": "エクスポート",
  "Import": "インポート",
  "Concurrent downloads": "同時ダウンロード数",
  "Subtitles & AI translation": "字幕と AI 翻訳",
  "Subtitle feature": "字幕機能",
  "Subtitle languages (comma separated)": "字幕言語（カンマ区切り）",
  "Translation mode": "翻訳方法",
  "Translation provider": "翻訳プロバイダー",
  "Translation model": "翻訳モデル",
  "Target language": "対象言語",
  "On": "オン",
  "Off": "オフ",
  "Local": "ローカル",
  "Traditional Chinese": "繁体字中国語",
  "Simplified Chinese": "簡体字中国語",
  "Proxy mode": "プロキシモード",
  "Manual": "手動",
  "Windows system proxy": "Windows システムプロキシ",
  "Direct": "直接接続",
  "Follow system": "システムに合わせる",
  "Light": "ライト",
  "Dark": "ダーク",
  "Theme": "テーマ",
  "Load subtitle": "字幕を読み込む",
  "Turn off subtitles": "字幕をオフ",
  "Subtitle file path (SRT/VTT/ASS)": "字幕ファイルのパス（SRT／VTT／ASS）",
  "Resolve in browser": "ブラウザで解析",
};

const KO_T: Record<string, string> = {
  "Browse": "둘러보기",
  "Download": "다운로드",
  "Subtitles": "자막",
  "Watch": "모니터링",
  "Settings": "설정",
  "Search": "검색",
  "Search keyword (actress, code; optional)": "검색어（배우, 품번; 비워도 됨）",
  "0 videos found": "0개를 찾았습니다",
  "Previous": "이전",
  "Next": "다음",
  "No cover": "표지 없음",
  "New download": "새 다운로드",
  "Video URL": "동영상 URL",
  "Quality": "화질",
  "Workers": "분할 스레드 수",
  "File name (optional)": "파일 이름（선택）",
  "Add download": "다운로드에 추가",
  "Preview": "미리보기",
  "Info": "정보",
  "Download folder:": "다운로드 위치：",
  "Download queue": "다운로드 대기열",
  "All": "전체",
  "Active": "진행 중",
  "Completed": "완료",
  "Failed": "실패",
  "Cancelled": "취소됨",
  "Queued": "대기 중",
  "Downloading": "다운로드 중",
  "No jobs yet.": "아직 작업이 없습니다.",
  "History": "기록",
  "Clear": "지우기",
  "Bookmarks": "북마크",
  "No records yet.": "아직 기록이 없습니다.",
  "No bookmarks yet.": "아직 북마크가 없습니다.",
  "Remove": "제거",
  "Cancel": "취소",
  "Added": "추가됨",
  "Saved": "저장됨",
  "Code or title": "품번 또는 제목",
  "Language": "언어",
  "Chinese": "중국어",
  "English": "영어",
  "Japanese": "일본어",
  "Search & download subtitle": "자막 검색 및 다운로드",
  "Listing URL": "목록 페이지 URL",
  "Interval (min)": "간격（분）",
  "Add watch": "모니터링 추가",
  "Check now": "지금 확인",
  "No watch targets yet.": "모니터링 대상이 없습니다.",
  "Watching": "모니터링 중",
  "Disabled": "비활성화됨",
  "Disable": "비활성화",
  "Enable": "활성화",
  "Download root": "다운로드 루트",
  "Default workers": "기본 스레드 수",
  "Default quality": "기본 화질",
  "Proxy (optional)": "프록시（선택）",
  "Save": "저장",
  "Cloudflare clearance": "Cloudflare clearance",
  "Host": "호스트",
  "Cookie": "쿠키",
  "User-Agent (optional)": "User-Agent（선택）",
  "Add / update": "추가／업데이트",
  "Open login window": "로그인 창 열기",
  "Capture cookies": "쿠키 가져오기",
  "No clearance entries.": "clearance 설정이 없습니다.",
  "Proxy and download folder changes apply after restart.": "프록시와 다운로드 폴더 변경은 재시작 후 적용됩니다.",
  "Highest": "최고",
  "Lowest": "최저",
  "Ready": "준비됨",
  "Select all": "모두 선택",
  "Clear selection": "선택 해제",
  "All sites": "모든 사이트",
  "Enter a keyword": "키워드를 입력하세요",
  "View history": "시청 기록",
  "Export": "내보내기",
  "Import": "가져오기",
  "Concurrent downloads": "동시 다운로드 수",
  "Subtitles & AI translation": "자막 및 AI 번역",
  "Subtitle feature": "자막 기능",
  "Subtitle languages (comma separated)": "자막 언어（쉼표 구분）",
  "Translation mode": "번역 방식",
  "Translation provider": "번역 제공자",
  "Translation model": "번역 모델",
  "Target language": "대상 언어",
  "On": "켜기",
  "Off": "끄기",
  "Local": "로컬",
  "Traditional Chinese": "번체 중국어",
  "Simplified Chinese": "간체 중국어",
  "Proxy mode": "프록시 모드",
  "Manual": "수동",
  "Windows system proxy": "Windows 시스템 프록시",
  "Direct": "직접 연결",
  "Follow system": "시스템 설정 따르기",
  "Light": "라이트",
  "Dark": "다크",
  "Theme": "테마",
  "Load subtitle": "자막 불러오기",
  "Turn off subtitles": "자막 끄기",
  "Subtitle file path (SRT/VTT/ASS)": "자막 파일 경로（SRT/VTT/ASS）",
  "Resolve in browser": "브라우저로 분석",
};

function byChinese(source: Record<string, string>): Record<string, string> {
  const map: Record<string, string> = {};
  for (const [zh, en] of Object.entries(EN)) {
    map[zh] = source[en] ?? en;
  }
  return map;
}

const ZH_HANS = byChinese(ZH_HANS_T);
const JA = byChinese(JA_T);
const KO = byChinese(KO_T);

const STORAGE_KEY = "javdl-language";

export let currentLang: Lang = (localStorage.getItem(STORAGE_KEY) as Lang) ?? "zh";

function dictionary(lang: Lang): Record<string, string> {
  switch (lang) {
    case "en":
      return EN;
    case "zh-Hans":
      return ZH_HANS;
    case "ja":
      return JA;
    case "ko":
      return KO;
    default:
      return ZH;
  }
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
