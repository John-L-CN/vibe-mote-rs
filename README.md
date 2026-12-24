# VibeMote RS v0.0.3

**一套 PC 服务端，双形态并行在线**：把 **Google TV / Chromecast 实体蓝牙遥控器** 和 **Android 5.0+ 手机（WiFi / USB / 蓝牙 SPP 三通道统一接入，全功能满血）** 变成 Windows 上的 Vibe Coding 语音/快捷控制台。

- **Google TV 实体遥控器形态**：按住实体遥控器语音键说话 → 豆包输入法 ASR 流式识别 → 实时上屏 → 松手二次纠错润色；USBPcap 原生接管 14 个普通按键；与手机端做严格语音源隔离，互不掐断、互不串音。
- **Android 手机遥控器形态**：Cargo Workspace 双端共享 Rust 核心，WiFi 局域网（`ws://<PC-IP>:18788` + UDP `18789` 自动发现）/ USB `adb reverse` 有线兜底 / **蓝牙 SPP（Classic RFCOMM 串口，Android 5.0+ 全系支持）** 三种通道全部连入同一个 PC 服务端，共享 6 位配对码与持久 Token、单活跃操控端抢占替换、12 套 AI Agent 预设模板同步、PC 前景窗口自动跟随、Agent/Harness 状态回显与 Apple HIG 极简双主题界面。

> 本项目是 [Tilkmilk/vibe-mote](https://github.com/Tilkmilk/vibe-mote)（MIT License）的 Rust 重写与双端架构升级版：
> 不依赖 Python / 虚拟声卡 / 输入法按键注入，PC 端单进程常驻、内存占用十几 MB 量级，Android 端原生核心库单 ABI 不足 1 MB。

> 豆包输入法 ASR / 二次纠错（`text_organization`）协议流程为本项目作者自研实现：
> 匿名设备注册 → 取 `app_key` → 16 kHz PCM WebSocket 流式识别 → 松手后智能文字整理。

---

## 一套服务端 · 双形态 / 三通道

| 形态 / 通道 | 支持系统 | 走线 / 端口 | 能力 | 说明 |
|---|---|---|---|---|
| **Google TV 实体遥控器** | Chromecast / Google TV 蓝牙遥控器 | BLE ATVV（语音 ADPCM）+ USBPcap（14 个普通按键） | 豆包实时语音 + 二次润色、流式上屏、14 键映射与长按滚屏、悬浮麦克风标志 | 与手机端同理共用 `DaemonState`，语音源严格隔离 |
| **WiFi 上位机** | Android 5.0+（API 21+） | 局域网 `ws://<PC-IP>:18788`；UDP 发现 `18789` | 豆包流式 ASR + 二次润色、实时字幕、触控板、常用工具、12 套模板双向同步、前景窗口自动跟随、动作卡轻编辑、Harness 状态回显 | 手机与 PC 同一局域网；PC 控制台显示局域网 IP 与 6 位配对码，首次配对后持久 Token 免配对码重连 |
| **USB 有线兜底** | Android 5.0+ | `adb reverse tcp:18788 tcp:18788` → `ws://127.0.0.1:18788` | 与 WiFi 完全相同 | 无 WiFi / 公共网络 / 纯净局域网环境；App 内「USB 有线直连」一键连接 |
| **蓝牙 SPP（Classic）** | Android 5.0+（API 21+，无版本限制） | 蓝牙 RFCOMM 串口（服务 UUID `b8c5e310-7d4a-4f2b-9a1e-5c8d3f2a0001`，SDP 名称 `VibeMote SPP`，5 字节帧头流式分帧） | **与 WiFi/USB 完全一致**：豆包实时中文语音、字幕回显、触控板、常用工具、12 套模板同步、Harness 状态回显 | 手机先在系统蓝牙中与电脑配对，再在 App「蓝牙（连服务端）」一键直连；无需 WiFi；与 WiFi/USB 共用鉴权、Token 与抢占替换 |

> WiFi / USB 走明文 `ws://`（Android Rust 核心库不编入 TLS，保证 `.so` 极小且低功耗）；蓝牙 SPP 走流式二进制分帧（`[1B kind][4B u32 BE len][payload]`，`0x01` = UTF-8 JSON、`0x02` = 16 kHz 单声道 PCM16 LE）。`vibemote-core::framing` 为双端唯一协议真相源，PC 端在桌面完成单元测试。

---

## Cargo Workspace 双端架构

```text
vibe-mote-rs/
├── Cargo.toml                         # Cargo Workspace（version 0.0.3, edition 2021, MIT）
├── README.md
├── scripts/
│   ├── agent-hooks/                   # Agent 状态接入：push-status.ps1 与 Hooks 配置示例
│   ├── build-android-rust.ps1         # Windows 一键交叉编译 Android .so（cargo-ndk, API 21）
│   └── build-android-rust.sh          # Linux / macOS 一键交叉编译 Android .so
├── crates/
│   ├── vibemote-core/                 # 双端 100% 共享 · 纯 Rust 无平台/异步依赖
│   │   └── src/
│   │       ├── protocol.rs            # ClientMsg / ServerMsg / DiscoverReply（version = 1）
│   │       ├── presets.rs             # 12 套 Agent 预设、4 个固定动作、宏 Schema、窗口匹配
│   │       ├── framing.rs             # 蓝牙 SPP 共用分帧协议：UUID / SDP 名 / 5B 帧头编解码 / 256KB 上限
│   │       └── pcm.rs                 # 16 kHz PCM16 分帧（640B = 20ms）、软限幅、RMS 电平
│   ├── vibemote-pc/                   # Windows 上位机（二进制名 v0.0.3：vibe-mote-rs.exe）
│   │   ├── src/
│   │   │   ├── main.rs                # DaemonState 统一调度（双端语音源隔离 / on_voice_* / on_macro / on_scroll）
│   │   │   ├── server.rs              # 0.0.0.0:18788 WS 服务 + PIN/Token + UDP 18789 发现 + 共享 Shared
│   │   │   ├── bt_server.rs           # Win32 Winsock2 蓝牙 RFCOMM/SPP 服务端（SDP 注册 + 单连接收发 + 优雅降级）
│   │   │   ├── window_watch.rs        # Win32 前景窗口进程名/标题识别 → 自动推荐模板
│   │   │   ├── harness_watch.rs       # Agent 状态文件（JSON / JSONL）增量 tail 监听
│   │   │   ├── audio.rs               # 保留 Chromecast ADPCM 链路 + 复用 vibemote-core::pcm
│   │   │   ├── keys.rs                # OEM 键位 + 精细滚轮 + 复合宏执行引擎
│   │   │   ├── config.rs              # 手机服务端 / 蓝牙 SPP 配置（向后兼容旧 config.json）+ presets.json
│   │   │   ├── console.rs             # 本地网页控制台（127.0.0.1:18787）+ 手机/模板 API
│   │   │   ├── doubao.rs              # 豆包 ASR / 二次纠错
│   │   │   ├── input.rs               # TyperWorker 与 Grapheme diff 上屏
│   │   │   └── logging.rs / overlay.rs / remote.rs
│   │   └── web/index.html             # 本地网页控制台（状态 / 手机遥控含蓝牙 SPP 开关 / 模板 / 日志）
│   └── vibemote-android/              # Android 原生核心库 cdylib + rlib
│       └── src/
│           ├── discovery.rs           # UDP 18789 局域网主机自动发现
│           ├── net.rs                 # 同步轻量 WS 客户端、指数退避重连、10s Ping/Pong RTT、PCM 分帧
│           └── jni_bridge.rs          # 薄 JNI 桥（全方法 catch_unwind + 零 unwrap；含 SPP PCM 导出）
└── android/                           # 薄 Kotlin UI & 系统 API 外壳（minSdk = 21, targetSdk = 34）
    └── app/src/main/
        ├── AndroidManifest.xml
        ├── res/                       # Deep Space / Ceramic Light 双主题、VectorDrawable、Ripple、竖/横屏布局
        └── java/com/vibemote/
            ├── bridge/RustCore.kt     # JNI 声明与主线程回调分发（含 SPP PCM 封装）
            ├── ui/                    # MainActivity、灵动胶囊、字幕卡、Bento Deck、惯性滚轮条、语音主场、防烧屏暗屏、各 Bottom Sheet
            ├── audio/MicStreamer.kt   # AudioRecord 16kHz PCM16（默认送 Rust WS；蓝牙 SPP 自定义 feed）
            ├── transport/             # RemoteTransport / WifiUsbTransport / BtSppTransport / ConnectionPrefs
            └── service/ConnectionService.kt  # 前台保活 + 网络恢复即时重连
```

---

## 12 套内置 AI Agent 预设模板

每套模板含 **上区 6 个动态上下文动作卡** + **下区 4 个固定肌肉记忆锚点**（发送 `Enter` / 停止 `Esc` / 撤销 `Ctrl+Z` / 切窗 `Alt+Tab`）。

| # | 模板 | 适用场景 | 动态动作（标签 / 快捷键） |
|---|---|---|---|
| 1 | `cursor` · Cursor | AI 代码编辑器 | Composer `Ctrl+I`、Chat `Ctrl+L`、行内编辑 `Ctrl+K`、全部接受 `Ctrl+Enter`、拒绝 `Ctrl+Backspace`、切终端 `` Ctrl+` `` |
| 2 | `claude_code` · Claude Code | 终端 AI 结对编程 | 切模式 `Shift+Tab`、`/compact`+Enter、`/clear`+Enter、`/cost`+Enter、中断 `Ctrl+C`、`继续`+Enter |
| 3 | `chatgpt` · ChatGPT | 对话与写作 | 新对话 `Ctrl+Shift+O`、复制回复 `Ctrl+Shift+C`、侧边栏 `Ctrl+Shift+S`、换行 `Shift+Enter`、`继续`+Enter、刷新 `Ctrl+R` |
| 4 | `gemini` · Gemini | Gemini Web / CLI | 上标签 `Ctrl+PageUp`、下标签 `Ctrl+PageDown`、`/clear`+Enter、`/compress`+Enter、`继续，给出完整实现`+Enter、新对话 `Ctrl+L` |
| 5 | `antigravity` · Antigravity | Google Antigravity | 对话 `Ctrl+L`、编辑 `Ctrl+I`、接受变更 `Ctrl+Enter`、命令面板 `Ctrl+Shift+P`、切终端 `` Ctrl+` ``、`继续`+Enter |
| 6 | `deepseek_harness` · DeepSeekRuntime | DeepSeekRuntime / DSH | `/compact`+Enter、`/clear`+Enter、中断 `Ctrl+C`、上标签 `Ctrl+PageUp`、下标签 `Ctrl+PageDown`、`继续`+Enter |
| 7 | `qoder` · Qoder | AI 编程 IDE | AI Chat `Ctrl+L`、Agent `Ctrl+I`、行内生成 `Ctrl+K`、全部接受 `Ctrl+Enter`、侧边栏 `Ctrl+B`、切终端 `` Ctrl+` `` |
| 8 | `zcode` · ZCode | ZCode AI 编辑器 | AI 面板 `Ctrl+L`、行内编辑 `Ctrl+K`、确认变更 `Ctrl+Enter`、切终端 `` Ctrl+` ``、上一项 `Ctrl+[`、下一项 `Ctrl+]` |
| 9 | `kimicode` · KimiCode | Kimi 编程助手 | 切模式 `Shift+Tab`、`/compact`+Enter、`/clear`+Enter、`/reset`+Enter、中断 `Ctrl+C`、上条历史 `Up` |
| 10 | `workbuddy` · WorkBuddy | 桌面 AI 工作助手 | 新建任务 `Ctrl+N`、复制 `Ctrl+C`、粘贴 `Ctrl+V`、`总结成精简要点`+Enter、`继续`+Enter、刷新 `Ctrl+R` |
| 11 | `trae` · Trae | Trae IDE | Builder/Chat `Ctrl+U`、内联编辑 `Ctrl+I`、接受变更 `Ctrl+Enter`、侧边栏 `Ctrl+B`、切终端 `` Ctrl+` ``、补全 `Tab` |
| 12 | `desktop` · 通用桌面 | 浏览器 / 桌面窗口 | 新标签 `Ctrl+T`、关标签 `Ctrl+W`、上标签 `Ctrl+PageUp`、下标签 `Ctrl+PageDown`、全屏 `F11`、显桌面 `Win+D` |

- **PC 前景窗口自动跟随**：手机已连接且 `auto_follow_preset == true` 且手机未手动锁定模板时，PC 每 800 ms 用 Win32 读取前景窗口进程名 / 标题并按 `match_preset`（先精确进程名，再标题关键词，大小写不敏感）推荐并推送 `PresetChanged`；未激活时线程阻塞零轮询、零 CPU 开销。
- **外置 `presets.json`**：程序目录 `presets.json` 同 id 条目覆盖内置模板、新 id 追加自定义模板；控制台可一键重置。旧文件残留的未知字段由 serde 自动忽略，向后兼容。
- **手机端轻编辑**：长按上区动态卡片可修改显示名称、快捷键、文本宏；WiFi / USB / 蓝牙 SPP 均经 `ClientMsg::UpdateAction` 同步写回 PC 端 `presets.json`，并保留本机 `LocalOverrides` 离线缓存。

---

## 手机端界面与能力（Android 5.0+）

- **Apple HIG 极简双主题**：默认 **Deep Space OLED 深空黑**（`#000000` / `#141416` / `#1C1C1E` + `1dp` 微高光描边 + Apple Blue `#0A84FF` / 聆听 `#30D158` / 润色 `#FF9F0A` / 错误 `#FF453A`）与 **Ceramic Light 陶瓷白**；无 Compose / Flutter / 实时 GPU 模糊，老机型可保持 60 fps。
- **四区主界面**（竖屏单手 + 横屏支架两套布局）：
  1. **顶部灵动状态胶囊**：连接状态呼吸点 + 模式标签（`WiFi` / `USB` / `蓝牙`）+ 实时 RTT 毫秒 + 当前 Agent 模板胶囊（点按弹出 12 套模板选择 Sheet，含自动跟随开关）+ 设置。
  2. **顶部双态 Live Activity 状态卡**：语音态（`listening` / `polishing` / `error`，或刚完成语音 3 秒内）保持豆包实时字幕；待命态显示 Agent / Harness 实时状态——彩色呼吸状态点 + 状态徽章 + Agent 标题 + 工具胶囊 + 最多 2 行摘要 + 底部 1–3 个上下文快捷审批胶囊按钮（点击经当前 transport 触发快捷键/宏）。`waiting_approval` 或 `needs_attention` 可触发柔和双脉冲震动并在防烧屏暗屏态微亮唤醒 5 秒。
  3. **中区三视图分段切换**（`指令` · `触控板` · `工具`，Segmented Pill + 触觉反馈），底部固定 4 键与 `VoiceDeckView` 始终常驻：
     - **指令（Agent Bento Deck）**：`2×3`（竖屏）/ `3×2`（横屏）动态动作卡，长按可编辑；右侧显示独立 `ScrollStripView`。
     - **触控板（`TrackpadView`，WiFi / USB / 蓝牙 SPP 三通道满血支持）**：深色磨砂圆角板（20dp 圆角 + 顶点阵纹理 + 顶部微高光，零 GPU 模糊）；主区单指非线性加速移动光标、轻点左键、快速双击左键、双击第二下按住拖拽、双指滚动、双指轻点右键；底部左右键区域按住支持拖拽；滚动推至上下极值区域可进入连续滚屏。**指令 / 触控板 / 工具三个标签页统一复用同一个外层 `ScrollStripView` 侧边滚动条**（单指边缘滚动不再由触控板内部单独绘制），并共用同一「自然滚动」开关：开启时手指上滑 → 页面上滚（与拖动滚动条同向），关闭时反向；触控板双指滚动也走同一方向逻辑。
     - **工具（`UtilityPanelView`）**：键入文本（弹出输入弹窗，`TypeText` 非阻塞输入中文/英文，可发送文本或发送并回车）、CLI 快捷审批排（`1` `2` `3` `y` `n` `Tab`）、常用编辑与系统（全选/复制/粘贴/保存/截图/锁屏）、方向键与媒体控制，右侧保留独立滚动条。
  4. **底部悬浮语音主场 `VoiceDeckView`**：Canvas 60 fps 对称声波柱（Rust 返回 RMS 电平驱动）；两种触摸交互方式：**按住说话**（大容差 + 上滑取消 + 左滑锁定免提）、**轻点开始 / 再点结束**；另有独立 **音量键 PTT** 开关（按住 `音量-` 说话、短按 `音量+` 发送 `Enter`），可与任意触摸方式同时开启、互不冲突。蓝牙 SPP 下由 `RustCore.sppPcmFeed` 将 16 kHz PCM16 切成 640B 帧以 `0x02` 二进制帧发送，波形与豆包流式语音与 WiFi/USB 完全一致。
- **设置新增触控与滚轮项**：`naturalScroll`（统一自然滚动开关：指令 / 触控板 / 工具三标签页共用，默认 true）、`scrollSensitivity`（0.5–2.5，默认 1.0）、`cursorSpeed`（0.5–3.0，默认 1.2）、`showSideScrollStrip`（默认 true，三标签页统一显隐侧边滚动条）、`agentAttentionWake`（默认 true）；另提供独立的「音量键 PTT」开关，可与触摸语音方式共存。
- **连接配对 Sheet**：
  - **WiFi / USB**：UDP 自动发现局域网电脑、手动 `IP:端口` + 6 位配对码、USB 有线直连 `127.0.0.1:18788`（附 `adb reverse` 命令）。
  - **蓝牙（连服务端）**：列出 Android 系统已配对电脑（Android 12+ 未授权 `BLUETOOTH_CONNECT` 时展示「授予蓝牙权限」按钮），输入 6 位配对码或已保存 Token 留空直连；提示「请先在系统蓝牙与电脑配对，并启动电脑端 VibeMote」。Android 5.0+ 全系可用。
- **旧手机桌面控制台专项**：
  - **保持屏幕常亮**（默认开启）与 **60 秒无操作防烧屏暗屏**：亮度压至 3%，纯黑底微光时钟 + 连接状态，每分钟缓慢位移数像素；轻触屏幕或按音量键毫秒级瞬醒并直接响应 PTT。
  - **前台保活服务 `ConnectionService`**：WiFi / USB / 蓝牙 SPP 连接活跃期间低优先级静默通知；WiFi / USB 监听网络恢复事件（`onLost → onAvailable`）自动通知 `RustCore` 即时重连；蓝牙 SPP 自身按 500ms → 1s → 2s → 3s 指数退避重连，`auth_error` 停止重连并弹窗提示重新输入配对码。
  - **卡片轻编辑**：见上文「手机端轻编辑」。

---

## 构建与运行

### PC 上位机（Windows 10/11 x64）

环境：Windows 10/11 x64、Rust stable（≥ 1.85；开发使用 1.100.1）。

```powershell
# 在仓库根目录（Cargo Workspace）
cargo test --workspace
cargo build --release -p vibemote-pc
# 产物：target\release\vibe-mote-rs.exe
vibe-mote-rs.exe --version   # vibe-mote-rs 0.0.3
```

把 `vibe-mote-rs.exe` 放到任意目录，同目录可放 `config.json`（首次运行自动生成 6 位 `mobile_pin` 并写回）；默认监听：

- 本地网页控制台：`http://127.0.0.1:18787`（只绑定回环；「手机遥控」页含蓝牙 SPP 开关与就绪状态）
- 手机 WebSocket 服务端：`0.0.0.0:18788`（被占用自动顺延；`mobile_enabled = false` 可关闭）
- UDP 自动发现：`0.0.0.0:18789`（应答 `DiscoverReply`，绝不暴露 PIN / Token）
- 蓝牙 SPP 服务端：Win32 RFCOMM/SDP（默认开启，`bt_server_enabled = false` 可关闭；无蓝牙适配器 / 蓝牙未开启 / SDP 注册失败时仅记录状态，绝不影响 WiFi/USB 与实体遥控器）

`vibe-mote-rs.exe --silent` 启动时不自动打开浏览器；托盘右键可打开控制台、强制结束语音、开关二次纠错等。

#### 手机遥控服务端安全与共存设计

- 新连接（WebSocket 与蓝牙 SPP 一致）必须在 **5 秒内** 发送首条 `ClientMsg::Hello`；校验 `token` 命中 `mobile_tokens` 或 `pin == mobile_pin`。
- 首次通过 6 位配对码认证时生成 UUID Token 并持久化到 `config.json`（最多 16 个已授权设备）；之后 WiFi / USB / 蓝牙 SPP 任一通道重连直接携带 Token 免配对码。
- 控制台可「刷新配对码」（旧 Token 保留）或「清空已授权设备」（清空 Token 并断开当前手机）。
- 新合法连接会平滑替换旧僵死连接（切 WiFi ↔ 蓝牙 SPP 自动替换）：旧的 WebSocket 连接或蓝牙写线程因发送端被释放而干净退出。
- 手机 Binary 音频帧（WS Binary / SPP `0x02` 帧）进入有界队列（32 帧），弱网突发积压时优先丢弃过期旧帧，保证实时低延迟；`Ping`/`Pong` 心跳（10 秒）计算实时 RTT。
- **双端语音源隔离**：`DaemonState` 记录当前语音源（`Remote` / `Mobile`）；异源按下 / 松手 / 取消被忽略，异源音频帧被丢弃；实体遥控器断线或重连循环清理时绝不影响手机端正在进行的录音与上屏，手机断线同理绝不影响实体遥控器会话；仅连接手机时托盘同样亮绿就绪。

### Android App（Android 5.0+，minSdk 21 / targetSdk 34）

环境要求：
- Android SDK（compileSdk 34）、Android NDK（开发用 28.2）、JDK 17+（开发使用 Android Studio JBR 21）
- Rust 目标：`rustup target add aarch64-linux-android armv7-linux-androideabi`
- `cargo-ndk`：`cargo install cargo-ndk`（4.x 使用 `-P 21` 指定 API 级别）

```powershell
# 1) 交叉编译 Android 原生核心 .so（arm64-v8a + armeabi-v7a）
powershell -ExecutionPolicy Bypass -File scripts\build-android-rust.ps1
# Linux / macOS：
#   bash scripts/build-android-rust.sh

# 2) 构建 Debug APK 并运行 Lint
cd android
./gradlew assembleDebug lintDebug
# 产物：android/app/build/outputs/apk/debug/app-debug.apk（versionName 0.0.3 / versionCode 3）
```

USB 有线兜底（手机开启 USB 调试并连接电脑）：

```powershell
adb reverse tcp:18788 tcp:18788
```

然后在 App 顶部状态 → 连接 Sheet →「USB 有线直连（127.0.0.1:18788）」。WiFi 模式下点「扫描局域网电脑」自动发现 PC，或手动填写 `PC-IP:18788` 与 PC「手机遥控」页显示的 6 位配对码。蓝牙 SPP 模式下先在系统蓝牙与电脑配对，再在连接 Sheet「蓝牙（连服务端）」点选已配对电脑连接。

### USB 调试实机验证流程

已在 Android 10 真机上通过 USB 调试 + `adb reverse` 验证完整链路：

1. 安装并清数据：`adb install -r -d android/app/build/outputs/apk/debug/app-debug.apk`；`adb shell pm clear com.vibemote`。
2. 授权录音：`adb shell pm grant com.vibemote android.permission.RECORD_AUDIO`；如系统仍拦截录音（部分定制 ROM 上 `cmd appops get com.vibemote RECORD_AUDIO` 仍显示 `ask`），再执行 `adb shell cmd appops set com.vibemote RECORD_AUDIO allow`，或直接使用 App 内的权限弹窗授权。
3. 建立 USB 回环：`adb reverse tcp:18788 tcp:18788`；启动 App，从顶部状态打开连接 Sheet，输入 PC 控制台显示的 6 位配对码，点「USB 有线直连（127.0.0.1:18788）」。
4. PC 日志应出现来自 `127.0.0.1` 的 `手机已连接：…版本 0.0.3…方式：WiFi / USB WebSocket`；App 顶部胶囊显示 `USB` 与实时 RTT 毫秒数。
5. 实测已通过：PIN 配对、持久 Token 保存、杀进程后自动重连、模板自动跟随、动作卡触发、触控板鼠标移动与 `ConnectionService` 前台保活通知。
6. 语音前提：需要系统音频输入设备可用且 AppOps `RECORD_AUDIO` 为允许；若设备返回 `AudioRecord ... status -1 / error -20`（`dumpsys media.audio_flinger` 显示 `AUDIO_DEVICE_NONE`），属于设备音频输入路由不可用；若权限已授但 AppOps 仍为 `ask`，App 会弹出「麦克风被系统限制」并引导打开应用权限设置。两种情况都会提示麦克风错误并取消本次语音，需在麦克风输入可用的设备 / 系统上验证豆包实时语音链路。

### 自检 / 调试命令（PC debug 构建带控制台输出）

```powershell
vibe-mote-rs.exe register                     # 重新匿名注册并取 token，打印 device_id
vibe-mote-rs.exe organize "嗯那个就是明天早上八点开会议别忘了带那个图纸"
vibe-mote-rs.exe --transcribe work\test.wav   # 16 kHz / 单声道 / PCM16 WAV，走流式识别
vibe-mote-rs.exe --transcribe work\test.wav --organize
vibe-mote-rs.exe --demo-overlay 5             # 预览悬浮麦克风标志（蓝 → 橙）
vibe-mote-rs.exe --demo-type                  # 光标放进记事本后运行，预览流式替换上屏
vibe-mote-rs.exe --version                    # vibe-mote-rs 0.0.3
```

---

## 配置项（`config.json`）

| 字段 | 默认 | 说明 |
|---|---|---|
| `remote_addr` | `""` | Google TV 遥控器蓝牙地址（`AA:BB:CC:DD:EE:FF`），保存后热重连 |
| `streaming` | `true` | 中间结果实时上屏；`false` 为松手后一次性上屏 |
| `organize` | `true` | 松手后调用豆包「二次纠错 / 智能文字整理」 |
| `space_cn_en_nb` / `space_newline` | `false` | 传给 `text_organization` 的空格选项 |
| `app_name` | `com.android.chrome` | ASR 会话场景字段 |
| `gain` / `agc` | `4.0` / `true` | 遥控器麦克风增益 / AGC |
| `overlay` | `true` | 显示悬浮麦克风标志 |
| `context_history` / `builtin_hotwords` / `hotwords` | `true` / `true` / `[]` | 上下文历史、内置热词、自定义热词 |
| `keys_enabled` / `att_hid_handle` / `key_map` | `true` / `0x0029` / 默认映射 | Google TV 实体遥控器的 USBPcap 普通按键接管（`att_hid_handle` 是实体遥控器的 ATT HID 报告句柄，与手机端无关） |
| `mobile_enabled` | `true` | 启用手机 WebSocket 服务端（WiFi / USB） |
| `mobile_port` | `18788` | 手机 WebSocket 端口（被占用自动顺延） |
| `mobile_pin` | 自动生成 6 位数字 | 手机配对码（WiFi / USB / 蓝牙 SPP 通用），空时自动生成并保存 |
| `mobile_tokens` | `[]` | 已配对设备持久 Token（三通道通用，上限 16） |
| `bt_server_enabled` | `true` | 启用蓝牙 SPP 服务端（支持热启停；无蓝牙硬件 / SDP 失败仅状态降级） |
| `auto_follow_preset` | `true` | PC 前景窗口自动跟随推荐模板 |
| `active_preset` | `"cursor"` | 当前 Agent 预设 id |
| `agent_status_file` | `""` | 可选：JSON / JSONL 状态文件路径（空 = 自动探测已知默认路径） |
| `agent_status_watch` | `true` | 手机已连接时监听 Agent 状态文件 |

## Agent / Harness 状态接入（v0.0.3 保留）

PC 上位机回环控制台（`127.0.0.1:18787` 起顺延）新增：

| 方法 | 路径 | 说明 |
|---|---|---|
| `POST` | `/api/agent/status` | 接收 `AgentStatusPayload` JSON；也兼容极简 `{"state":"waiting_approval","summary":"等待确认执行命令"}`，缺省字段自动补齐（`waiting_approval` 默认 `quick_actions` = 批准 `ENTER` / 拒绝 `ESC` / 中断 `CTRL+C`） |
| `DELETE` | `/api/agent/status` | 手动清空状态并回落 `idle` |
| `GET` | `/api/agent/status` | 返回当前缓存的 `AgentStatusPayload` 或 `null` |

- **状态值**：`idle` / `thinking` / `tool_use` / `waiting_approval` / `done` / `error`。
- **字段**：`agent`、`state`、`title`、`summary`、`tool`（可选）、`needs_attention`、`quick_actions`（最多 3 个）、`ttl_secs`（默认 120，0 表示不过期）、`updated_at_ms`。
- **TTL**：过期自动回落 `idle` 并推送手机；状态同步进 `Welcome` 快照，断线重连立即恢复（WiFi / USB / 蓝牙 SPP 一致）。
- **文件监听**：`agent_status_file` 指向 JSON 状态文件或追加式 JSONL 日志，`harness_watch.rs` 增量 tail 解析并推送（仅在手机已连接且 `agent_status_watch == true` 时活跃，未激活时阻塞零轮询）。
- **前景窗口兜底**：无任何活跃显式状态时，前景窗口切换可推送 `agent: "window", state: "idle"` 的轻量兜底卡片。
- **零依赖推送脚本与 Hooks 示例**：`scripts/agent-hooks/push-status.ps1`（参数 `-Agent -State -Title -Summary -Tool -Attention`，自动探测 `18787..18802`，静默失败）、`claude-code-hooks.example.json`、`deepseek-harness-hook.example.json`、`README.md`。
- **ChatGPT 桌面版（OpenAI Codex App）**：`scripts/agent-hooks/install-codex-hooks.mjs` 一键把 7 个 Codex 生命周期 hooks（`UserPromptSubmit` → `thinking`、`PreToolUse` → `tool_use`、`PermissionRequest` → `waiting_approval` + 轻震、`PostToolUse` → `thinking`、`Stop` → `done`、`Interrupt` / `SessionEnd` → `idle`）合并进 `~/.codex/hooks.json`，并用 `codex app-server` 的 `hooks/list` 哈希写入 `[hooks.state.*]` 信任条目；安装后重启 ChatGPT 桌面应用。详见 `scripts/agent-hooks/README.md` 第 4 节。
- **悬浮麦克风标志加固（2026-12-24）**：每次 `WM_APP_SHOW` 重新 `SetWindowPos(HWND_TOPMOST, SWP_SHOWWINDOW)` 重申置顶（防止被其他置顶窗口/全屏盖住后长时间不显示）；显示/隐藏/`UpdateLayeredWindow` 失败写入 `client.log` 便于排查；仍按住自动续接或已排队下一段时不再先 `hide` 再 `show`。

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\agent-hooks\push-status.ps1 `
  -Agent deepseek_harness -State waiting_approval -Title "DeepSeekRuntime" `
  -Summary "等待确认执行命令" -Attention
```

外置模板文件 `presets.json`（程序目录）可覆盖内置 12 套模板或追加自定义模板；控制台「恢复默认模板」会删除该文件恢复内置模板。

---

## 传输协议速览（version = 1）

### WebSocket（WiFi / USB）

- 帧格式：JSON 文本消息（均带扁平 `"type"` 字段，`#[serde(tag = "type", rename_all = "snake_case")]`），Binary 帧为手机 16 kHz 单声道 PCM16 字节流。
- **手机 → PC**：`hello`、`ping`、`voice_start`、`voice_end`、`voice_cancel`、`action_trigger`、`macro`、`scroll`、`preset_select`、`preset_auto_follow`、`update_action`、`mouse_move`、`mouse_button`、`mouse_click`、`type_text`、`key`。
- **PC → 手机**：`welcome`（含 `token`、`presets`、`fixed_actions`、`active_preset`、`auto_follow`、可选 `agent_status`）、`auth_error`、`pong`、`state`（`phase` / `partial` / `final_text` / `error` / `level`）、`preset_changed`、`presets_updated`、`agent_status`。
- **UDP 发现**：广播 `VIBEMOTE_DISCOVER_V1` 到 `255.255.255.255:18789`（并兼容 /24 子网广播），PC 单播回复 `DiscoverReply { protocol_version, server_version, host_name, ws_port, active_preset }`。

### 蓝牙 SPP（Classic RFCOMM 串口）

- 服务：SDP `VibeMote SPP`，UUID `b8c5e310-7d4a-4f2b-9a1e-5c8d3f2a0001`（`vibemote-core::framing` 常量，PC `bt_server.rs` 与 Android `BtSppTransport` 双端共用）。
- 分帧：`[1B kind][4B u32 big-endian len][payload]`，单帧负载上限 `256 KB`；`kind = 0x01` 为 UTF-8 JSON（`ClientMsg` / `ServerMsg`，与 WebSocket 完全同一套消息），`kind = 0x02` 为 16 kHz 单声道 PCM16 LE 音频块（每帧 640B = 20 ms）。
- 语义与 WebSocket 一致：首帧 5 秒内 `hello` 鉴权 → `welcome` 签发/复用 Token → 单活跃连接抢占 → `ping`/`pong`（10 秒）→ `voice_start` / 二进制音频帧 / `voice_end` / `voice_cancel` → 全部动作、触控、模板、状态消息。
- 连接生命周期与并发写保护：`Shared::send_if_current(id, msg)` 仅在 `id` 仍为当前活跃客户端时投递消息（被新连接抢占后立即返回 `false` 并关闭旧连接）；Welcome 先排入写队列首条，再把发送端 `out_tx` 注册进 `Shared`，整个 RFCOMM 套接字由唯一写线程串行写出，避免 `State` / `AgentStatus` 下发与 Welcome 并发写造成帧撕裂。
- 优雅停止：保存绑定得到的 `bound_addr`（含 `btAddr` 与协议栈分配的 RFCOMM 端口），停止或接收线程启动失败回滚时均以完整的 `CSADDR_INFO` + `dwNumberOfCsAddrs = 1` 调用 `WSASetServiceW(RNRSERVICE_DELETE)` 注销 SDP。

---

## 已有 PC 功能（保留零回归）

- **BLE ATVV 语音直连**：WinRT 按蓝牙地址直连 `BluetoothLEDevice`，订阅 ATVV 音频 / 状态特征，事件驱动断线检测。
- **USBPcap 普通按键接管**：官方签名 USBPcap 旁路读取蓝牙适配器 USB ACL 包，严格 IN / ACL / L2CAP / ATT 校验与多设备 ACL Handle 隔离；支持 14 键映射、3 套预设、长按连续滚屏、`TEXT:...` 文本宏、热启停。
- **豆包 ASR 流式识别 + 二次纠错**：16 kHz / 单声道 / PCM16，20 ms 一帧；松手后智能文字整理，失败沿用原文。
- **非阻塞流式上屏**：独立串行 `TyperWorker` + `SendInput` + `KEYEVENTF_UNICODE`，按 Grapheme Cluster 对齐公共前缀并最小 diff 替换。
- **悬浮麦克风标志 + 系统托盘**：底部居中纯 Win32 像素级透明分层窗口，不抢焦点、可点击穿透；自绘 5 状态托盘图标。
- **本地网页控制台**：`http://127.0.0.1:18787`（仅回环 + Host/Origin 校验），状态 / 语音 / 按键 / 手机遥控（含蓝牙 SPP 服务端开关与连通状态）/ 设置 / 日志。

---

## 已知注意事项

- **Windows 防火墙 / 局域网接入**：手机 WiFi 模式下需允许 `vibe-mote-rs.exe` 入站 TCP `18788`（WebSocket）与 UDP `18789`（自动发现），且手机与 PC 同一网段；Windows 网络为「公用」时默认拦截入站。建议仅放行本地子网（RemoteAddress `LocalSubnet`）+ 该程序路径；USB `adb reverse` 走回环，不受影响。
- **USBPcap**：普通按键接管需安装 [USBPcap](https://desowin.org/usbpcap/) 并重启；未安装不影响语音功能。
- **输入框焦点**：松手上屏替换依赖仍聚焦语音前输入框；中途切走窗口会自动停止退格避免误删其他窗口内容。
- **权限**：手机端首次语音需要 `RECORD_AUDIO` 运行时权限；Android 12+ 使用蓝牙 SPP 需要 `BLUETOOTH_CONNECT` 运行时权限（未授权时连接 Sheet 蓝牙页显示授权按钮）；Android 5.0–11 使用普通 `BLUETOOTH` / `BLUETOOTH_ADMIN` 权限，蓝牙连接全系可用；无需 `BLUETOOTH_ADVERTISE`。
- **蓝牙 SPP 使用条件**：电脑端需有蓝牙适配器并开启系统蓝牙，且「手机遥控」页「蓝牙 SPP 服务端」开关开启；手机需先在系统蓝牙中与电脑完成配对。无蓝牙适配器 / 蓝牙关闭 / SDP 注册失败时，电脑端仅记录未就绪原因，WiFi/USB 与实体遥控器不受影响。
- **凭据安全**：`doubao_creds.json`、`config.json`（含 `mobile_pin` / `mobile_tokens`）与 `presets.json` 均为本地运行时文件，已写入 `.gitignore`，不要提交到仓库。
- **服务端行为**：偶发 `service discovery failure` 时程序会自动换新凭据并重试（最多 2 次）。
- **构建缓存**：Android `jniLibs` 由 `scripts/build-android-rust.*` 生成且已忽略，提交仓库的只有源码与构建脚本。

---

## 更新记录

- **v0.0.3（2026-12-23）**：一套 PC 服务端双端共存加固 + 蓝牙 SPP 统一接入——移除旧手机蓝牙直连回退通道与相关原生导出，新增双端共用 `vibemote-core::framing`（5 字节流式分帧、256KB 上限、`BT_SPP_SERVICE_UUID_STR` / `BT_SPP_SERVICE_NAME`）；PC 新增 `bt_server.rs`（Win32 Winsock2 RFCOMM/SDP 服务端、单连接收发、优雅降级、`bt_server_enabled` 热启停）并与 WS 共用 `Shared` 鉴权 / 抢占 / Welcome / 音频队列；修复实体遥控器与手机语音源隔离（`VoiceSource`、异源按下/松手/取消/音频忽略、断线仅收尾同源会话），托盘在仅手机连接时同样就绪；Android 新增 `BtSppTransport.kt`（Android 5.0+ 全系 RFCOMM、指数退避重连、10s 心跳 RTT、`sppPcmFeed` 分帧语音）与连接 Sheet 蓝牙（连服务端）页，JNI 新增 SPP PCM 导出；修复蓝牙 SPP 抢占时旧连接未及时退出（`Shared::send_if_current` 校验活跃连接）、Welcome 与状态推送并发写同一 RFCOMM 套接字（Welcome 排入写队列首条 + 单写线程串行发送），以及停止 / 回滚时 SDP 注销缺少完整绑定地址（保存 `bound_addr` 并用完整 `CSADDR_INFO` 注销）；模板自动跟随补充网页版 DSH 标题关键词（`DeepSeekRuntime` / `DeepSeek` / `DSH`）并保留 Antigravity 浏览器标题匹配；Android 设置中「音量键 PTT」改为与触摸方式共存的独立开关（旧版互斥选择自动迁移），并新增系统 AppOps 拦截 `RECORD_AUDIO` 时的设置引导；指令 / 触控板 / 工具三个标签页统一复用同一个外层侧边滚动条 `ScrollStripView` 与同一自然滚动方向开关（移除触控板内部独立边缘滚动带与独立开关，修正开启自然滚动时方向相反的问题）；版本号统一为 `0.0.3`。
- **v0.4.0（2026-12-23）**：触控板 + 常用工具 + 双轨滚轮 + Agent/Harness 状态实时回显——协议扩展鼠标移动/按键/点击、TypeText、Key 与 `AgentStatusPayload`；PC 端 SendInput 鼠标合成、`/api/agent/status` 接口、状态文件 JSON/JSONL 监听与 TTL/窗口兜底；Android 新增触控板视图、工具视图、三视图分段切换、双态状态卡与 5 项触控/提醒设置；升级两段式滚动条；第 6 套模板统一为 `DeepSeekRuntime`。
- **v0.0.1（2026-12-23）**：首个 Windows + Android 双端发布版（基于 v0.3.0 内部基线）——补齐 Android 14+ `connectedDevice` 前台服务权限与降级；修复惯性滚轮回弹动画；修复手机连续语音缓冲误清与 `polishing` 状态回推；第 6 套模板统一为 `DeepSeek`（保留 `DeepSeekRuntime` 关键词兼容）；清理临时构建日志。
- **v0.3.0（2026-12-23）**：双端 Rust 架构升级（Phase 0–5）——Cargo Workspace + 双端共享 `vibemote-core`（协议 / 12 套 Agent 预设 / PCM16 分帧）；PC 端 `DaemonState` 统一语音与动作状态机、手机 WiFi/USB WebSocket 服务端（PIN/Token 鉴权、UDP 自动发现、有界音频队列）、前景窗口自动跟随、网页控制台「手机遥控」页；Android 原生核心库（同步 WS 客户端、指数退避重连、10s 心跳 RTT、JNI 桥）与 minSdk 21 的 Kotlin App（Deep Space / Ceramic Light 双主题、Bento 矩阵 + 滚轮条 + 语音主场、WiFi/USB 双模式、防烧屏暗屏、前台保活、卡片轻编辑）。
- **v0.2.2（2026-12-22）**：统一事件循环零待机轮询（0% 待机 CPU）；ASR 收尾阶段节流与回包处理；Grapheme diff 上屏；BLE 事件驱动断线检测；USBPcap 热启停与严格校验；异步控制台 + `log_seq` 增量日志轮询；Error 静止帧停定时器 + 自绘 5 状态托盘图标。
- **v0.2.1（2026-12-21）**：修复连续说话上一段收尾被新按键取消导致内容丢失；松手后多收 180 ms 尾巴音频；空白识别不再闪红；服务端提前结束且有文字时自动续接聆听。
- **v0.2.0（2026-12-21）**：悬浮标志固定在主屏底部居中；重复按下 / 聆听 120 秒 / 润色 25 秒兜底；网页控制台。

---

## 参考与致谢

- **上游原项目**：[Tilkmilk/vibe-mote](https://github.com/Tilkmilk/vibe-mote)（MIT License）—— 本项目的最初起源：Google TV 遥控器 ATVV 语音 / 按键桥接、音频参数与网页控制台初始美学均源于它，谨向原作者致以诚挚感谢。
- **社区协议交叉参考**：`@ziuchen/doubaoime-asr@1.0.0`（MIT License）。
- **底层驱动**：[USBPcap](https://desowin.org/usbpcap/) —— Windows 端免注入原生接管 Chromecast 遥控器普通按键。
- **Rust 侧开源库**：`windows-rs`（MIT / Apache-2.0）、`tokio`（MIT）、`tokio-tungstenite`（MIT）、`tungstenite`（MIT）、`futures-util`（MIT / Apache-2.0）、`serde` / `serde_json`（MIT / Apache-2.0）、`ureq`（MIT / Apache-2.0）、`unicode-segmentation`（MIT / Apache-2.0）、`uuid`（MIT / Apache-2.0）、`jni-rs`（MIT / Apache-2.0）、`cargo-ndk`（MIT / Apache-2.0）。
- **Android 侧开源库**：`AndroidX`（Apache-2.0：AppCompat、Core KTX、ConstraintLayout、RecyclerView）、`Kotlin Coroutines`（Apache-2.0）。

## License

MIT（见 `LICENSE`）。
