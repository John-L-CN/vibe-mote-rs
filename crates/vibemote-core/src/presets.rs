//! 12 套内置 AI Agent 预设模板 + 4 个下区固定肌肉记忆动作 + 前景窗口匹配。
//!
//! 所有动作都表示成与平台无关的 [`MacroStep`]：
//! - PC 端交给 `keys::execute_macro_steps` 用 `SendInput` 执行；
//! - Android 端通过统一客户端协议（WiFi / USB / 蓝牙 SPP）交由 PC 服务端执行本机动作。

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 跨平台宏步骤（键组合 / ASCII 文本 / 滚轮 / 延迟）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MacroStep {
    /// 快捷键组合，如 `"CTRL+ENTER"`、`"CTRL+`"`、`"WIN+D"`。
    Key { spec: String },
    /// 纯文本（逐字输入，支持中文等任意 Unicode 文本）。
    Text { value: String },
    /// 滚轮格数（正数向上）。
    Scroll { delta: i32 },
    /// 等待毫秒数。
    Delay { ms: u16 },
}

/// 动作卡（上区动态上下文动作或下区固定动作）。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ActionButton {
    pub id: String,
    pub label: String,
    pub shortcut: String,
    #[serde(default)]
    pub steps: Vec<MacroStep>,
    /// 图标名（Android VectorDrawable 映射用）。
    #[serde(default)]
    pub icon: Option<String>,
}

impl ActionButton {
    fn key(id: &str, label: &str, shortcut: &str, spec: &str, icon: &str) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            shortcut: shortcut.into(),
            steps: vec![MacroStep::Key { spec: spec.into() }],
            icon: Some(icon.into()),
        }
    }

    fn text_enter(id: &str, label: &str, text: &str, icon: &str) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            shortcut: format!("{text} + Enter"),
            steps: vec![
                MacroStep::Text { value: text.into() },
                MacroStep::Key {
                    spec: "ENTER".into(),
                },
            ],
            icon: Some(icon.into()),
        }
    }
}

/// 一套 Agent 预设。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AgentPreset {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// 命中该进程名（大小写不敏感，可带/不带 `.exe`）即推荐本预设。
    #[serde(default)]
    pub match_processes: Vec<String>,
    /// 进程名未精确命中时，按窗口标题包含关键词（大小写不敏感）匹配。
    #[serde(default)]
    pub match_title_keywords: Vec<String>,
    /// 6 个上区动态上下文动作。
    #[serde(default)]
    pub context_actions: Vec<ActionButton>,
}

fn preset(
    id: &str,
    name: &str,
    description: &str,
    processes: &[&str],
    title_keywords: &[&str],
    actions: Vec<ActionButton>,
) -> AgentPreset {
    AgentPreset {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        match_processes: processes.iter().map(|s| s.to_string()).collect(),
        match_title_keywords: title_keywords.iter().map(|s| s.to_string()).collect(),
        context_actions: actions,
    }
}

/// 下区固定肌肉记忆动作（4 个，所有模板恒定位置）。
pub fn fixed_actions() -> Vec<ActionButton> {
    vec![
        ActionButton::key("send", "发送", "Enter", "ENTER", "send"),
        ActionButton::key("stop", "停止", "Esc", "ESC", "stop"),
        ActionButton::key("undo", "撤销", "Ctrl+Z", "CTRL+Z", "undo"),
        ActionButton::key("switch", "切窗", "Alt+Tab", "ALT+TAB", "switch"),
    ]
}

/// 全部 12 套内置 Agent 预设。
pub fn builtin_presets() -> Vec<AgentPreset> {
    use ActionButton as A;

    vec![
        preset(
            "cursor",
            "Cursor",
            "AI 代码编辑器",
            &["Cursor.exe", "Cursor"],
            &["Cursor"],
            vec![
                A::key("composer", "Composer", "Ctrl+I", "CTRL+I", "compose"),
                A::key("chat", "Chat", "Ctrl+L", "CTRL+L", "chat"),
                A::key("inline_edit", "行内编辑", "Ctrl+K", "CTRL+K", "edit"),
                A::key("accept_all", "全部接受", "Ctrl+Enter", "CTRL+ENTER", "accept"),
                A::key("reject", "拒绝", "Ctrl+Backspace", "CTRL+BACKSPACE", "reject"),
                A::key("terminal", "切终端", "Ctrl+`", "CTRL+`", "terminal"),
            ],
        ),
        preset(
            "claude_code",
            "Claude Code",
            "终端 AI 结对编程",
            &["claude.exe", "claude-code.exe"],
            &["Claude Code"],
            vec![
                A::key("mode", "切模式", "Shift+Tab", "SHIFT+TAB", "mode"),
                A::text_enter("compact", "压缩上下文", "/compact", "compact"),
                A::text_enter("clear", "清空会话", "/clear", "clear"),
                A::text_enter("cost", "用量统计", "/cost", "cost"),
                A::key("interrupt", "中断", "Ctrl+C", "CTRL+C", "stop"),
                A::text_enter("continue", "继续", "继续", "continue"),
            ],
        ),
        preset(
            "chatgpt",
            "ChatGPT",
            "对话与写作",
            &["ChatGPT.exe"],
            &["ChatGPT"],
            vec![
                A::key("new_chat", "新对话", "Ctrl+Shift+O", "CTRL+SHIFT+O", "new"),
                A::key("copy_reply", "复制回复", "Ctrl+Shift+C", "CTRL+SHIFT+C", "copy"),
                A::key("sidebar", "侧边栏", "Ctrl+Shift+S", "CTRL+SHIFT+S", "sidebar"),
                A::key("newline", "换行", "Shift+Enter", "SHIFT+ENTER", "newline"),
                A::text_enter("continue", "继续", "继续", "continue"),
                A::key("refresh", "刷新", "Ctrl+R", "CTRL+R", "refresh"),
            ],
        ),
        preset(
            "gemini",
            "Gemini",
            "Gemini Web / CLI",
            &["gemini.exe"],
            &["Gemini"],
            vec![
                A::key("prev_tab", "上标签", "Ctrl+PageUp", "CTRL+PAGEUP", "prev"),
                A::key("next_tab", "下标签", "Ctrl+PageDown", "CTRL+PAGEDOWN", "next"),
                A::text_enter("clear", "清空", "/clear", "clear"),
                A::text_enter("compress", "压缩上下文", "/compress", "compact"),
                A::text_enter("continue_full", "继续完整实现", "继续，给出完整实现", "continue"),
                A::key("new_chat", "新对话", "Ctrl+L", "CTRL+L", "new"),
            ],
        ),
        preset(
            "antigravity",
            "Antigravity",
            "Google Antigravity",
            &["Antigravity.exe", "antigravity.exe", "agy.exe"],
            &["Antigravity", "Antigravity CLI"],
            vec![
                A::key("chat", "对话", "Ctrl+L", "CTRL+L", "chat"),
                A::key("edit", "编辑", "Ctrl+I", "CTRL+I", "edit"),
                A::key("accept", "接受变更", "Ctrl+Enter", "CTRL+ENTER", "accept"),
                A::key("palette", "命令面板", "Ctrl+Shift+P", "CTRL+SHIFT+P", "palette"),
                A::key("terminal", "切终端", "Ctrl+`", "CTRL+`", "terminal"),
                A::text_enter("continue", "继续", "继续", "continue"),
            ],
        ),
        preset(
            "deepseek_harness",
            "DeepSeek Harness",
            "DeepSeek Harness / DSH",
            &["deepseek-harness.exe", "dsh.exe"],
            &["DeepSeek Harness", "DeepSeekRuntime", "DeepSeek", "deepseek-harness", "DSH"],
            vec![
                A::text_enter("compact", "压缩上下文", "/compact", "compact"),
                A::text_enter("clear", "清空会话", "/clear", "clear"),
                A::key("interrupt", "中断", "Ctrl+C", "CTRL+C", "stop"),
                A::key("prev_tab", "上标签", "Ctrl+PageUp", "CTRL+PAGEUP", "prev"),
                A::key("next_tab", "下标签", "Ctrl+PageDown", "CTRL+PAGEDOWN", "next"),
                A::text_enter("continue", "继续", "继续", "continue"),
            ],
        ),
        preset(
            "qoder",
            "Qoder",
            "AI 编程 IDE",
            &["Qoder.exe"],
            &["Qoder"],
            vec![
                A::key("ai_chat", "AI Chat", "Ctrl+L", "CTRL+L", "chat"),
                A::key("agent", "Agent", "Ctrl+I", "CTRL+I", "agent"),
                A::key("inline", "行内生成", "Ctrl+K", "CTRL+K", "edit"),
                A::key("accept_all", "全部接受", "Ctrl+Enter", "CTRL+ENTER", "accept"),
                A::key("sidebar", "侧边栏", "Ctrl+B", "CTRL+B", "sidebar"),
                A::key("terminal", "切终端", "Ctrl+`", "CTRL+`", "terminal"),
            ],
        ),
        preset(
            "zcode",
            "ZCode",
            "ZCode AI 编辑器",
            &["ZCode.exe", "zcode.exe"],
            &["ZCode"],
            vec![
                A::key("ai_panel", "AI 面板", "Ctrl+L", "CTRL+L", "chat"),
                A::key("inline_edit", "行内编辑", "Ctrl+K", "CTRL+K", "edit"),
                A::key("accept", "确认变更", "Ctrl+Enter", "CTRL+ENTER", "accept"),
                A::key("terminal", "切终端", "Ctrl+`", "CTRL+`", "terminal"),
                A::key("prev_item", "上一项", "Ctrl+[", "CTRL+LBRACKET", "prev"),
                A::key("next_item", "下一项", "Ctrl+]", "CTRL+RBRACKET", "next"),
            ],
        ),
        preset(
            "kimicode",
            "KimiCode",
            "Kimi 编程助手",
            &["KimiCode.exe", "kimi.exe"],
            &["KimiCode", "Kimi Code"],
            vec![
                A::key("mode", "切模式", "Shift+Tab", "SHIFT+TAB", "mode"),
                A::text_enter("compact", "压缩上下文", "/compact", "compact"),
                A::text_enter("clear", "清空会话", "/clear", "clear"),
                A::text_enter("reset", "重置", "/reset", "refresh"),
                A::key("interrupt", "中断", "Ctrl+C", "CTRL+C", "stop"),
                A::key("history", "上条历史", "Up", "UP", "history"),
            ],
        ),
        preset(
            "workbuddy",
            "WorkBuddy",
            "桌面 AI 工作助手",
            &["WorkBuddy.exe"],
            &["WorkBuddy"],
            vec![
                A::key("new_task", "新建任务", "Ctrl+N", "CTRL+N", "new"),
                A::key("copy", "复制", "Ctrl+C", "CTRL+C", "copy"),
                A::key("paste", "粘贴", "Ctrl+V", "CTRL+V", "paste"),
                A::text_enter("summarize", "精简总结", "总结成精简要点", "summarize"),
                A::text_enter("continue", "继续", "继续", "continue"),
                A::key("refresh", "刷新", "Ctrl+R", "CTRL+R", "refresh"),
            ],
        ),
        preset(
            "trae",
            "Trae",
            "Trae IDE",
            &["Trae.exe"],
            &["Trae"],
            vec![
                A::key("builder_chat", "Builder / Chat", "Ctrl+U", "CTRL+U", "chat"),
                A::key("inline_edit", "内联编辑", "Ctrl+I", "CTRL+I", "edit"),
                A::key("accept", "接受变更", "Ctrl+Enter", "CTRL+ENTER", "accept"),
                A::key("sidebar", "侧边栏", "Ctrl+B", "CTRL+B", "sidebar"),
                A::key("terminal", "切终端", "Ctrl+`", "CTRL+`", "terminal"),
                A::key("complete", "补全", "Tab", "TAB", "complete"),
            ],
        ),
        preset(
            "desktop",
            "通用桌面",
            "浏览器 / 桌面窗口通用操作",
            &[],
            &[],
            vec![
                A::key("new_tab", "新标签", "Ctrl+T", "CTRL+T", "new"),
                A::key("close_tab", "关标签", "Ctrl+W", "CTRL+W", "close"),
                A::key("prev_tab", "上标签", "Ctrl+PageUp", "CTRL+PAGEUP", "prev"),
                A::key("next_tab", "下标签", "Ctrl+PageDown", "CTRL+PAGEDOWN", "next"),
                A::key("fullscreen", "全屏", "F11", "F11", "fullscreen"),
                A::key("show_desktop", "显桌面", "Win+D", "WIN+D", "desktop"),
            ],
        ),
    ]
}

/// 按 id 查找预设。
pub fn find_preset<'a>(presets: &'a [AgentPreset], preset_id: &str) -> Option<&'a AgentPreset> {
    presets.iter().find(|p| p.id == preset_id)
}

/// 按 id 查找动作（先查固定动作，再查指定预设的上下区动作）。
pub fn find_action<'a>(
    presets: &'a [AgentPreset],
    fixed: &'a [ActionButton],
    preset_id: &str,
    action_id: &str,
) -> Option<&'a ActionButton> {
    if let Some(a) = fixed.iter().find(|a| a.id == action_id) {
        return Some(a);
    }
    let p = find_preset(presets, preset_id)?;
    p.context_actions.iter().find(|a| a.id == action_id)
}

fn normalize_process(name: &str) -> String {
    let s = name.trim().to_ascii_lowercase();
    s.strip_suffix(".exe").unwrap_or(&s).to_string()
}

/// 前景窗口 -> 推荐预设 id：
/// 1. 优先精确匹配进程名（大小写不敏感，忽略 `.exe` 后缀差异）；
/// 2. 再按窗口标题关键词包含匹配（大小写不敏感）。
pub fn match_preset<'a>(
    presets: &'a [AgentPreset],
    process_name: &str,
    window_title: &str,
) -> Option<&'a str> {
    let proc_norm = normalize_process(process_name);
    if !proc_norm.is_empty() {
        for p in presets {
            if p.match_processes
                .iter()
                .any(|m| !m.trim().is_empty() && normalize_process(m) == proc_norm)
            {
                return Some(&p.id);
            }
        }
    }
    let title_low = window_title.to_ascii_lowercase();
    if !title_low.is_empty() {
        for p in presets {
            if p.match_title_keywords.iter().any(|kw| {
                let k = kw.trim().to_ascii_lowercase();
                !k.is_empty() && title_low.contains(&k)
            }) {
                return Some(&p.id);
            }
        }
    }
    None
}

/// 读取外置 `presets.json` 并与内置 12 套预设合并：
/// - 同 id 条目按字段覆盖内置预设；
/// - 新 id 条目追加为自定义预设；
/// - 传入空串直接返回内置预设。
pub fn merge_presets(override_json: &str) -> Result<Vec<AgentPreset>, String> {
    let mut presets = builtin_presets();
    let trimmed = override_json.trim().trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Ok(presets);
    }
    let root: Value =
        serde_json::from_str(trimmed).map_err(|e| format!("presets.json 解析失败：{e}"))?;
    let arr = match &root {
        Value::Array(items) => items.clone(),
        Value::Object(obj) => obj
            .get("presets")
            .and_then(|v| v.as_array())
            .cloned()
            .ok_or_else(|| "presets.json 需为数组或包含 presets 数组的对象".to_string())?,
        _ => return Err("presets.json 需为数组或包含 presets 数组的对象".to_string()),
    };
    for item in arr {
        let obj = item
            .as_object()
            .ok_or_else(|| "预设条目必须为 JSON 对象".to_string())?;
        let id = obj
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "预设条目缺少 id".to_string())?
            .to_string();
        if let Some(existing) = presets.iter_mut().find(|p| p.id == id) {
            let mut merged = serde_json::to_value(&*existing).map_err(|e| e.to_string())?;
            let map = merged
                .as_object_mut()
                .ok_or_else(|| "内置预设序列化失败".to_string())?;
            for (k, v) in obj {
                if k == "id" {
                    continue;
                }
                map.insert(k.clone(), v.clone());
            }
            let next: AgentPreset =
                serde_json::from_value(merged).map_err(|e| format!("预设 {id} 字段无效：{e}"))?;
            *existing = next;
        } else {
            let next: AgentPreset =
                serde_json::from_value(item).map_err(|e| format!("自定义预设 {id} 字段无效：{e}"))?;
            presets.push(next);
        }
    }
    Ok(presets)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRESET_IDS: [&str; 12] = [
        "cursor",
        "claude_code",
        "chatgpt",
        "gemini",
        "antigravity",
        "deepseek_harness",
        "qoder",
        "zcode",
        "kimicode",
        "workbuddy",
        "trae",
        "desktop",
    ];

    #[test]
    fn twelve_presets_and_four_fixed_actions_are_complete() {
        let presets = builtin_presets();
        assert_eq!(presets.len(), 12);
        for (i, id) in PRESET_IDS.iter().enumerate() {
            assert_eq!(presets[i].id, *id, "预设顺序/ID 不符");
            assert_eq!(presets[i].context_actions.len(), 6, "{id} 应有 6 个动态动作");
            let mut ids = std::collections::HashSet::new();
            for a in &presets[i].context_actions {
                assert!(ids.insert(a.id.as_str()), "{id} 动作 id 重复：{}", a.id);
                assert!(!a.label.is_empty());
                assert!(!a.steps.is_empty(), "{id}/{} 缺少步骤", a.id);
            }
        }
        let fixed = fixed_actions();
        let fixed_ids: Vec<&str> = fixed.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(fixed_ids, ["send", "stop", "undo", "switch"]);
        for a in &fixed {
            assert!(!a.label.is_empty() && !a.steps.is_empty());
        }
    }

    #[test]
    fn key_shortcuts_cover_oem_and_special_keys() {
        let presets = builtin_presets();
        let cursor = find_preset(&presets, "cursor").unwrap();
        let terminal = cursor.context_actions.iter().find(|a| a.id == "terminal").unwrap();
        assert_eq!(
            terminal.steps,
            vec![MacroStep::Key {
                spec: "CTRL+`".into()
            }]
        );
        let zcode = find_preset(&presets, "zcode").unwrap();
        let prev = zcode.context_actions.iter().find(|a| a.id == "prev_item").unwrap();
        assert_eq!(
            prev.steps,
            vec![MacroStep::Key {
                spec: "CTRL+LBRACKET".into()
            }]
        );
    }

    #[test]
    fn text_macros_use_text_then_enter() {
        let presets = builtin_presets();
        let cc = find_preset(&presets, "claude_code").unwrap();
        let compact = cc.context_actions.iter().find(|a| a.id == "compact").unwrap();
        assert_eq!(compact.label, "压缩上下文");
        assert_eq!(
            compact.steps,
            vec![
                MacroStep::Text {
                    value: "/compact".into()
                },
                MacroStep::Key {
                    spec: "ENTER".into()
                }
            ]
        );
        let kimi = find_preset(&presets, "kimicode").unwrap();
        let reset = kimi.context_actions.iter().find(|a| a.id == "reset").unwrap();
        assert_eq!(
            reset.steps[0],
            MacroStep::Text {
                value: "/reset".into()
            }
        );
    }

    #[test]
    fn match_preset_prefers_process_then_title_case_insensitively() {
        let presets = builtin_presets();
        // 进程精确匹配（忽略大小写与 .exe）
        assert_eq!(
            match_preset(&presets, "cursor.EXE", "任意标题"),
            Some("cursor")
        );
        assert_eq!(match_preset(&presets, "Cursor", ""), Some("cursor"));
        // 进程未命中 -> 标题关键词
        assert_eq!(
            match_preset(&presets, "chrome.exe", "ChatGPT - Google Chrome"),
            Some("chatgpt")
        );
        assert_eq!(
            match_preset(&presets, "chrome.exe", "Gemini - Google Chrome"),
            Some("gemini")
        );
        assert_eq!(
            match_preset(&presets, "windowsterminal.exe", "claude code — zsh"),
            Some("claude_code")
        );
        assert_eq!(
            match_preset(&presets, "notepad.exe", "无标题 - 记事本"),
            None
        );
        // 进程优先于标题：cursor 进程 + ChatGPT 标题仍命中 cursor
        assert_eq!(
            match_preset(&presets, "Cursor.exe", "ChatGPT - Chrome"),
            Some("cursor")
        );
        // 通用桌面不参与自动匹配
        assert_eq!(match_preset(&presets, "explorer.exe", "桌面"), None);
    }

    #[test]
    fn matches_web_browser_titles_for_dsh_and_antigravity() {
        let presets = builtin_presets();
        // 网页版 DeepSeekRuntime（浏览器标签 / 本地构建标题）
        assert_eq!(
            match_preset(&presets, "msedge.exe", "DeepSeekRuntime - Microsoft Edge"),
            Some("deepseek_harness")
        );
        assert_eq!(
            match_preset(
                &presets,
                "msedge.exe",
                "v0.0.3任务单已写入 — DSH 本地构建 和另外 10 个页面 - 个人 - Microsoft Edge"
            ),
            Some("deepseek_harness")
        );
        // 网页版 Antigravity
        assert_eq!(
            match_preset(
                &presets,
                "msedge.exe",
                "Google Antigravity 和另外 8 个页面 - 个人 - Microsoft Edge"
            ),
            Some("antigravity")
        );
    }

    #[test]
    fn find_action_locates_fixed_and_context_actions() {
        let presets = builtin_presets();
        let fixed = fixed_actions();
        assert_eq!(
            find_action(&presets, &fixed, "cursor", "send").map(|a| a.id.as_str()),
            Some("send")
        );
        assert_eq!(
            find_action(&presets, &fixed, "claude_code", "compact").map(|a| a.id.as_str()),
            Some("compact")
        );
        assert!(find_action(&presets, &fixed, "claude_code", "nonexistent").is_none());
    }

    #[test]
    fn merge_presets_overrides_builtin_and_appends_custom() {
        assert_eq!(merge_presets("").unwrap().len(), 12);
        assert_eq!(merge_presets("  \n\u{feff}").unwrap().len(), 12);

        let json = r#"[
            {
                "id": "cursor",
                "name": "Cursor 定制",
                "context_actions": [
                    {"id": "composer", "label": "Composer Pro", "shortcut": "Ctrl+I",
                     "steps": [{"kind": "key", "spec": "CTRL+I"}]}
                ]
            },
            {
                "id": "my_agent",
                "name": "自定义 Agent",
                "match_processes": ["my-agent.exe"],
                "match_title_keywords": [],
                "context_actions": [
                    {"id": "go", "label": "Go", "shortcut": "Enter",
                     "steps": [{"kind": "key", "spec": "ENTER"}]}
                ]
            }
        ]"#;
        let merged = merge_presets(json).unwrap();
        assert_eq!(merged.len(), 13);
        let cursor = find_preset(&merged, "cursor").unwrap();
        assert_eq!(cursor.name, "Cursor 定制");
        assert_eq!(cursor.context_actions.len(), 1);
        assert_eq!(cursor.context_actions[0].label, "Composer Pro");
        // 未覆盖的匹配规则保留
        assert!(cursor.match_processes.iter().any(|s| s == "Cursor.exe"));
        let custom = find_preset(&merged, "my_agent").unwrap();
        assert_eq!(
            custom.context_actions[0].steps,
            vec![MacroStep::Key {
                spec: "ENTER".into()
            }]
        );
        assert_eq!(
            match_preset(&merged, "my-agent.exe", ""),
            Some("my_agent")
        );

        // 对象包裹形式
        let wrapped = r#"{"presets":[{"id":"cursor","name":"Obj"}]}"#;
        assert_eq!(merge_presets(wrapped).unwrap()[0].name, "Obj");
        // 非法输入报错
        assert!(merge_presets("{bad").is_err());
        assert!(merge_presets("123").is_err());
        assert!(merge_presets("[{\"name\":\"no id\"}]").is_err());
    }
}
