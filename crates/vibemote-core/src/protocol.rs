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
}
