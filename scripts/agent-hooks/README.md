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

## 4. ChatGPT 桌面版（OpenAI Codex App）— 推荐 A：Codex Hooks

本机「ChatGPT」桌面应用即 `OpenAI.Codex`（进程 `ChatGPT.exe`），它不会向 DSH / Claude
的状态文件写入，也没有 `/api/agent/status` 调用，所以此前手机只能看到前景窗口兜底的
`agent:"window", state:"idle"`（永远「待命」）。Codex 自带 hooks 生命周期事件，可把真实
任务进度推给 VibeMote。

### 一键安装（幂等）

```powershell
node scripts/agent-hooks/install-codex-hooks.mjs
# 只检查当前信任状态（不写入）：
node scripts/agent-hooks/install-codex-hooks.mjs --check
```

脚本做三件事（Windows，零依赖，需 Node）：

1. 把 7 个事件合并进 `%USERPROFILE%\.codex\hooks.json`（保留已有 hooks）；
   `commandWindows` 用 `%LOCALAPPDATA%\VibeMote\node.exe`（`node.exe` 的硬链接，路径无空格，
   避免 Codex 的 Windows shell 包装无法解析带引号的 `C:\Program Files\...` 路径）。
2. 启动一次性 `codex app-server` 调 `hooks/list` 拿到每个 hook 的 `key` 与 `currentHash`，
   把 `[hooks.state.'<key>'] trusted_hash / trusted_content_hash`（TUI `/hooks` 信任时写的同款
   条目）写入 `%USERPROFILE%\.codex\config.toml` 末尾的 `# >>> vibemote-codex-hooks >>>` 标记块
   （写前自动备份 `*.bak-vibemote-<时间戳>`，不动其余内容）。
3. 再次 `hooks/list` 校验每个 VibeMote hook 的 `trustStatus == trusted`。

> 安装后需**重启 ChatGPT 桌面应用**，新建/继续的会话才会加载这些 hooks。
> 若更换了 `hooks.json` 路径或改了安装器命令，重跑一次安装器即可重新信任（hash 会变）。

### 事件映射（`codex-hook.mjs`）

| Codex 钩子事件 | VibeMote 状态 | 手机卡片 |
|---|---|---|
| `UserPromptSubmit` | `thinking` | 思考中 · Processing prompt |
| `PreToolUse` | `tool_use`（tool = 输入里的 `tool_name`，如 `Bash` / `exec`） | 调用工具 · Running tool: Bash |
| `PermissionRequest` | `waiting_approval` + `needs_attention` | 等待确认 · 琥珀高亮 + 轻震 |
| `PostToolUse` | `thinking` | 思考中 · Tool finished |
| `Stop` | `done`（30s 后 TTL 回落 idle） | 已完成 |
| `Interrupt` / `SessionEnd` | `idle` | 待命 |

- 活跃态 `ttl_secs=1800`，避免长任务中途过期回落 idle；`Stop` 30s 后自动回落。
- 脚本直接 `POST http://127.0.0.1:18787/api/agent/status`（自动扫描 18787..18802），
  stdout 保持为空、始终 exit 0，不阻塞工具调用；`VIBEMOTE_PORT` 可指定端口，
  `VIBEMOTE_CODEX_HOOK_DEBUG=<文件>` 可记录每次事件与 POST 结果用于排查。
- `waiting_approval` 且未自定义按钮时，VibeMote 自动补 批准(ENTER) / 拒绝(ESC) / 中断(CTRL+C)。
  ChatGPT 桌面版的审批是应用内 UI，是否能被 ENTER 直接确认取决于其焦点，按需在
  `codex-hook.mjs` 的 `permissionrequest` 映射里补 `quick_actions`。

### 实测方式（不经桌面 UI 的等价调用）

`codex exec` 不会触发 hooks；桌面应用走的是 app-server 路径，可用同一路径验证：
启动 `codex app-server` → `initialize` → `thread/start` → `turn/start`，期间观察
`hook/started`、`hook/completed` 通知与 `GET /api/agent/status` 的状态序列
（实测：`thinking → tool_use(Bash) → thinking → done`）。


