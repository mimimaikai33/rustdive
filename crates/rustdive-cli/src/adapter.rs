//! Per-model planner adapters.
//!
//! Small local models differ less in raw capability than in how they format an
//! answer: Qwen wraps JSON in reasoning or fences, DeepSeek/Spark models emit
//! long thinking blocks, Mage-VL-Cowork uses a GUI-vs-shell tool habit, and
//! grounding specialists prefer browser DOM actions. This module keeps the
//! small, testable differences in one place: an output normalizer and a short
//! prompt suffix selected from the model label. The parser and safety gates
//! stay identical for every model.

/// What differs per model family at the planner boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adapter {
    pub id: &'static str,
    pub label: &'static str,
    /// Extra system-prompt line reminding the model of its answer shape.
    pub prompt_suffix: &'static str,
    /// Whether this family benefits from selective thinking on hard replans.
    pub selective_thinking: bool,
}

const QWEN_SUFFIX: &str = "\nAnswer with one JSON object and nothing else; do not add prose, markdown fences or a second object.";
const DEEPSEEK_SUFFIX: &str =
    "\nDo not show your reasoning; output only the single JSON object for this step.";
const HOLO_SUFFIX: &str = "\nPrefer page_click/read_page on Safari pages and AX press/click on native windows; output one JSON object.";
const MAGE_SUFFIX: &str = "\nChoose the structured tool action first (read_page, page_click, press, type, key, read_file); output one JSON object with an \"action\" field.";
const GENERIC_SUFFIX: &str = "";

/// Resolve a profile from a model label (empty label -> generic).
pub fn for_model(model: &str) -> Adapter {
    let m = model.to_ascii_lowercase();
    if m.contains("mage") {
        Adapter {
            id: "mage",
            label: "Mage-VL",
            prompt_suffix: MAGE_SUFFIX,
            selective_thinking: false,
        }
    } else if m.contains("holo") {
        Adapter {
            id: "holo",
            label: "Holo grounding",
            prompt_suffix: HOLO_SUFFIX,
            selective_thinking: false,
        }
    } else if m.contains("deepseek") || m.contains("spark") {
        Adapter {
            id: "deepseek",
            label: "DeepSeek",
            prompt_suffix: DEEPSEEK_SUFFIX,
            selective_thinking: true,
        }
    } else if m.contains("qwen") {
        Adapter {
            id: "qwen",
            label: "Qwen",
            prompt_suffix: QWEN_SUFFIX,
            selective_thinking: false,
        }
    } else {
        Adapter {
            id: "generic",
            label: "Generic",
            prompt_suffix: GENERIC_SUFFIX,
            selective_thinking: false,
        }
    }
}

/// Strip formatting noise around a model answer before JSON extraction:
/// markdown code fences, a leading `json` tag, and trailing fence markers.
/// Reasoning before the object is handled by `first_object`; this only
/// removes wrappers that would otherwise hide the braces.
pub fn normalize_answer(raw: &str) -> String {
    let mut text = raw.trim().to_string();
    // A <think>...</think> block is analysis, never the step answer.
    while let Some(start) = text.find("<think>") {
        if let Some(rel_end) = text[start..].find("</think>") {
            let end = start + rel_end + "</think>".len();
            text.replace_range(start..end, "");
        } else {
            let rest = &text[start + "<think>".len()..];
            text = match rest.find('{') {
                Some(pos) => rest[pos..].to_string(),
                None => rest.to_string(),
            };
        }
    }
    let mut trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let rest = rest
            .strip_prefix("json")
            .or_else(|| rest.strip_prefix("JSON"))
            .unwrap_or(rest);
        let rest = rest.trim_start_matches(['\r', '\n']);
        trimmed = rest.strip_suffix("```").unwrap_or(rest).trim();
    }
    let unwrapped = unwrap_tool_call(trimmed).unwrap_or_else(|| trimmed.to_string());
    unwrapped
}

/// Some models answer in a tool-call envelope instead of the flat step object:
/// `{"click": {"action": "click", "goal": "Add Tee"}}`. Unwrap a single
/// non-schema key when its value is a step object (or a bare target string), so
/// the parser sees the same flat vocabulary as every other model.
fn unwrap_tool_call(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let obj = value.as_object()?;
    if obj.len() != 1 {
        return None;
    }
    let (key, inner) = obj.iter().next()?;
    const FLAT_KEYS: &[&str] = &[
        "action",
        "goal",
        "why",
        "reason",
        "done",
        "text",
        "key",
        "app",
        "direction",
        "amount",
        "to",
        "query",
        "url",
        "path",
        "accept",
        "question",
        "ask",
        "plan",
        "seconds",
        "expect",
        "target",
        "expects",
    ];
    if FLAT_KEYS.contains(&key.as_str()) {
        return None;
    }
    match inner {
        serde_json::Value::Object(map) => {
            if map.contains_key("action") {
                return serde_json::to_string(inner).ok();
            }
            let mut out = map.clone();
            out.insert("action".into(), serde_json::Value::String(key.clone()));
            serde_json::to_string(&out).ok()
        }
        serde_json::Value::String(s) if !s.trim().is_empty() => {
            serde_json::json!({"action": key, "goal": s})
                .to_string()
                .into()
        }
        _ => None,
    }
}

/// Canonicalize common tool-call style action names to the planner vocabulary.
pub fn canonical_action(action: &str) -> &str {
    match action.trim().to_ascii_lowercase().as_str() {
        "ask" | "clarify" | "question" => "ask_user",
        "tap" | "click_element" | "click_on" => "click",
        "press_button" | "press_element" => "press",
        "enter_text" | "input_text" => "type",
        "press_key" | "keypress" | "key_stroke" => "key",
        "read_screen" | "read_dom" => "read_page",
        _ => action,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_profiles_are_selected_by_label() {
        assert_eq!(for_model("qwen3.5:4b").id, "qwen");
        assert_eq!(for_model("ahmadwaqar/holo-3.1:4b-q4").id, "holo");
        assert_eq!(for_model("deepseek-v4.1-flash").id, "deepseek");
        assert_eq!(for_model("microsoft/Mage-VL-Cowork").id, "mage");
        assert_eq!(for_model("custom-local").id, "generic");
        assert!(for_model("deepseek-v4.1-flash").selective_thinking);
        assert!(!for_model("qwen3.5:4b").selective_thinking);
    }

    #[test]
    fn normalize_strips_think_blocks_and_code_fences() {
        let raw = "<think>maybe press save</think>\n```json\n{\"action\":\"press\",\"goal\":\"Save\"}\n```";
        let out = normalize_answer(raw);
        assert_eq!(out, "{\"action\":\"press\",\"goal\":\"Save\"}");
        let bare = "{\"done\":true,\"why\":\"ok\"}";
        assert_eq!(normalize_answer(bare), bare);
        let unclosed = "<think>still thinking {\"action\":\"read\"}";
        assert_eq!(normalize_answer(unclosed), "{\"action\":\"read\"}");
    }

    #[test]
    fn nested_tool_call_envelopes_unwrap_to_flat_steps() {
        let raw = r#"{"click": {"action": "click", "goal": "Add Tee", "why": "add to cart"}}"#;
        let out = normalize_answer(raw);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["action"], "click");
        assert_eq!(v["goal"], "Add Tee");
        let bare = normalize_answer(r#"{"press": "Save"}"#);
        let v: serde_json::Value = serde_json::from_str(&bare).unwrap();
        assert_eq!(v["action"], "press");
        assert_eq!(v["goal"], "Save");
        let flat = r#"{"action":"click","goal":"Add Tee"}"#;
        assert_eq!(normalize_answer(flat), flat);
    }

    #[test]
    fn tool_style_action_aliases_are_canonical() {
        assert_eq!(canonical_action("enter_text"), "type");
        assert_eq!(canonical_action("Tap"), "click");
        assert_eq!(canonical_action("clarify"), "ask_user");
        assert_eq!(canonical_action("read_screen"), "read_page");
        assert_eq!(canonical_action("press"), "press");
    }
}
