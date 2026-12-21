# VibeMote RS

把 **Google TV / Chromecast 蓝牙遥控器**变成 Windows 上的「按住说话 → 豆包输入法 ASR → 流式上屏 → 松手润色」语音输入设备。

这是 [Tilkmilk/vibe-mote](https://github.com/Tilkmilk/vibe-mote) 的 **Rust 重写版**：不依赖 Python / 虚拟声卡 / 输入法注入，单进程常驻，内存占用只有十几 MB 量级。

> 语音识别直接对接 **豆包输入法 ASR**（不是 TTS）：匿名设备注册 → 取 `app_key` → WebSocket 流式识别（16 kHz PCM 直传）→ 松手后走豆包「智能文字整理 / 智能纠错」接口得到最终文本。

## 使用体验

1. 按住遥控器 **语音键**：屏幕**底部居中**浮出输入法风格的 **麦克风胶囊标志**（固定在任务栏上方，不跟随鼠标或输入光标；蓝色边框 + 麦克风图标 + 随音量跳动的波形）。
2. 边说话边识别：豆包 ASR 的中间结果实时打进当前焦点输入框；后续结果变化时只做**最小 diff 替换**（删除变化的后缀 + 补打新增文字），避免整段重打。
3. 松开语音键：标志切换为**橙色**（校验 / 润色中）→ 发送 `FinishSession` 拿到最终识别文本 → 调豆包「二次纠错（智能文字整理）」→ 把输入框里的中间文本替换成最终版 → 标志消失。
4. 失败时：标志变红约 1.5 秒并写日志；识别/纠错失败不会清掉已经打进去的中间文本。
5. **卡住兜底**：再次按下语音键会取消上一段并重新开始；聆听超过 120 秒、润色超过 25 秒自动结束；托盘菜单与网页控制台都有「强制结束当前语音」。
6. **网页控制台**：启动后自动打开（`--silent` 可关闭自动打开），或在托盘右键「打开控制台」；风格沿用原 Python 版控制台（浅/深色主题、状态 / 语音 / 设置 / 日志四个页面）。

## 功能

- **BLE ATVV 语音直连**：用 WinRT 按蓝牙地址直连 `BluetoothLEDevice`（不依赖广播，系统 HID 占着连接时也能连）；订阅 `AB5E0001-5A21-4F05-BC7D-AF01F617B664` 的音频 / 状态特征，无需管理员、无需 Frida、无需虚拟声卡。
- **豆包 ASR 流式识别**：`wss://frontier-audio-ime-ws.doubao.com/ocean/api/v1/ws`，Protobuf 二进制帧，`format: "pcm"` 直接上传 16 kHz / 单声道 / i16 PCM（20 ms 一帧）；匿名设备注册，不需要账号登录。
- **二次纠错（润色）**：`POST https://ime.doubao.com/api/v2/ai/text_organization`（`scene=6`）：去口头语、补标点、整理成文；`no_rewrite=true` 或空内容时沿用原文；失败时沿用 ASR 原文并在日志里提示。
- **流式上屏**：`SendInput` + `KEYEVENTF_UNICODE`，中文直接上屏；按 grapheme cluster 发送 Backspace 做替换。
- **悬浮麦克风标志**：纯 Win32 像素级透明分层窗口（`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE`），不抢焦点、可点击穿透；**固定在主屏工作区底部居中**；隐藏时停止重绘。
- **网页控制台**：`http://127.0.0.1:8787`（端口被占用时自动顺延到 8788…8802），只监听本机回环；页面内嵌在 exe 里，提供状态 / 语音设置 / 遥控器地址 / 悬浮标志开关 / 日志实时查看 / 强制结束当前聆听。请求做 Host 与 Origin 校验，拒绝非本机来源。
- **系统托盘**：右键菜单可打开控制台、强制结束当前语音、开关二次纠错、打开日志、打开配置文件、退出。
- **低占用**：无 GUI 框架、无异步大运行时常驻；仅语音会话期间有一个 Tokio 单线程运行时；release 版使用 GUI 子系统（无黑框），日志写 `client.log`。

## 构建

环境：Windows 10/11 x64、Rust stable（≥ 1.85；开发时用 1.100.1）。

```powershell
cargo build --release
# 产物：target\release\vibe-mote-rs.exe
```

精简优化已写在 `Cargo.toml`：`opt-level = "z"`、LTO、`panic = "abort"`、`strip = true`。

## 运行

把 release 的 exe 放到任意目录（例如 `E:\software\vibe-mote-rs\`），同目录放 `config.json`：

```json
{
  "remote_addr": "47:54:51:4C:AE:A3",
  "streaming": true,
  "organize": true,
  "space_cn_en_nb": false,
  "space_newline": false,
  "app_name": "com.android.chrome",
  "gain": 4.0,
  "agc": true,
  "overlay": true
}
```

双击 exe（或登入时启动的快捷方式 / 计划任务）即可：

- 首次启动会自动匿名注册豆包设备并取 token，缓存到同目录的 `doubao_creds.json`（**不要提交到仓库**）。
- 托盘出现图标；遥控器连接成功后日志出现 `遥控器已连接：ATVV 语音服务就绪`。
- 默认会打开网页控制台 `http://127.0.0.1:8787`；不想每次弹出浏览器就加参数 `vibe-mote-rs.exe --silent`（控制台仍在后台运行，可从托盘打开）。
- 把光标放进任意输入框，**按住遥控器语音键**说话，松开即得最终文本。

> 以管理员身份运行的窗口（例如管理员终端）只接受同等完整性级别的输入；需要往这类窗口输入时，请让 VibeMote 也以管理员身份运行。普通应用不需要管理员。

### 配置项

| 字段 | 默认 | 说明 |
|---|---|---|
| `remote_addr` | `""` | 遥控器蓝牙地址，形如 `AA:BB:CC:DD:EE:FF`（冒号/连字符可省略） |
| `streaming` | `true` | `true`：中间结果实时打进输入框；`false`：松手后一次性打最终文本 |
| `organize` | `true` | 松手后调用豆包「二次纠错 / 智能文字整理」；可在托盘菜单临时开关（会写回配置） |
| `space_cn_en_nb` | `false` | 传给 text_organization 的 `space_at_cn_en_nb`（中英数字间补空格） |
| `space_newline` | `false` | 传给 text_organization 的 `space_at_newline`（换行处补空格） |
| `app_name` | `com.android.chrome` | ASR 会话 `extra.app_name`（逆向协议里的场景字段） |
| `gain` / `agc` | `4.0` / `true` | 遥控器麦克风增益 / AGC（与 Python 版参数一致） |
| `overlay` | `true` | 是否显示悬浮麦克风标志 |

配置可在网页控制台「语音 / 设置」页直接修改并保存，多数项即时生效（`remote_addr` 修改后需重启程序）；也可以记事本改 `config.json` 后重启。

### 自检 / 调试命令（debug 构建带控制台输出）

```powershell
vibe-mote-rs.exe register                     # 重新匿名注册并取 token，打印 device_id
vibe-mote-rs.exe organize "嗯那个就是明天早上八点开会议别忘了带那个图纸"
vibe-mote-rs.exe --transcribe work\test.wav   # 16 kHz / 单声道 / PCM16 WAV，走流式识别
vibe-mote-rs.exe --transcribe work\test.wav --organize
vibe-mote-rs.exe --demo-overlay 5             # 预览悬浮麦克风标志（蓝 → 橙）
vibe-mote-rs.exe --demo-type                  # 把光标放进记事本后运行，预览流式替换上屏
vibe-mote-rs.exe --version
```

## 目录结构

```
src/main.rs      入口 + 常驻协调（BLE 事件 / ASR 事件 / 上屏 / 悬浮标志 / 看门狗 / 托盘 / 控制台）
src/doubao.rs    豆包 ASR 协议：匿名注册、token、Protobuf、WebSocket 流式识别、二次纠错
src/remote.rs    WinRT BLE：按地址直连遥控器，ATVV 服务订阅 + GET_CAPS + 通知回调
src/audio.rs     128B IMA ADPCM → 16k PCM16；去直流 / 100Hz 高通 / AGC / 软限幅 / 电平
src/input.rs     SendInput Unicode 打字 + Backspace + 流式文本最小 diff 替换
src/overlay.rs   像素级透明悬浮麦克风标志（屏幕底部居中 + 软件绘制 + UpdateLayeredWindow）+ 托盘图标
src/console.rs   本地网页控制台 HTTP 服务（127.0.0.1:8787，内嵌页面 + JSON API）
src/config.rs    config.json 加载/保存（兼容旧版 remote_addr / audio 字段）
src/logging.rs   client.log 日志 + 进程内日志环形缓冲（给控制台实时查看）
web/index.html   控制台页面（无外部依赖，风格移植自原 Python 版控制台）
```

## 与旧 Python 版的区别

- ✅ 语音链路完全重写为 Rust：不再需要 VB-CABLE 虚拟声卡、不再模拟语音快捷键、不再依赖输入法按键注入。
- ✅ 直接接豆包输入法 ASR + 豆包二次纠错，长按说话时带悬浮麦克风标志，流式上屏、松手替换为最终版。
- ⚠️ 旧版的 **按键映射（方向键 / OK / Frida 注入 HID 驱动宿主 / 14 键任意映射）** 与离线包安装器没有移植到本仓库；本仓库专注语音输入这条链路（网页控制台已移植）。需要那些功能时可继续使用原版 [vibe-mote](https://github.com/Tilkmilk/vibe-mote)。

## 已知注意事项

- **普通按键（方向键 / OK / 返回 / 主页 / 音量等）不在本版本功能范围内**：本版本只实现 ATVV 语音链路，没有移植原 Python 版的按键映射。原版按键映射依赖 Frida 钩 `WUDFHost.exe` 的 HID 报告 IOCTL；在部分兼容款遥控器 + 新版 Windows BLE-HID 栈（WinRT/COM）上那条通道根本不存在，原版日志也会出现「遥控器读恒为 0、按键映射不可用」。这类遥控器只能使用语音键（以及系统原生消费的播放/音量键）。
- **输入框焦点**：松手后的最终替换依赖输入框仍然是按语音键前那个有焦点的框；中间若切走窗口/点了别处，最终替换可能落在新焦点处。建议松手、等标志消失后再操作。
- **应用兼容性**：`SendInput` Unicode 在记事本、浏览器、Electron / 常见聊天输入框可用；某些终端或自绘编辑器对合成的 Unicode 事件支持不同（与旧版打字键的限制同类）。
- **二次纠错耗时**：`text_organization` 是整句大模型整理，通常几百毫秒到几秒；此时标志为橙色。
- **服务端行为**：偶发 `service discovery failure`（服务端后端路由/风控）时程序会自动换新凭据、稍等重试（最多 2 次）。仍然失败会在日志里写明原因。
- **凭据**：`doubao_creds.json` 里是匿名设备标识 + token，等同账号身份，不要提交/发给别人；删除该文件后重启即可重新注册。
- **网络**：默认直连豆包域名；使用 TUN 模式的代理可直接工作。若依赖 HTTP 代理环境变量，请在系统层用 TUN / 全局代理。

## 更新记录

- **v0.2.1（2026-12-21）**：修复连续说话时上一段收尾被新按键取消导致「松手前几秒内容丢失」；松手后多收 180ms 尾巴音频；按住松开帧丢失/音频流停止 3 秒自动按松开收尾；空白识别不再闪红；服务端提前结束且有文字时自动续接聆听。
- v0.2.0（2026-12-21）：悬浮标志固定在主屏底部居中；重复按下/聆听 120 秒/润色 25 秒兜底；网页控制台。

## 参考与致谢

- 原项目：[Tilkmilk/vibe-mote](https://github.com/Tilkmilk/vibe-mote)（MIT）—— Google TV 遥控器语音/按键桥接、ATVV 音频参数与工程经验均来自它。
- 豆包输入法 ASR 协议逆向笔记：`John-L-CN/doubaoime-asr-reverse`（APK 1.5.10；匿名注册 + `settings` 取 `app_key` + WebSocket Protobuf + `text_organization` scene=6）。
- 社区 Node 实现 `@ziuchen/doubaoime-asr@1.0.0`（MIT）—— 协议常量交叉验证参考。

## License

MIT（见 `LICENSE`）。
