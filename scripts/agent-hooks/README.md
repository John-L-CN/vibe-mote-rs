# Agent / Harness 状态接入

VibeMote PC 上位机在本机回环控制台（`127.0.0.1:18787` 起顺延）提供：

- `POST /api/agent/status`：推送 `AgentStatusPayload`（完整或极简 `{"state":"waiting_approval","summary":"..."}`）
- `GET /api/agent/status`：读取当前缓存的显式状态（无则 `null`）
- `DELETE /api/agent/status`：清空显式状态并回落 `idle`

状态值：`idle` / `thinking` / `tool_use` / `waiting_approval` / `done` / `error`。
可选字段：`agent`、`title`、`tool`、`needs_attention`、`quick_actions`（最多 3 个）、`ttl_secs`（默认 120，0=不过期）、`updated_at_ms`。
`waiting_approval` 且未提供 `quick_actions` 时自动补：批准(ENTER) / 拒绝(ESC) / 中断(CTRL+C)。

## 1. 零依赖推送脚本（Windows PowerShell）

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\push-status.ps1 `
  -Agent deepseek_harness -State waiting_approval -Title "DeepSeek Harness" `
  -Summary "Waiting to run cargo test" -Tool run_command -Attention
```

- 脚本会自动探测 `18787..18802`，直到任一端口返回 200；
- 控制台未启动或端口被旧版占用时静默退出（exit 0），不阻塞 Agent；
- `-QuickActionsJson '[]'` 可自定义快捷按钮；
- `-TtlSecs 120` 控制过期时间，0 表示不过期。

## 2. Claude Code Hooks 示例

把 `claude-code-hooks.example.json` 的 `hooks` 合入 Claude Code `settings.json`，
把其中的脚本路径替换为本机实际路径即可。事件映射：

- `UserPromptSubmit` → `thinking`
- `PreToolUse` / `PostToolUse` → `tool_use` / `thinking`
- `Notification` → `waiting_approval` + `-Attention`
- `Stop` → `done`

## 3. DeepSeek Harness（DSH）

本机 DSH 以 Node Web 进程运行，会话数据为 zstd 压缩的 `session.v4.jsonl.zstd`，
没有可直接 tail 的明文状态日志；DSH 提供 Claude Code 兼容 hooks 能力
（`hooks-claude-code` 包）。可使用 `deepseek-harness-hook.example.json` 接入，
或直接在配置中设置 `agent_status_file` 指向任意 JSON / JSONL 状态文件。

