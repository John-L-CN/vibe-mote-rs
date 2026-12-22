//! 手机端 <-> PC 上位机 WebSocket 协议（明文 `ws://`，version = 1）。
//!
//! 所有消息统一使用 `#[serde(tag = "type", rename_all = "snake_case")]` 扁平 JSON，
//! 例如：`{"type":"hello","device_name":"Pixel","client_version":"0.3.0","token":"","pin":"123456"}`。

use serde::{Deserialize, Serialize};

use crate::presets::{ActionButton, AgentPreset, MacroStep};

/// 协议版本号（不兼容变更时才递增）。
pub const PROTOCOL_VERSION: u32 = 1;

/// 发现报文 UDP 端口。
pub const DISCOVER_PORT: u16 = 18789;
/// 发现请求报文（UDP 广播/单播）。
pub const DISCOVER_REQUEST: &[u8] = b"VIBEMOTE_DISCOVER_V1";

/// UDP 发现应答（绝不包含 PIN / Token）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct DiscoverReply {
    pub protocol_version: u32,
    pub server_version: String,
    pub host_name: String,
    pub ws_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_preset: Option<String>,
}

/// 手机 -> PC。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Hello {
        #[serde(default)]
        device_name: String,
        #[serde(default)]
        client_version: String,
        #[serde(default)]
        token: String,
        #[serde(default)]
        pin: String,
    },
    Ping {
        ts: i64,
    },
    VoiceStart {
        sample_rate: u32,
        channels: u8,
        format: String,
    },
    VoiceEnd,
    VoiceCancel,
    ActionTrigger {
        preset_id: String,
        action_id: String,
    },
    Macro {
        steps: Vec<MacroStep>,
    },
    Scroll {
        delta: i32,
    },
    PresetSelect {
        preset_id: String,
        #[serde(default)]
        locked: bool,
    },
    PresetAutoFollow {
        enabled: bool,
    },
    UpdateAction {
        preset_id: String,
        action: ActionButton,
    },
    /// 触控板相对鼠标位移。
    MouseMove {
        dx: i32,
        dy: i32,
    },
    /// 鼠标按键按下 / 释放（用于拖拽与按住）。
    MouseButton {
        button: String,
        down: bool,
    },
    /// 鼠标单击 / 双击。
    MouseClick {
        button: String,
        #[serde(default)]
        double: bool,
    },
    /// 手机键盘直接输入任意文本到 PC 当前焦点输入框。
    TypeText {
        text: String,
    },
    /// 上下文快捷操作直接触发一个按键宏（不依赖固定模板动作）。
    Key {
        spec: String,
    },
}

/// PC -> 手机。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome {
        server_version: String,
        host_name: String,
        token: String,
        active_preset: String,
        auto_follow: bool,
        presets: Vec<AgentPreset>,
        fixed_actions: Vec<ActionButton>,
        /// 断线重连后立即恢复当前 Agent / Harness 状态。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_status: Option<AgentStatusPayload>,
    },
    AuthError {
        message: String,
    },
    Pong {
        ts: i64,
    },
    State {
        /// idle | listening | polishing | error
        phase: String,
        partial: String,
        final_text: String,
        error: Option<String>,
        level: f32,
    },
    PresetChanged {
        preset_id: String,
        reason: String,
        window_title: String,
    },
    PresetsUpdated {
        presets: Vec<AgentPreset>,
    },
    /// Agent / Harness 实时状态回显。
    AgentStatus(AgentStatusPayload),
}

/// Agent 状态卡上的上下文快捷按钮（最多 3 个）。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct QuickAction {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub spec: String,
    #[serde(default)]
    pub tone: String,
}

/// Agent / Harness 实时状态载荷。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AgentStatusPayload {
    /// 如 "deepseek_harness" | "claude_code" | "cursor" | "window"
    #[serde(default)]
    pub agent: String,
    /// "idle" | "thinking" | "tool_use" | "waiting_approval" | "done" | "error"
    #[serde(default)]
    pub state: String,
    /// 卡片标题，如 "DeepSeek Harness"
    #[serde(default)]
    pub title: String,
    /// 一行摘要，如 "正在运行 cargo test --workspace"
    #[serde(default)]
    pub summary: String,
    /// 当前工具名，如 "run_command" / "patch_file"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// true 时手机高亮并轻震（暗屏时可短暂微亮提醒）
    #[serde(default)]
    pub needs_attention: bool,
    /// 最多 3 个上下文快捷按钮
    #[serde(default)]
    pub quick_actions: Vec<QuickAction>,
    /// 默认 120s，0 表示不过期直到下次覆盖
    #[serde(default = "default_status_ttl")]
    pub ttl_secs: u32,
    #[serde(default)]
    pub updated_at_ms: i64,
}

pub fn default_status_ttl() -> u32 {
    120
}

impl Default for AgentStatusPayload {
    fn default() -> Self {
        Self {
            agent: String::new(),
            state: String::new(),
            title: String::new(),
            summary: String::new(),
            tool: None,
            needs_attention: false,
            quick_actions: Vec::new(),
            ttl_secs: default_status_ttl(),
            updated_at_ms: 0,
        }
    }
}

/// 可接受的状态集合。
pub const AGENT_STATES: &[&str] = &[
    "idle",
    "thinking",
    "tool_use",
    "waiting_approval",
    "done",
    "error",
];

fn truncate_chars(s: &mut String, max: usize) {
    if s.chars().count() > max {
        *s = s.chars().take(max).collect();
    }
}

impl AgentStatusPayload {
    /// 补齐缺省字段并做长度 / 状态校验；供 HTTP API、文件监听、测试共用。
    pub fn normalize(&mut self, now_ms: i64) {
        self.agent = self.agent.trim().to_string();
        self.state = self.state.trim().to_ascii_lowercase();
        self.title = self.title.trim().to_string();
        self.summary = self.summary.trim().to_string();
        self.tool = self
            .tool
            .take()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());

        if self.agent.is_empty() {
            self.agent = "custom".into();
        }
        if !AGENT_STATES.contains(&self.state.as_str()) {
            self.state = if self.state.is_empty() {
                "idle".into()
            } else {
                "error".into()
            };
        }
        if self.title.is_empty() {
            self.title = match self.agent.as_str() {
                "deepseek_harness" => "DeepSeek Harness".into(),
                "claude_code" => "Claude Code".into(),
                "cursor" => "Cursor".into(),
                "window" => "Window".into(),
                _ => "Agent".into(),
            };
        }
        if self.updated_at_ms <= 0 {
            self.updated_at_ms = now_ms;
        }
        if self.state == "waiting_approval" {
            self.needs_attention = true;
        }
        if self.quick_actions.len() > 3 {
            self.quick_actions.truncate(3);
        }
        for qa in &mut self.quick_actions {
            qa.label = qa.label.trim().to_string();
            qa.spec = qa.spec.trim().to_string();
            qa.tone = qa.tone.trim().to_ascii_lowercase();
            if !matches!(qa.tone.as_str(), "accent" | "danger" | "neutral") {
                qa.tone = "neutral".into();
            }
            truncate_chars(&mut qa.label, 24);
            truncate_chars(&mut qa.spec, 64);
        }
        self.quick_actions.retain(|qa| !qa.label.is_empty() || !qa.spec.is_empty());
        if self.quick_actions.is_empty() && self.state == "waiting_approval" {
            self.quick_actions = vec![
                QuickAction {
                    label: "批准".into(),
                    spec: "ENTER".into(),
                    tone: "accent".into(),
                },
                QuickAction {
                    label: "拒绝".into(),
                    spec: "ESC".into(),
                    tone: "neutral".into(),
                },
                QuickAction {
                    label: "中断".into(),
                    spec: "CTRL+C".into(),
                    tone: "danger".into(),
                },
            ];
        }
        truncate_chars(&mut self.agent, 40);
        truncate_chars(&mut self.title, 80);
        truncate_chars(&mut self.summary, 280);
        if let Some(tool) = &mut self.tool {
            truncate_chars(tool, 64);
        }
    }

    /// 是否需要手机主动提醒（高亮 + 轻震）。
    pub fn wants_attention(&self) -> bool {
        self.needs_attention || self.state == "waiting_approval"
    }

    /// 是否属于“活跃的显式状态”（idle 不算）。
    pub fn is_active(&self) -> bool {
        !self.state.is_empty() && self.state != "idle"
    }
}

impl ServerMsg {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".into())
    }
}

impl ClientMsg {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".into())
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| format!("协议消息解析失败：{e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presets::MacroStep;

    #[test]
    fn protocol_version_is_one() {
        assert_eq!(PROTOCOL_VERSION, 1);
        assert_eq!(DISCOVER_PORT, 18789);
        assert_eq!(DISCOVER_REQUEST, b"VIBEMOTE_DISCOVER_V1");
    }

    #[test]
    fn client_msgs_roundtrip_with_flat_type_tag() {
        let cases = vec![
            ClientMsg::Hello {
                device_name: "Pixel 7".into(),
                client_version: "0.3.0".into(),
                token: "tok".into(),
                pin: "123456".into(),
            },
            ClientMsg::Ping { ts: 123456789 },
            ClientMsg::VoiceStart {
                sample_rate: 16000,
                channels: 1,
                format: "pcm_s16le".into(),
            },
            ClientMsg::VoiceEnd,
            ClientMsg::VoiceCancel,
            ClientMsg::ActionTrigger {
                preset_id: "cursor".into(),
                action_id: "chat".into(),
            },
            ClientMsg::Macro {
                steps: vec![
                    MacroStep::Text {
                        value: "/compact".into(),
                    },
                    MacroStep::Delay { ms: 30 },
                    MacroStep::Key {
                        spec: "ENTER".into(),
                    },
                    MacroStep::Scroll { delta: -2 },
                ],
            },
            ClientMsg::Scroll { delta: 3 },
            ClientMsg::PresetSelect {
                preset_id: "claude_code".into(),
                locked: true,
            },
            ClientMsg::PresetAutoFollow { enabled: false },
            ClientMsg::UpdateAction {
                preset_id: "cursor".into(),
                action: ActionButton {
                    id: "chat".into(),
                    label: "Chat".into(),
                    shortcut: "Ctrl+L".into(),
                    steps: vec![MacroStep::Key {
                        spec: "CTRL+L".into(),
                    }],
                    hid_fallback: Some("CTRL+L".into()),
                    icon: Some("chat".into()),
                },
            },
            ClientMsg::MouseMove { dx: -12, dy: 34 },
            ClientMsg::MouseButton {
                button: "left".into(),
                down: true,
            },
            ClientMsg::MouseClick {
                button: "right".into(),
                double: true,
            },
            ClientMsg::TypeText {
                text: "你好，VibeMote".into(),
            },
            ClientMsg::Key {
                spec: "CTRL+V".into(),
            },
        ];
        for msg in cases {
            let json = serde_json::to_string(&msg).unwrap();
            let v: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert!(v.get("type").is_some(), "缺少扁平 type 字段: {json}");
            let back: ClientMsg = serde_json::from_str(&json).unwrap();
            assert_eq!(back, msg, "往返不一致: {json}");
        }
    }

    #[test]
    fn client_hello_accepts_empty_optional_fields() {
        let msg = ClientMsg::from_json(r#"{"type":"hello","device_name":"X"}"#).unwrap();
        match msg {
            ClientMsg::Hello {
                device_name,
                token,
                pin,
                ..
            } => {
                assert_eq!(device_name, "X");
                assert_eq!(token, "");
                assert_eq!(pin, "");
            }
            other => panic!("unexpected {other:?}"),
        }
        assert!(ClientMsg::from_json(r#"{"type":"nope"}"#).is_err());
    }

    #[test]
    fn server_msgs_roundtrip() {
        let presets = crate::presets::builtin_presets();
        let fixed = crate::presets::fixed_actions();
        let cases = vec![
            ServerMsg::Welcome {
                server_version: "0.3.0".into(),
                host_name: "DESKTOP".into(),
                token: "uuid-token".into(),
                active_preset: "cursor".into(),
                auto_follow: true,
                presets: presets.clone(),
                fixed_actions: fixed.clone(),
                agent_status: Some(AgentStatusPayload {
                    agent: "deepseek_harness".into(),
                    state: "thinking".into(),
                    title: "DeepSeek Harness".into(),
                    summary: "正在分析代码".into(),
                    tool: Some("read".into()),
                    needs_attention: false,
                    quick_actions: vec![],
                    ttl_secs: 120,
                    updated_at_ms: 1,
                }),
            },
            ServerMsg::AuthError {
                message: "配对码错误".into(),
            },
            ServerMsg::Pong { ts: 42 },
            ServerMsg::State {
                phase: "listening".into(),
                partial: "你好".into(),
                final_text: String::new(),
                error: None,
                level: 0.42,
            },
            ServerMsg::PresetChanged {
                preset_id: "claude_code".into(),
                reason: "auto_follow".into(),
                window_title: "Claude Code".into(),
            },
            ServerMsg::PresetsUpdated {
                presets: presets.clone(),
            },
            ServerMsg::AgentStatus(AgentStatusPayload {
                agent: "claude_code".into(),
                state: "waiting_approval".into(),
                title: "Claude Code".into(),
                summary: "等待确认执行命令".into(),
                tool: Some("Bash".into()),
                needs_attention: true,
                quick_actions: vec![QuickAction {
                    label: "批准".into(),
                    spec: "ENTER".into(),
                    tone: "accent".into(),
                }],
                ttl_secs: 120,
                updated_at_ms: 7,
            }),
        ];
        for msg in cases {
            let json = serde_json::to_string(&msg).unwrap();
            let v: serde_json::Value = serde_json::from_str(&json).unwrap();
            assert!(v.get("type").is_some(), "缺少 type 字段: {json}");
            let back: ServerMsg = serde_json::from_str(&json).unwrap();
            assert_eq!(back, msg);
        }
    }

    #[test]
    fn discover_reply_never_contains_secrets() {
        let reply = DiscoverReply {
            protocol_version: PROTOCOL_VERSION,
            server_version: "0.3.0".into(),
            host_name: "PC".into(),
            ws_port: 18788,
            active_preset: Some("cursor".into()),
        };
        let json = serde_json::to_string(&reply).unwrap();
        assert!(json.contains("\"ws_port\":18788"));
        assert!(!json.to_ascii_lowercase().contains("pin"));
        assert!(!json.to_ascii_lowercase().contains("token"));
        assert_eq!(
            serde_json::from_str::<DiscoverReply>(&json).unwrap(),
            reply
        );
    }

    #[test]
    fn agent_status_minimal_payload_gets_defaults() {
        let mut st: AgentStatusPayload =
            serde_json::from_str(r#"{"state":"waiting_approval","summary":"等待确认"}"#).unwrap();
        assert_eq!(st.ttl_secs, 120);
        st.normalize(1_700_000_000_000);
        assert_eq!(st.agent, "custom");
        assert_eq!(st.title, "Agent");
        assert_eq!(st.updated_at_ms, 1_700_000_000_000);
        assert!(st.needs_attention);
        assert_eq!(st.quick_actions.len(), 3);
        assert_eq!(st.quick_actions[0].spec, "ENTER");
    }

    #[test]
    fn agent_status_normalize_truncates_quick_actions_to_three() {
        let mut st = AgentStatusPayload {
            agent: " cursor ".into(),
            state: " THINKING ".into(),
            title: "".into(),
            summary: "".into(),
            tool: Some("  ".into()),
            needs_attention: false,
            quick_actions: (0..5)
                .map(|i| QuickAction {
                    label: format!("A{i}"),
                    spec: format!("K{i}"),
                    tone: "weird".into(),
                })
                .collect(),
            ttl_secs: 0,
            updated_at_ms: 0,
        };
        st.normalize(123);
        assert_eq!(st.agent, "cursor");
        assert_eq!(st.state, "thinking");
        assert_eq!(st.title, "Cursor");
        assert_eq!(st.tool, None);
        assert_eq!(st.quick_actions.len(), 3);
        assert_eq!(st.quick_actions[0].tone, "neutral");
        assert_eq!(st.ttl_secs, 0);
        assert_eq!(st.updated_at_ms, 123);
    }
}
