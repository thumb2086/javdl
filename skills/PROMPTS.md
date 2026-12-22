# 給 AI agent 的提示詞

複製下面整段，貼給有終端機權限的 AI agent（OpenCode、Codex、Claude Code 等），它就會幫你安裝並設定好。

## 安裝 JAV Downloader 與 MCP

```text
請幫我安裝並設定 JAV Downloader（javdl）。

1. 先確認 CLI 可用：
   npx -y @thumb2087/javdl --version
   應該顯示 javdl 0.1.x；失敗就回報錯誤內容，不要自行安裝其他東西。

2. 在 OpenCode 的設定檔（~/.config/opencode/opencode.json）加入 MCP server：
   "javdl": {
     "type": "local",
     "command": ["cmd", "/c", "npx", "-y", "@thumb2087/javdl", "mcp", "--output", "<我的下載資料夾>"]
   }
   下載資料夾請先問我，或預設用 C:\Users\me\Downloads\javdl。
   修改前先備份設定檔，並保持 JSON 合法。

3. 重新載入後呼叫 list_jobs 確認 MCP 連線正常。

4. 之後我貼影片網址時，你用 enqueue_download 排入下載，
   再用 job_status 追蹤，完成後告訴我檔案位置。

文件：https://github.com/thumb2086/javdl
Skill：https://raw.githubusercontent.com/thumb2086/javdl/main/skills/javdl/SKILL.md
```

## 只用 CLI（不要 MCP）

```text
請確認 npx -y @thumb2087/javdl --version 可以執行。
之後我給你影片網址時，執行：
  npx -y @thumb2087/javdl download <網址> --output C:\Users\me\Downloads\javdl
完成後回報輸出的檔案路徑。
```
