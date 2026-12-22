//! `rustdive see` — what the pixels show, when the tree shows nothing.
//!
//! The Accessibility tree answers most questions for 20 tokens a node. This is
//! the other case: a canvas, a game, a remote desktop, an Electron surface that
//! reports a shell. There is no node to rank, only a picture.
//!
//! Three stages, in the order of what they cost:
//!
//! 1. **OCR** (`rustdive_mac::screen`, on device, no model). One rectangle per
//!    text line, 230 ms for a full window. This is the stage that carries the
//!    text-heavy pixel world, and it needs no endpoint at all.
//! 2. **The vision role, `ground` by default** — one named element to one
//!    coordinate (`ground`), or a JSON array of interactive elements
//!    (`caption`, opt-in and slow on a full window). The only stage that can
//!    name an icon or a button without text. A caption also invents rectangles,
//!    which is why stage 1 runs first and its rectangles win: an element the
//!    model places on top of a line OCR already read is dropped, not merged.
//! 3. **The same role in `embed` mode** — a multimodal embedding model. It
//!    proposes nothing; it re-ranks the candidates OCR found by comparing a crop
//!    of each against the goal, through the same `vector::rank`/`assess` the
//!    label path uses. One forward pass per crop, no generation, a margin that
//!    can be thresholded.
//!
//! Every stage produces `rustdive_core::Node` with the fields the tree fills, so
//! the ranker, the gate and the intent hash run unchanged over a screen that has
//! no Accessibility tree. The id is synthetic — hashed from role, label and
//! rectangle — because there is no window and no path to derive it from; it is
//! domain-separated from the tree's ids so the two can never collide.
//!
//! What this file refuses to do: invent a click point. No image, no OCR text, no
//! role configured — the answer is "no pixel path", with the line that would
//! configure one.
//!
//! What it does after a click is the fourth thing, and it has no stage of its
//! own: the window is read again and the two sets of words are compared
//! (`TextSet`, `compare`, `Signal`). The text is the only part of a capture that
//! repeats, so it is the only evidence a pixel press can produce — and therefore
//! the only thing that can turn one green. Text that did not move, or a window
//! with no text at all, decides nothing: those presses stay "unverified", which
//! is the answer a person can act on and a fabricated green is not.

use std::time::{Duration, Instant};

use rustdive_core::vector::{Confidence, Scored, Thresholds, assess, rank};
use rustdive_core::{Node, NodeId, Point, Rect};
use serde_json::{Value, json};

use crate::config::Model;
use crate::net::Conn;
use rustdive_mac::screen::{self, Capture, TextLine, WindowRef};

/// How many OCR proposals the embed mode compares at most.
///
/// Each one is a forward pass with a cropped image on the wire. Twelve keeps a
/// re-rank under a second on a local server and still covers a sidebar; the cap
/// is a decision, not a measurement.
const MAX_CROPS: usize = 12;

// ------------------------------------------------------------------ base64

/// RFC 4648 base64, the standard alphabet with padding.
///
/// Hand-written because the workspace has three dependencies and this is one
/// of the two places that need it: the image goes into the request as a
/// `data:` URI or as a native `images` entry, and both are base64 or nothing.
pub(crate) mod base64 {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn encode(bytes: &[u8]) -> String {
        // 4 characters per 3 bytes, rounded up, and every character is ASCII:
        // with_capacity on bytes keeps the string from growing three times.
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = *chunk.get(1).unwrap_or(&0) as u32;
            let b2 = *chunk.get(2).unwrap_or(&0) as u32;
            let triple = (b0 << 16) | (b1 << 8) | b2;

            out.push(ALPHABET[(triple >> 18) as usize & 0x3f] as char);
            out.push(ALPHABET[(triple >> 12) as usize & 0x3f] as char);
            // The last group carries padding instead of a character it does not
            // have. A decoder that reads a stray zero byte as data produces a
            // longer, wrong image.
            out.push(if chunk.len() > 1 {
                ALPHABET[(triple >> 6) as usize & 0x3f] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                ALPHABET[triple as usize & 0x3f] as char
            } else {
                '='
            });
        }
        out
    }
}

// -------------------------------------------------------------------- frame

/// The frame an element rectangle is expressed in.
///
/// A model answers in the pixel space of the image it was shown. `Node::bounds`
/// is physical pixels of the screen. Both are the same space for a capture at
/// native resolution — that is the one conversion this struct exists to make
/// explicit, because a 2x factor applied twice or not at all is the difference
/// between clicking a button and clicking above it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    /// Image size in pixels.
    pub pixels: (u32, u32),
    /// Pixels per point, from the image and the window.
    pub ratio: f64,
    /// Window origin in points.
    pub origin: Point,
}

impl Frame {
    pub fn from_capture(cap: &Capture) -> Frame {
        Frame {
            pixels: cap.pixels,
            ratio: cap.ratio(),
            origin: cap.window.origin,
        }
    }

    /// Image pixels relative to the window, as physical pixels on the screen.
    pub fn to_pixels(&self, r: Rect) -> Rect {
        Rect::new(
            self.origin.x * self.ratio + r.x,
            self.origin.y * self.ratio + r.y,
            r.w,
            r.h,
        )
    }

    /// Physical pixels on the screen, as points — the unit a click takes.
    pub fn to_points(&self, p: Point) -> Point {
        Point::new(p.x / self.ratio, p.y / self.ratio)
    }
}

/// One element a stage named, in image pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Element {
    pub role: String,
    pub label: String,
    pub rect: Rect,
}

// --------------------------------------------------------------------- ids

/// A stable id for an element that has no Accessibility identity.
///
/// Hashed from role, label and rectangle, with a domain tag of its own: a pixel
/// element must never share an id with a tree node, or a journal entry from the
/// tree path would point at a pixel of the screen. The rectangle goes in as the
/// answer gave it: an element that moves is a different element, which is what
/// the intent hash wants to see as well.
pub fn id_of(role: &str, label: &str, rect: Rect) -> NodeId {
    let mut h = blake3::Hasher::new();
    h.update(b"pixel.v1\0");
    h.update(role.as_bytes());
    h.update(b"\0");
    h.update(label.as_bytes());
    h.update(b"\0");
    for step in rect.quantized() {
        h.update(&step.to_le_bytes());
    }
    let out = h.finalize();
    let mut buf = [0u8; 8];
    buf.copy_from_slice(&out.as_bytes()[..8]);
    NodeId(u64::from_le_bytes(buf))
}

/// The Accessibility role name for what a stage called the element.
///
/// The gate and the ranker are written against AX role names — a pressable node
/// with a label is compensable, a navigation role is reversible. Mapping here,
/// at the boundary, is what lets both run unchanged over pixels instead of
/// growing a second set of rules.
fn ax_role(role: &str) -> String {
    let r = role.trim().to_lowercase();
    let named = if r.contains("check") {
        "AXCheckBox"
    } else if r.contains("radio") {
        "AXRadioButton"
    } else if r.contains("tab") {
        "AXTab"
    } else if r.contains("menu") {
        "AXMenuItem"
    } else if r.contains("button") {
        "AXButton"
    } else if r.contains("link") {
        "AXLink"
    } else if r.contains("field") || r.contains("input") || r.contains("textbox") {
        "AXTextField"
    } else if r.contains("image") || r.contains("icon") {
        "AXImage"
    } else if r.contains("text") || r.contains("label") {
        "AXStaticText"
    } else {
        // Nothing recognized. `classify` then treats it as a labeled pressable
        // node, and the gate decides — a made-up role would decide instead.
        "AXUnknown"
    };
    named.to_string()
}

fn node_of(frame: &Frame, role: &str, label: &str, rect: Rect) -> Node {
    Node {
        id: id_of(role, label, rect),
        role: ax_role(role),
        subrole: String::new(),
        label: label.trim().to_string(),
        value: String::new(),
        identifier: String::new(),
        bounds: frame.to_pixels(rect),
        // What would be attempted on it: a click at the centre. `is_target`,
        // the ranker's "pressable" bonus and the gate all read this, and a node
        // without an action would be invisible to all three.
        actions: vec!["AXPress".to_string()],
        // Pixels cannot tell an enabled control from a disabled one. Claiming
        // `false` would hide every element on a screen that has no tree, and
        // claiming knowledge here would be a lie; the postcondition is the
        // evidence.
        enabled: true,
        focused: false,
    }
}

/// OCR lines as nodes.
///
/// The text is taken as it stands, also when it is one word of a sentence: a
/// line is what a person could click, and joining lines into paragraphs would
/// move the rectangle away from the words the goal named.
pub fn ocr_nodes(frame: &Frame, lines: &[TextLine]) -> Vec<Node> {
    usable_lines(lines)
        .iter()
        .map(|line| node_of(frame, "text", &line.text, line.rect))
        .collect()
}

/// The lines worth acting on, and worth comparing.
///
/// One filter for both: below half confidence the recognizer is guessing, and a
/// guess is worse than a missing line — it ranks, and in a comparison it would
/// read as a change the next time it guessed differently.
fn usable_lines(lines: &[TextLine]) -> Vec<TextLine> {
    lines
        .iter()
        .filter(|line| line.confidence >= 0.5 && line.rect.w >= 1.0 && line.rect.h >= 1.0)
        .cloned()
        .collect()
}

/// Elements a model named, as nodes — minus the ones that duplicate known text.
///
/// `known` holds the rectangles OCR already read. A model that places a box over
/// a line OCR understood adds nothing and can only add a wrong label to a right
/// one, so the box is dropped. Geometry decides, not the label: a model's spelling
/// of the same text drifts and a comparison of strings would let both through.
pub fn model_nodes(frame: &Frame, elements: &[Element], known: &[Rect]) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::with_capacity(elements.len());
    for e in elements {
        if e.label.trim().is_empty() && e.role.trim().is_empty() {
            continue;
        }
        if covers_known(e.rect, known) {
            continue;
        }
        out.push(node_of(frame, &e.role, &e.label, e.rect));
    }
    out
}

/// Is more than half of `rect` already covered by a rectangle OCR read?
fn covers_known(rect: Rect, known: &[Rect]) -> bool {
    let area = rect.area();
    if area <= 0.0 {
        return true;
    }
    let mut covered = 0.0;
    for k in known {
        let w = (rect.x + rect.w).min(k.x + k.w) - rect.x.max(k.x);
        let h = (rect.y + rect.h).min(k.y + k.h) - rect.y.max(k.y);
        if w > 0.0 && h > 0.0 {
            covered += w * h;
        }
    }
    // Halves can overlap when two OCR lines are nested; a sum above the area
    // only means the box is well covered.
    covered >= area * 0.5
}

// ------------------------------------------------------------ parsing a reply

/// Pulls the element list out of whatever the model answered.
///
/// The bracket search is not laziness: models wrap a JSON array in prose, in a
/// code fence, or in both, and `serde_json::from_str` on the whole answer then
/// fails on a usable result. Every field is read tolerantly — a key named `w`,
/// `width` or `bbox` is the same intent — because a correct answer in another
/// spelling is not a wrong answer, and the geometric check afterwards is what
/// separates a real element from a hallucinated one.
pub fn parse_elements(raw: &str, bounds: (u32, u32)) -> Result<Vec<Element>, String> {
    let start = raw.find('[').ok_or("no array in the answer")?;
    let body = &raw[start..];
    let slice = match body.rfind(']') {
        Some(end) => &body[..=end],
        // Cut off by a token limit: read what is there instead of throwing the
        // whole answer away.
        None => body,
    };

    let items: Vec<Value> = match serde_json::from_str::<Vec<Value>>(slice) {
        Ok(list) => list,
        // A broken array: take the objects that are complete.
        Err(_) => objects(slice),
    };

    let mut out: Vec<Element> = Vec::new();
    for item in &items {
        let Some(element) = element_of(item) else {
            continue;
        };
        // Outside the image is outside the window. A rectangle there would
        // become a click on whatever happens to be at that spot on the screen.
        if !element.rect.w.is_finite()
            || !element.rect.h.is_finite()
            || !element.rect.x.is_finite()
            || !element.rect.y.is_finite()
            || element.rect.w < 1.0
            || element.rect.h < 1.0
        {
            continue;
        }
        if element.rect.x < 0.0
            || element.rect.y < 0.0
            || element.rect.x + element.rect.w > bounds.0 as f64
            || element.rect.y + element.rect.h > bounds.1 as f64
        {
            continue;
        }
        if out.iter().any(|seen| seen.rect == element.rect) {
            continue;
        }
        out.push(element);
    }
    if out.is_empty() {
        return Err("the answer held no element".into());
    }
    Ok(out)
}

fn element_of(item: &Value) -> Option<Element> {
    let map = item.as_object()?;
    let role = text_field(map, &["role", "type", "kind", "element"]).unwrap_or_default();
    let label = text_field(map, &["label", "text", "name", "title", "value"]).unwrap_or_default();
    let rect = rect_field(map)?;
    if role.is_empty() && label.is_empty() {
        return None;
    }
    Some(Element { role, label, rect })
}

fn text_field(map: &serde_json::Map<String, Value>, names: &[&str]) -> Option<String> {
    for name in names {
        match map.get(*name) {
            Some(Value::String(s)) if !s.trim().is_empty() => return Some(s.trim().to_string()),
            Some(Value::Number(n)) => return Some(n.to_string()),
            _ => {}
        }
    }
    None
}

fn rect_field(map: &serde_json::Map<String, Value>) -> Option<Rect> {
    // A nested box: {"bbox": [x, y, w, h]} or {"rect": {"x":…, "y":…}}.
    for name in ["bbox", "box", "rect", "bounds"] {
        if let Some(v) = map.get(name)
            && let Some(r) = rect_of_value(v)
        {
            return Some(r);
        }
    }
    let x = number_field(map, &["x", "left"])?;
    let y = number_field(map, &["y", "top"])?;
    let w = number_field(map, &["w", "width"])?;
    let h = number_field(map, &["h", "height"])?;
    Some(Rect::new(x, y, w, h))
}

fn rect_of_value(v: &Value) -> Option<Rect> {
    match v {
        Value::Array(items) if items.len() == 4 => {
            let nums: Vec<f64> = items.iter().map(number_of).collect::<Option<_>>()?;
            Some(Rect::new(nums[0], nums[1], nums[2], nums[3]))
        }
        Value::Object(map) => {
            let x = number_field(map, &["x", "left"])?;
            let y = number_field(map, &["y", "top"])?;
            let w = number_field(map, &["w", "width"])?;
            let h = number_field(map, &["h", "height"])?;
            Some(Rect::new(x, y, w, h))
        }
        _ => None,
    }
}

fn number_field(map: &serde_json::Map<String, Value>, names: &[&str]) -> Option<f64> {
    for name in names {
        if let Some(v) = map.get(*name)
            && let Some(n) = number_of(v)
        {
            return Some(n);
        }
    }
    None
}

/// A number, or a string that holds one.
///
/// Models write `"x": "120"` often enough that refusing it would reject correct
/// answers over a quote mark.
fn number_of(v: &Value) -> Option<f64> {
    let n = match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }?;
    (n.is_finite() && n.abs() <= 1_000_000.0).then_some(n)
}

/// Every complete `{…}` object in a broken array.
fn objects(slice: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, c) in slice.char_indices() {
        match c {
            '{' => {
                if depth == 0 {
                    start = i;
                }
                depth += 1;
            }
            '}' => {
                depth -= 1;
                if depth == 0
                    && let Ok(v) = serde_json::from_str::<Value>(&slice[start..=i])
                {
                    out.push(v);
                }
            }
            _ => {}
        }
    }
    out
}

// ------------------------------------------------------------------- vision

/// Which half of the vision role is configured.
///
/// The difference is not a preference, it is the kind of question: a captioning
/// model is asked to name elements it sees; an embedding model is asked to
/// compare a crop against a goal; a grounding model is asked where one named
/// element is. All are vision, only caption and ground can invent a rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Caption,
    Embed,
    Ground,
}

impl Kind {
    pub fn of(model: &Model) -> Kind {
        match model.kind.trim().to_ascii_lowercase().as_str() {
            "embed" | "embedding" => Kind::Embed,
            "caption" => Kind::Caption,
            _ => Kind::Ground,
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            Kind::Caption => "caption",
            Kind::Embed => "embed",
            Kind::Ground => "ground",
        }
    }
}

/// The vision role as configured. `None` means: none was set up, and no pixel
/// path that needs one runs.
pub fn configured() -> (Option<Model>, &'static str) {
    let (model, source, _) = crate::config::resolve_vision();
    (model, source)
}

/// The model an explicit `caption` role provides, or a legacy `vision` role
/// that was configured with `kind=caption`. A grounding or embedding `vision`
/// model never answers a scene description.
pub fn caption_role(caption: Option<Model>, vision: Option<Model>) -> Option<Model> {
    if let Some(mut model) = caption.filter(|m| m.enabled) {
        model.kind = Kind::Caption.tag().into();
        return Some(model);
    }
    vision.filter(|m| m.enabled && Kind::of(m) == Kind::Caption)
}

/// The caption role as configured for live-stream scene sentences.
pub fn configured_caption() -> (Option<Model>, &'static str) {
    let (caption, csource, _) = crate::config::resolve_caption();
    if let Some(model) = caption_role(caption, None) {
        return (Some(model), csource);
    }
    let (vision, vsource) = configured();
    if let Some(model) = caption_role(None, vision) {
        return (Some(model), vsource);
    }
    (None, "none")
}

/// The caption prompts: the system line and the user text, without the image.
/// Shared by the `/v1` body and the native `/api/chat` call, so both surfaces
/// ask the same question.
fn caption_prompts(frame: &Frame, goal: Option<&str>) -> (&'static str, String) {
    let system = "You list the interactive elements of a screenshot of a macOS window. \
                  Answer with a JSON array and nothing else. Each element is one object: \
                  {\"role\": \"button|link|text_field|checkbox|menu_item|tab|image|text|other\", \
                  \"label\": \"the visible text, or a short name for an icon\", \
                  \"x\": 0, \"y\": 0, \"w\": 0, \"h\": 0} — x and y are the top-left corner, \
                  w and h the size, all in pixels of the image you are shown. No prose, no \
                  markdown, no explanation.";
    let mut user = format!(
        "The image is {}x{} pixels and shows a window of {:.0}x{:.0} points. List every \
         element a person could click, with the text it shows.",
        frame.pixels.0,
        frame.pixels.1,
        frame.pixels.0 as f64 / frame.ratio,
        frame.pixels.1 as f64 / frame.ratio
    );
    if let Some(goal) = goal {
        user.push_str(&format!("\nThe person is looking for: {goal}"));
    }
    (system, user)
}

/// The caption request body on the `/v1` surface: the prompt and the
/// screenshot as a data URI.
///
/// Thinking is off under both field names servers use — llama.cpp reads
/// `chat_template_kwargs`, Ollama's `/v1` surface reads `reasoning_effort`
/// (measured: qwen3 with it leaves `content` empty and answers into
/// `reasoning`). A vision model that thinks first costs more than the answer it
/// thinks about, and the answer is a list. `keep_alive` and `options.num_ctx`
/// ride along for servers that honor them there; on Ollama the native surface
/// is used instead (see `Vision::probe_native`).
fn caption_body(model: &str, frame: &Frame, png: &[u8], goal: Option<&str>) -> String {
    let (system, user) = caption_prompts(frame, goal);
    let mut body = json!({
        "model": model,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": [
                {"type": "text", "text": user},
                {"type": "image_url", "image_url": {"url": data_uri(png)}},
            ]},
        ],
        "temperature": 0.0,
        "chat_template_kwargs": {"enable_thinking": false},
        "reasoning_effort": "none",
        "max_tokens": 2048,
        "stream": false,
    });
    if let Some(ka) = crate::llm::keep_alive() {
        body["keep_alive"] = json!(ka);
    }
    if let Some(nc) = crate::llm::num_ctx() {
        body["options"] = json!({"num_ctx": nc});
    }
    body.to_string()
}

/// The grounding prompts: the system line and the user text, without the
/// image. Shared by the `/v1` body and the native `/api/chat` call.
fn ground_prompts(frame: &Frame, goal: &str) -> (&'static str, String) {
    let system = "You locate one UI element in a screenshot of a macOS window. \
                  Answer with one JSON object and nothing else: \
                  {\"action\":\"left_click\",\"x\":<int>,\"y\":<int>} where x and y \
                  are integers in [0,1000] normalized to the image, origin top-left. \
                  Pick the element the task names. No prose.";
    let user = format!(
        "The image is {}x{} pixels and shows a window of {:.0}x{:.0} points.\nTask: {}",
        frame.pixels.0,
        frame.pixels.1,
        frame.pixels.0 as f64 / frame.ratio,
        frame.pixels.1 as f64 / frame.ratio,
        goal.trim()
    );
    (system, user)
}

/// The grounding request body on the `/v1` surface: one named element, asked
/// for one JSON object with normalized `x`/`y` in `[0, 1000]`.
///
/// Measured with `ahmadwaqar/holo-3.1:4b-q4` behind Ollama's OpenAI endpoint:
/// through the `tools` schema the model put a malformed pair in `content`
/// (`"coordinate":106, 825`) and no tool call, while the plain one-object
/// request answered clean at 0.74–0.76 s warm (15/15 on the fixture). The
/// parser below still reads a tool-call pair when a server does return one.
fn ground_body(model: &str, frame: &Frame, png: &[u8], goal: &str) -> String {
    let (system, user) = ground_prompts(frame, goal);
    let mut body = json!({
        "model": model,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": [
                {"type": "text", "text": user},
                {"type": "image_url", "image_url": {"url": data_uri(png)}},
            ]},
        ],
        "temperature": 0.0,
        "chat_template_kwargs": {"enable_thinking": false},
        "reasoning_effort": "none",
        "max_tokens": 120,
        "stream": false,
    });
    if let Some(ka) = crate::llm::keep_alive() {
        body["keep_alive"] = json!(ka);
    }
    if let Some(nc) = crate::llm::num_ctx() {
        body["options"] = json!({"num_ctx": nc});
    }
    body.to_string()
}

/// The box around a grounded point: 24 image pixels square, clamped inside the
/// image. The centre is the coordinate the model gave; the pixel press clicks
/// the rectangle's centre, so the box never moves the point it came from.
fn ground_element(frame: &Frame, label: &str, nx: f64, ny: f64) -> Option<Element> {
    if !nx.is_finite() || !ny.is_finite() {
        return None;
    }
    let (w, h) = (frame.pixels.0 as f64, frame.pixels.1 as f64);
    if w < 1.0 || h < 1.0 {
        return None;
    }
    let px = (nx / 1000.0 * w).clamp(0.0, w);
    let py = (ny / 1000.0 * h).clamp(0.0, h);
    let side_x = 24.0_f64.min(w);
    let side_y = 24.0_f64.min(h);
    let x = (px - side_x / 2.0).clamp(0.0, (w - side_x).max(0.0));
    let y = (py - side_y / 2.0).clamp(0.0, (h - side_y).max(0.0));
    Some(Element {
        role: "button".into(),
        label: label.trim().to_string(),
        rect: Rect::new(x, y, side_x, side_y),
    })
}

fn ground_num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn ground_point(v: &Value) -> Option<(f64, f64)> {
    let o = v.as_object()?;
    if let (Some(x), Some(y)) = (
        o.get("x").and_then(ground_num),
        o.get("y").and_then(ground_num),
    ) {
        return Some((x, y));
    }
    let c = o
        .get("coordinate")
        .or_else(|| o.get("coordinates"))
        .or_else(|| o.get("point"))?;
    match c {
        Value::Array(a) if a.len() >= 2 => Some((ground_num(&a[0])?, ground_num(&a[1])?)),
        Value::Object(p) => Some((
            p.get("x").and_then(ground_num)?,
            p.get("y").and_then(ground_num)?,
        )),
        // `{"coordinate": 104, "y": 828}` — the pair split over two keys.
        Value::Number(_) | Value::String(_) => {
            Some((ground_num(c)?, o.get("y").and_then(ground_num)?))
        }
        _ => None,
    }
}

/// A pair written without its brackets, e.g. `"coordinate":106, 825`.
fn ground_pair_in_text(s: &str) -> Option<(f64, f64)> {
    fn take(s: &str) -> Option<(f64, &str)> {
        let s = s.trim_start();
        let end = s
            .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
            .unwrap_or(s.len());
        if end == 0 {
            return None;
        }
        Some((s[..end].parse::<f64>().ok()?, &s[end..]))
    }
    let i = s.find("\"coordinate\"")? + "\"coordinate\"".len();
    let rest = s[i..].trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('[').unwrap_or(rest).trim_start();
    let (x, rest) = take(rest)?;
    let rest = rest.trim_start().strip_prefix(',')?.trim_start();
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let (y, _) = take(rest)?;
    Some((x, y))
}

/// Pulls the grounded coordinate out of the reply.
///
/// Accepted shapes: a JSON object with `x`/`y` (the requested one), a tool
/// call whose `arguments` carry `coordinate: [x,y]` (a JSON string or an
/// object, depending on the server), and a pair split as
/// `{"coordinate": 104, "y": 828}`. A malformed pair without brackets is read
/// when the digits follow the key directly. Anything else is a miss — a number
/// invented out of prose would be a click nobody measured.
pub fn parse_ground(raw: &str, frame: &Frame, label: &str) -> Result<Vec<Element>, String> {
    let v: Value = serde_json::from_str(raw).map_err(|e| format!("reply not readable: {e}"))?;
    // The chat-completions envelope, or Ollama's native {"message": …} one.
    let msg = v
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .or_else(|| v.get("message"))
        .ok_or("no message in the reply")?;
    let args = msg
        .get("tool_calls")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .and_then(|t| t.get("function"))
        .and_then(|f| f.get("arguments"));
    let args_text = match args {
        Some(Value::String(s)) => Some(s.as_str()),
        _ => None,
    };
    let parsed_args: Option<Value> = match args {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        Some(v) => Some(v.clone()),
        None => None,
    };
    let content_text = msg.get("content").and_then(Value::as_str).unwrap_or("");
    let content_json = content_text
        .find('{')
        .and_then(|i| serde_json::from_str::<Value>(&content_text[i..]).ok());
    let pair = parsed_args
        .as_ref()
        .or(content_json.as_ref())
        .and_then(ground_point)
        .or_else(|| args_text.and_then(ground_pair_in_text))
        .or_else(|| ground_pair_in_text(content_text));
    match pair.and_then(|(x, y)| ground_element(frame, label, x, y)) {
        Some(e) => Ok(vec![e]),
        None => Err("no coordinate in the grounding answer".into()),
    }
}

/// A connected vision endpoint.
pub struct Vision {
    conn: Conn,
    pub model: Model,
    pub kind: Kind,
    /// Cached answer: does this endpoint speak Ollama's native API? Probed on
    /// the first model call, the same pattern `llm::Llm` uses for chat.
    native: Option<bool>,
}

impl Vision {
    pub fn connect(model: Model) -> Result<Vision, String> {
        let conn = connection(&model)?;
        Ok(Vision {
            kind: Kind::of(&model),
            conn,
            model,
            native: None,
        })
    }

    /// Ollama native or not, cached after the first look. The native surface
    /// is the one that honors `options.num_ctx` per request (measured on Ollama
    /// 0.40.24: `/v1/chat/completions` accepts the field and ignores it), so
    /// vision requests take the bounded window there too — otherwise a vision
    /// call would ask for the server's default window and force a reload at
    /// that size. The probe opens its own connection and never touches this
    /// one.
    fn probe_native(&mut self) -> bool {
        if let Some(known) = self.native {
            return known;
        }
        let native = crate::llm::native_endpoint(&self.model, Duration::from_secs(8));
        self.native = Some(native);
        native
    }

    /// The elements a captioning model names, in image pixels.
    pub fn caption(
        &mut self,
        png: &[u8],
        frame: &Frame,
        goal: Option<&str>,
    ) -> Result<Vec<Element>, String> {
        let raw = if self.probe_native() {
            let (system, user) = caption_prompts(frame, goal);
            crate::llm::native_chat(
                &mut self.conn,
                &self.model.model,
                system,
                &user,
                Some(png),
                2048,
                0.0,
            )?
        } else {
            let body = caption_body(&self.model.model, frame, png, goal);
            self.conn.post_json("/v1/chat/completions", &body)?
        };
        let text = answer_text(&raw)?;
        parse_elements(&text, frame.pixels)
    }

    /// One short sentence about what is visibly on the image. Used by the
    /// live stream when pixels changed and no text did: the grid says that
    /// something moved, the caption role says what.
    pub fn describe(
        &mut self,
        png: &[u8],
        frame: &Frame,
        question: &str,
    ) -> Result<String, String> {
        let system = "You look at a screenshot of a macOS window changed without text. \
                      Answer with one short sentence (at most 25 words) describing what is \
                      visibly on it now. No JSON, no markdown, no preamble.";
        let user = format!(
            "The image is {}x{} pixels. {}",
            frame.pixels.0,
            frame.pixels.1,
            question.trim()
        );
        let raw = if self.probe_native() {
            crate::llm::native_chat(
                &mut self.conn,
                &self.model.model,
                system,
                &user,
                Some(png),
                90,
                0.0,
            )?
        } else {
            let mut body = json!({
                "model": self.model.model,
                "messages": [
                    {"role": "system", "content": system},
                    {"role": "user", "content": [
                        {"type": "text", "text": user},
                        {"type": "image_url", "image_url": {"url": data_uri(png)}},
                    ]},
                ],
                "temperature": 0.0,
                "chat_template_kwargs": {"enable_thinking": false},
                "reasoning_effort": "none",
                "max_tokens": 90,
                "stream": false,
            });
            if let Some(ka) = crate::llm::keep_alive() {
                body["keep_alive"] = json!(ka);
            }
            if let Some(nc) = crate::llm::num_ctx() {
                body["options"] = json!({"num_ctx": nc});
            }
            self.conn
                .post_json("/v1/chat/completions", &body.to_string())?
        };
        let text = answer_text(&raw)?;
        let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            return Err("vision role answered with no text".into());
        }
        Ok(line.chars().take(240).collect())
    }

    /// Where one named element is, in image pixels — one box around the
    /// coordinate a grounding model returned.
    pub fn ground(
        &mut self,
        png: &[u8],
        frame: &Frame,
        goal: &str,
    ) -> Result<Vec<Element>, String> {
        let raw = if self.probe_native() {
            let (system, user) = ground_prompts(frame, goal);
            crate::llm::native_chat(
                &mut self.conn,
                &self.model.model,
                system,
                &user,
                Some(png),
                120,
                0.0,
            )?
        } else {
            let body = ground_body(&self.model.model, frame, png, goal);
            self.conn.post_json("/v1/chat/completions", &body)?
        };
        parse_ground(&raw, frame, goal)
    }

    /// One embedding of a cropped image.
    ///
    /// Two request shapes, because two servers exist and only one of them is
    /// the common `/v1` form: content parts on `/v1/embeddings`, and Ollama's own
    /// `{"input": [""], "images": [base64]}` on `/api/embed`. Measured on Ollama
    /// 0.40.22: the content-part form answers 400 ("input.image_url must be a
    /// string", and with a string, "unknown input field"), the native form
    /// answers 200 — with a vector that ignores the image, which the caller's
    /// identical-vector check then refuses.
    pub fn embed_image(&mut self, png: &[u8]) -> Result<Vec<f32>, String> {
        let body = json!({
            "model": self.model.model,
            "input": [{"type": "image_url", "image_url": {"url": data_uri(png)}}],
            "encoding_format": "float",
        })
        .to_string();
        match self.conn.post_json("/v1/embeddings", &body) {
            Ok(raw) => embedding_of(&raw),
            Err(first) => {
                // The connection is dead after an error — the rest of that 400
                // is still in the socket and would be read as the next reply's
                // header. A second shape needs a second connection.
                let mut conn = connection(&self.model)?;
                let mut native = json!({
                    "model": self.model.model,
                    "input": [""],
                    "images": [base64::encode(png)],
                });
                if let Some(ka) = crate::llm::keep_alive() {
                    native["keep_alive"] = json!(ka);
                }
                let out = match conn.post_json("/api/embed", &native.to_string()) {
                    Ok(raw) => embedding_of(&raw),
                    Err(second) => Err(format!("{first} · {second}")),
                };
                self.conn = conn;
                out
            }
        }
    }

    /// One embedding of a text.
    ///
    /// The plain `/v1` form: `input` as a list of strings. Content parts are
    /// for images; measured on Ollama 0.40.22, a `{"type":"text", …}` part there
    /// answers 400 "unknown input field \"type\"".
    pub fn embed_text(&mut self, text: &str) -> Result<Vec<f32>, String> {
        let body = json!({
            "model": self.model.model,
            "input": [text],
            "encoding_format": "float",
        })
        .to_string();
        let raw = self.conn.post_json("/v1/embeddings", &body)?;
        embedding_of(&raw)
    }

    /// Re-ranks OCR candidates by what their pixels look like against the goal.
    ///
    /// The ranker is `rustdive_core::vector` — the same cosine, the same
    /// thresholds, the same margin logic the label path uses. A second ranker
    /// here would be a second definition of "close enough".
    pub fn rerank(
        &mut self,
        cap: &Capture,
        candidates: &[Node],
        goal: &str,
    ) -> Result<(Vec<Node>, Confidence, f64), String> {
        let t0 = Instant::now();
        let goal_vec = self.embed_text(goal)?;

        let mut kept: Vec<(Node, Vec<f32>)> = Vec::new();
        for node in candidates.iter().take(MAX_CROPS) {
            // The node's bounds are physical pixels on the screen; the crop has
            // to be in image pixels, so the window origin comes back off.
            let origin_x = cap.window.origin.x * cap.ratio();
            let origin_y = cap.window.origin.y * cap.ratio();
            let local = Rect::new(
                node.bounds.x - origin_x,
                node.bounds.y - origin_y,
                node.bounds.w,
                node.bounds.h,
            );
            let png = cap.crop_png(local).map_err(|e| e.to_string())?;
            match self.embed_image(&png) {
                Ok(v) => kept.push((node.clone(), v)),
                // One crop the endpoint refuses is not the end of the rerank;
                // without any crop it is.
                Err(e) if kept.is_empty() => return Err(e),
                Err(_) => continue,
            }
        }
        if kept.is_empty() {
            return Err("no crop could be embedded".into());
        }

        // Measured trap: an endpoint that does not look at the image answers with
        // the same vector for every crop — Ollama 0.40.22 does exactly that for
        // `embeddinggemma-2:440m-local`, with cosine 1.0000 between two unrelated
        // windows. A ranking over that is a confident answer about nothing.
        //
        // One candidate proves nothing by comparison, so a control crop of a
        // different corner of the same window goes along with every rerank. If
        // the endpoint ignored the image, its vector equals the control's.
        let (w, h) = (cap.pixels.0 as f64, cap.pixels.1 as f64);
        let control = Rect::new(
            (w * 0.7).floor(),
            (h * 0.7).floor(),
            (w * 0.3).floor().max(1.0),
            (h * 0.3).floor().max(1.0),
        );
        let control_png = cap.crop_png(control).map_err(|e| e.to_string())?;
        let control_vec = self.embed_image(&control_png)?;
        let identical = |v: &Vec<f32>| v == &control_vec;
        if kept.iter().any(|(_, v)| identical(v)) {
            return Err(
                "the endpoint returned the same vector for every crop — it did not look at \
                 the image"
                    .into(),
            );
        }

        let vectors: Vec<&[f32]> = kept.iter().map(|(_, v)| v.as_slice()).collect();
        let ranked: Vec<Scored> = rank(&goal_vec, &vectors);
        let confidence = assess(&ranked, Thresholds::default());
        let ordered: Vec<Node> = ranked.iter().map(|s| kept[s.index].0.clone()).collect();
        Ok((ordered, confidence, t0.elapsed().as_secs_f64() * 1000.0))
    }
}

/// A connection to the endpoint of this role.
///
/// A vision answer is slower than a chat answer: the image has to be encoded and
/// the model has to look at it before it writes one token.
fn connection(model: &Model) -> Result<Conn, String> {
    model.check()?;
    let (host, port) = model.host_port();
    let mut conn = Conn::connect(&host, port, Duration::from_secs(120))?;
    if let Some(key) = &model.api_key {
        conn.authorize(key);
    }
    Ok(conn)
}

pub(crate) fn data_uri(png: &[u8]) -> String {
    format!("data:image/png;base64,{}", base64::encode(png))
}

/// The text of the first choice, whichever shape the server used.
fn answer_text(raw: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(raw).map_err(|e| format!("reply not readable: {e}"))?;
    if let Some(text) = v["choices"][0]["message"]["content"].as_str() {
        return Ok(text.to_string());
    }
    // A content array of parts, as some servers answer for multimodal models.
    if let Some(parts) = v["choices"][0]["message"]["content"].as_array() {
        let text: String = parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if !text.trim().is_empty() {
            return Ok(text);
        }
    }
    if let Some(text) = v["content"].as_str() {
        return Ok(text.to_string());
    }
    // Ollama's native /api/chat envelope.
    if let Some(text) = v["message"]["content"].as_str() {
        return Ok(text.to_string());
    }
    Err(format!("no text in the reply: {}", first_line(raw)))
}

/// The first vector of a reply, in either shape.
///
/// `{"data":[{"embedding":[…]}]}` is the common `/v1` shape; `{"embeddings":[[…]]}` is
/// Ollama's own. Both measured on the same endpoint: the native one answers in
/// its own shape, and reading only the `/v1` one turned a working vector into a
/// parse error.
fn embedding_of(raw: &str) -> Result<Vec<f32>, String> {
    let v: Value = serde_json::from_str(raw).map_err(|e| format!("reply not readable: {e}"))?;
    let list = match v["data"][0]["embedding"].as_array() {
        Some(list) => list,
        None => v["embeddings"][0]
            .as_array()
            .ok_or_else(|| format!("no embedding in the reply: {}", first_line(raw)))?,
    };
    let mut out = Vec::with_capacity(list.len());
    for x in list {
        out.push(x.as_f64().unwrap_or(0.0) as f32);
    }
    if out.is_empty() {
        return Err("empty embedding".into());
    }
    Ok(out)
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").chars().take(160).collect()
}

// ---------------------------------------------------------------- text set

/// What a window says, as a set: normalised lines, no boxes.
///
/// The postcondition for a pixel press. A byte comparison of two captures cannot
/// serve — measured on this window, two shots with no click between them differ
/// (772,683 against 771,277 bytes) because something animates. Text does not: the
/// same window yields the same lines, and a real change changes the words.
///
/// A *set*, so the order and the position are gone deliberately: a list that
/// scrolls by twenty pixels is the same interface, and calling that a change
/// would make every click look effective. Duplicates collapse for the same
/// reason — two rows that both say "Save" are one word for this comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextSet {
    /// Sorted and deduplicated, so no ordering can leak into a comparison.
    pub lines: Vec<String>,
}

impl TextSet {
    /// The set of lines, normalised and without boxes.
    ///
    /// The same floor `ocr_nodes` applies. Both sides of a comparison go through
    /// here, so a line the recogniser was unsure about cannot rank on one pass
    /// and read as a change on the next, where it guessed differently.
    pub fn of(lines: &[TextLine]) -> TextSet {
        let mut out: Vec<String> = usable_lines(lines)
            .iter()
            .map(|line| normalise(&line.text))
            .filter(|line| !line.is_empty())
            .collect();
        out.sort_unstable();
        out.dedup();
        TextSet { lines: out }
    }

    /// The same, restricted to the lines whose centre lies inside `region`.
    ///
    /// For the cheap variant of a second look: only a crop is read afterwards, so
    /// only the lines that crop could show may be compared with it.
    pub fn within(lines: &[TextLine], region: Rect) -> TextSet {
        let inside: Vec<TextLine> = lines
            .iter()
            .filter(|line| {
                let c = line.rect.center();
                c.x >= region.x
                    && c.y >= region.y
                    && c.x <= region.x + region.w
                    && c.y <= region.y + region.h
            })
            .cloned()
            .collect();
        TextSet::of(&inside)
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }
}

/// Lowercase, single spaces, no edges.
///
/// Case and whitespace are the two things the recogniser is inconsistent about
/// between two passes over the same window; a click that only changed the
/// capitalisation of a label changed nothing a person would call a change.
fn normalise(line: &str) -> String {
    line.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// What one look at the window says about the step that happened between two.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    /// The set of words changed: the step took effect.
    Changed,
    /// The set is the same as before: nothing moved, or nothing OCR reads.
    Unchanged,
    /// OCR read nothing on either side. No evidence at all, not evidence of no
    /// effect.
    NoSignal,
    /// The window read afterwards is not the window the click was aimed at.
    OtherWindow,
}

impl Signal {
    pub fn tag(self) -> &'static str {
        match self {
            Signal::Changed => "changed",
            Signal::Unchanged => "unchanged",
            Signal::NoSignal => "no text to compare",
            Signal::OtherWindow => "another window",
        }
    }

    /// Does this decide the step, the way an `Expect` does for the tree?
    ///
    /// Only `Changed` does, and only in one direction: green. Text that did not
    /// move is weak evidence — a menu with no new words reads exactly like a
    /// click that did nothing — so it decides nothing and the caller says
    /// "unverified".
    pub fn decides(self) -> Option<bool> {
        match self {
            Signal::Changed => Some(true),
            Signal::Unchanged | Signal::NoSignal | Signal::OtherWindow => None,
        }
    }
}

/// The difference between two looks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// Words that appear on one side only, across the whole window.
    pub words_added: Vec<String>,
    pub words_removed: Vec<String>,
    /// Lines both looks share.
    pub shared: usize,
    pub before: usize,
    pub after: usize,
    /// The second look came from another window. Set by `compare_in`, and it
    /// outranks the counts: words from a different window say nothing about
    /// this one, however different they are.
    pub other_window: bool,
}

impl Change {
    pub fn signal(&self) -> Signal {
        if self.other_window {
            return Signal::OtherWindow;
        }
        if !self.added.is_empty() || !self.removed.is_empty() {
            return Signal::Changed;
        }
        if self.before == 0 && self.after == 0 {
            return Signal::NoSignal;
        }
        Signal::Unchanged
    }

    /// One line, for the output above the sets.
    pub fn summary(&self) -> String {
        if self.other_window {
            return "a different window answered · nothing compared".to_string();
        }
        format!(
            "{} → {} line(s) · +{} −{} · words +{} −{}",
            self.before,
            self.after,
            self.added.len(),
            self.removed.len(),
            self.words_added.len(),
            self.words_removed.len()
        )
    }
}

/// Compares two looks as sets.
pub fn compare(before: &TextSet, after: &TextSet) -> Change {
    let added: Vec<String> = after
        .lines
        .iter()
        .filter(|l| !before.lines.contains(l))
        .cloned()
        .collect();
    let removed: Vec<String> = before
        .lines
        .iter()
        .filter(|l| !after.lines.contains(l))
        .cloned()
        .collect();

    let words = |set: &TextSet| -> std::collections::BTreeSet<String> {
        set.lines
            .iter()
            .flat_map(|l| l.split(' ').map(str::to_string))
            .collect()
    };
    let w_before = words(before);
    let w_after = words(after);

    Change {
        shared: before
            .lines
            .iter()
            .filter(|l| after.lines.contains(l))
            .count(),
        words_added: w_after.difference(&w_before).cloned().collect(),
        words_removed: w_before.difference(&w_after).cloned().collect(),
        added,
        removed,
        before: before.len(),
        after: after.len(),
        other_window: false,
    }
}

/// Compares a second look with the one before the click, window and all.
///
/// The window check is not bookkeeping. `look_again` captures whatever window of
/// that process is in front now, so a click that opens a document, or a person
/// who switches windows, would otherwise hand back another window's words — a
/// set that differs from the first almost by definition, and one that would win
/// a green for a click nobody can describe. Identity outranks the counts: a
/// different window is `Signal::OtherWindow`, which decides nothing.
pub fn compare_in(before: &TextSet, before_window: &WindowRef, after: &Second) -> Change {
    let mut change = compare(before, &after.text);
    if !before_window.same_window(&after.window) {
        change.other_window = true;
    }
    change
}

/// A second look at the same window, after the click.
pub struct Second {
    pub text: TextSet,
    /// Which window gave the answer. The caller compares it with the one the
    /// click was aimed at before it trusts a single word of `text`.
    pub window: WindowRef,
    pub capture_ms: f64,
    pub ocr_ms: f64,
}

/// Looks at the window again — the whole image, or one region of it.
///
/// `region` is in image pixels. Cropping is the cheap variant: it reads a
/// fraction of the image, and it only ever sees that fraction.
pub fn look_again(pid: i32, region: Option<Rect>) -> Result<Second, String> {
    let t_capture = Instant::now();
    let cap = screen::capture(pid).map_err(|e| describe_capture(&e))?;
    let capture_ms = t_capture.elapsed().as_secs_f64() * 1000.0;

    let t_ocr = Instant::now();
    let lines = match region {
        Some(rect) => cap.text_in(rect),
        None => cap.text(),
    }
    .map_err(|e| format!("OCR: {e}"))?;
    Ok(Second {
        text: TextSet::of(&lines),
        window: cap.window.clone(),
        capture_ms,
        ocr_ms: t_ocr.elapsed().as_secs_f64() * 1000.0,
    })
}

// --------------------------------------------------------------------- look

/// Everything the pixel stages found for one window.
pub struct Look {
    pub capture: Capture,
    pub frame: Frame,
    /// Candidates from every stage that ran, in image geometry, ready to rank.
    pub nodes: Vec<Node>,
    /// Text lines OCR read.
    pub lines: usize,
    /// The lines themselves, with boxes — what a regional second look is
    /// compared against.
    pub text_lines: Vec<TextLine>,
    /// The same lines as a set, which is what the postcondition compares.
    pub text: TextSet,
    /// Nodes OCR produced after the confidence filter — the number `stage` asks
    /// about, because a line the recognizer guessed is no candidate.
    pub ocr_found: usize,
    /// Time from the call to a captured, measured image.
    pub capture_ms: f64,
    pub ocr_ms: f64,
    /// `model · kind · ms`, when a role was asked and answered.
    pub asked: Option<String>,
    /// Why a stage gave nothing, when it was asked and did not deliver.
    pub note: Option<String>,
    /// Set in `embed` mode: how sure the image comparison is.
    pub confidence: Option<Confidence>,
    /// The role that would be used, and where it comes from.
    pub role: Option<String>,
}

/// Captures the window and runs the stages that are worth running.
///
/// `ask` decides whether the vision role is asked at all: a caller that only
/// wants the cheap stage (the CLI without a role, or a goal OCR already matched)
/// pays nothing for the model.
pub fn look(pid: i32, goal: Option<&str>, ask: bool) -> Result<Look, String> {
    let t_cap = Instant::now();
    let cap = screen::capture(pid).map_err(|e| describe_capture(&e))?;
    let capture_ms = t_cap.elapsed().as_secs_f64() * 1000.0;
    let frame = Frame::from_capture(&cap);

    let t0 = Instant::now();
    let (lines, ocr_note) = match cap.text() {
        Ok(lines) => (lines, None),
        Err(e) => (Vec::new(), Some(format!("OCR: {e}"))),
    };
    let ocr_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let mut nodes = ocr_nodes(&frame, &lines);
    let ocr_found = nodes.len();
    let text_lines = usable_lines(&lines);
    let text = TextSet::of(&text_lines);

    let mut look = Look {
        frame,
        capture: cap,
        nodes: Vec::new(),
        lines: lines.len(),
        text_lines,
        text,
        ocr_found,
        capture_ms,
        ocr_ms,
        asked: None,
        note: ocr_note,
        confidence: None,
        role: None,
    };

    let known: Vec<Rect> = nodes.iter().map(|n| local_rect(&look.frame, n)).collect();

    // No role is not a failure here: OCR stands on its own, and the caller
    // decides whether a missing role is a refusal (`run --pixels`) or a note
    // (`see`).
    let (role, source) = configured();
    if ask && let Some(model) = role {
        look.role = Some(format!(
            "{}:{} · {} · {} · {source}",
            model.host_port().0,
            model.host_port().1,
            model.model,
            Kind::of(&model).tag()
        ));
        match Vision::connect(model.clone()) {
            Ok(mut vision) => {
                let t = Instant::now();
                let kind = vision.kind;
                let outcome = match kind {
                    Kind::Caption => caption_stage(&mut vision, &look, goal, &known),
                    Kind::Ground => ground_stage(&mut vision, &look, goal, &known),
                    Kind::Embed => embed_stage(&mut vision, &look, goal, &nodes),
                };
                match outcome {
                    Ok(Staged::Elements(mut model_nodes)) => {
                        look.asked = Some(asked_line(&model, kind, t));
                        nodes.append(&mut model_nodes);
                    }
                    Ok(Staged::Reranked(ordered, confidence)) => {
                        look.asked = Some(asked_line(&model, kind, t));
                        look.confidence = Some(confidence);
                        nodes = ordered;
                    }
                    Err(e) => look.note = Some(format!("{} · {}: {e}", model.model, kind.tag())),
                }
            }
            Err(e) => look.note = Some(format!("{}: {e}", model.model)),
        }
    }

    look.nodes = nodes;
    Ok(look)
}

enum Staged {
    Elements(Vec<Node>),
    Reranked(Vec<Node>, Confidence),
}

fn asked_line(model: &Model, kind: Kind, t: Instant) -> String {
    format!(
        "{} · {} · {:.0} ms",
        model.model,
        kind.tag(),
        t.elapsed().as_secs_f64() * 1000.0
    )
}

fn caption_stage(
    vision: &mut Vision,
    look: &Look,
    goal: Option<&str>,
    known: &[Rect],
) -> Result<Staged, String> {
    let png = look.capture.png().map_err(|e| e.to_string())?;
    let elements = vision.caption(&png, &look.frame, goal)?;
    Ok(Staged::Elements(model_nodes(&look.frame, &elements, known)))
}

fn ground_stage(
    vision: &mut Vision,
    look: &Look,
    goal: Option<&str>,
    _known: &[Rect],
) -> Result<Staged, String> {
    let Some(goal) = goal.filter(|g| !g.trim().is_empty()) else {
        return Err("ground mode needs a goal: it locates one element for it".into());
    };
    let png = look.capture.png().map_err(|e| e.to_string())?;
    let elements = vision.ground(&png, &look.frame, goal)?;
    // Not filtered against OCR rectangles like a caption: the box is the
    // answer to the question that was asked, and when OCR already carries the
    // same words dropping it would turn a hit into a no-op.
    Ok(Staged::Elements(model_nodes(&look.frame, &elements, &[])))
}

fn embed_stage(
    vision: &mut Vision,
    look: &Look,
    goal: Option<&str>,
    candidates: &[Node],
) -> Result<Staged, String> {
    let Some(goal) = goal.filter(|g| !g.trim().is_empty()) else {
        return Err("embed mode needs a goal: it compares a crop against one".into());
    };
    if candidates.is_empty() {
        // An embedding model proposes nothing. Without a text candidate there is
        // nothing to compare, and a guess would be a rectangle nobody measured.
        return Err("no OCR candidate to compare — an embedding model proposes no geometry".into());
    }
    // Which crops are worth a forward pass: the ones whose text already sits
    // near the goal, at most `MAX_CROPS`. Without a text hit the first lines of
    // the window are compared, which is a position, not a reason — the margin
    // then decides, and it will usually refuse.
    let by_text = crate::plan::rank(candidates, goal);
    let ordered_by_text: Vec<Node> = if by_text.is_empty() {
        candidates.iter().take(MAX_CROPS).cloned().collect()
    } else {
        by_text
            .iter()
            .take(MAX_CROPS)
            .map(|c| c.node.clone())
            .collect()
    };
    let (ordered, confidence, _) = vision.rerank(&look.capture, &ordered_by_text, goal)?;
    Ok(Staged::Reranked(ordered, confidence))
}

/// A node's bounds, back in image pixels relative to the window.
fn local_rect(frame: &Frame, node: &Node) -> Rect {
    Rect::new(
        node.bounds.x - frame.origin.x * frame.ratio,
        node.bounds.y - frame.origin.y * frame.ratio,
        node.bounds.w,
        node.bounds.h,
    )
}

/// How a failed capture is reported, and what a person can do about it.
///
/// The permission case is not a message among messages: it is the one state
/// where nothing was captured, nothing was looked at, and the right next step is
/// a system dialog.
pub fn describe_capture(e: &rustdive_core::SourceError) -> String {
    match e {
        rustdive_core::SourceError::PermissionDenied(what) => format!(
            "{what} is missing. Grant it with `rustdive trust --ask`, then start this \
             command again — a permission that was just granted only reaches a new process."
        ),
        other => format!("no capture: {other}"),
    }
}

/// What a `--pixels` run can do with the stages that are available.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// OCR text alone: exact rectangles, no model.
    Ocr,
    /// OCR first, then the role for what has no text.
    OcrAndRole,
    /// No OCR text and no role: there is no pixel path.
    None,
}

/// Decides which stages `--pixels` is worth running.
///
/// `ocr_found` is the number of nodes OCR produced, not the number of lines it
/// saw: a line the recognizer was unsure about is no candidate.
pub fn stage(ocr_found: usize, role: Option<&Model>) -> Stage {
    match (ocr_found > 0, role) {
        (true, Some(_)) => Stage::OcrAndRole,
        (true, None) => Stage::Ocr,
        (false, Some(_)) => Stage::OcrAndRole,
        (false, None) => Stage::None,
    }
}

/// The line that configures a vision role — printed where a pixel press is
/// refused, because a refusal without the next step is a dead end.
pub const CONFIG_LINE: &str = "rustdive config set --role vision --url HOST:PORT --model NAME \
                               --kind ground|embed|caption (default ground)";

// ---------------------------------------------------------------------- cli

/// `rustdive see --pid P [--json] [--save FILE] [--goal TEXT]`
///
/// One JSON object per line on stdout, the human summary on stderr — the same
/// split as `dump`, so `see | jq` works and the numbers still reach a person.
/// `--json` prints a single object with the capture's measurements instead and
/// keeps stderr quiet.
pub fn cmd(args: &[String]) -> bool {
    let pid = flag(args, "--pid").and_then(|v| v.parse::<i32>().ok());
    let json_out = args.iter().any(|a| a == "--json");
    let save = flag(args, "--save");
    let goal = flag(args, "--goal");
    let no_model = args.iter().any(|a| a == "--no-model");

    let Some(pid) = pid else {
        eprintln!("Usage: rustdive see --pid N [--json] [--save FILE] [--goal TEXT] [--no-model]");
        return false;
    };

    let ask = !no_model;
    let look = match look(pid, goal.as_deref(), ask) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            return false;
        }
    };

    if let Some(path) = &save {
        match look.capture.png() {
            Ok(png) => {
                if let Err(e) = std::fs::write(path, &png) {
                    eprintln!("Could not write {path}: {e}");
                    return false;
                }
                eprintln!("Saved    {path} · {} bytes", png.len());
            }
            Err(e) => {
                eprintln!("PNG failed: {e}");
                return false;
            }
        }
    }

    if json_out {
        let doc = json!({
            "pid": pid,
            "window": look.capture.window.id,
            "title": look.capture.window.title,
            "pixels": [look.frame.pixels.0, look.frame.pixels.1],
            "points": [
                look.capture.window.size.0,
                look.capture.window.size.1
            ],
            "ratio": look.frame.ratio,
            "origin": [look.capture.window.origin.x, look.capture.window.origin.y],
            "lines": look.lines,
            "ocr_elements": look.ocr_found,
            "capture_ms": look.capture_ms,
            "ocr_ms": look.ocr_ms,
            "role": look.role,
            "asked": look.asked,
            "note": look.note,
            "elements": look.nodes.len(),
        });
        match serde_json::to_string(&doc) {
            Ok(line) => println!("{line}"),
            Err(e) => {
                eprintln!("Could not serialize: {e}");
                return false;
            }
        }
        return true;
    }

    eprintln!(
        "Window   {} · {:.0}x{:.0} pt · {}x{} px · {:.2}x",
        if look.capture.window.title.is_empty() {
            format!("pid {pid} · window {}", look.capture.window.id)
        } else {
            look.capture.window.title.clone()
        },
        look.capture.window.size.0,
        look.capture.window.size.1,
        look.frame.pixels.0,
        look.frame.pixels.1,
        look.frame.ratio
    );
    eprintln!("Capture  {:.1} ms · window list and image", look.capture_ms);
    eprintln!(
        "OCR      {} lines in {:.1} ms{}",
        look.lines,
        look.ocr_ms,
        if look.nodes.is_empty() {
            " · nothing recognized"
        } else {
            ""
        }
    );
    match (&look.role, &look.asked) {
        (Some(role), Some(asked)) => eprintln!("Vision   {role} · {asked}"),
        (Some(role), None) => eprintln!("Vision   {role} · not asked"),
        (None, _) => eprintln!("Vision   not configured · {CONFIG_LINE}"),
    }
    if let Some(note) = &look.note {
        eprintln!("Note     {note}");
    }
    if let Some(conf) = look.confidence {
        eprintln!(
            "Image    best {:.3} · margin {:.3} · {}",
            conf.best,
            conf.margin,
            if conf.confident {
                "confident"
            } else {
                "not enough to act"
            }
        );
    }

    if look.nodes.is_empty() {
        eprintln!("Nothing  no element from any stage — no pixel path on this window");
        return false;
    }

    for node in &look.nodes {
        match serde_json::to_string(node) {
            Ok(line) => println!("{line}"),
            Err(e) => {
                eprintln!("Could not serialize: {e}");
                return false;
            }
        }
    }
    true
}

fn flag(args: &[String], name: &str) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == name {
            return it.next().cloned();
        }
        if let Some(rest) = a.strip_prefix(&format!("{name}=")) {
            return Some(rest.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 4648, section 10: the test vectors every encoder has to pass.
    #[test]
    fn base64_matches_the_rfc_vectors() {
        assert_eq!(base64::encode(b""), "");
        assert_eq!(base64::encode(b"f"), "Zg==");
        assert_eq!(base64::encode(b"fo"), "Zm8=");
        assert_eq!(base64::encode(b"foo"), "Zm9v");
        assert_eq!(base64::encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64::encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64::encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn base64_encodes_a_png_header_the_way_a_decoder_expects() {
        // 89 50 4E 47 0D 0A 1A 0A, the signature every PNG starts with.
        let sig = [0x89u8, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        let encoded = base64::encode(&sig);
        assert_eq!(encoded, "iVBORw0KGgo=");
        // Every character is in the alphabet or is padding; a data URI with a
        // space or a newline in it is a broken request.
        assert!(
            encoded
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+/=".contains(c))
        );
    }

    #[test]
    fn base64_grows_by_a_third_and_never_loses_a_byte() {
        for len in 0..64usize {
            let data: Vec<u8> = (0..len).map(|i| (i * 7 % 256) as u8).collect();
            let encoded = base64::encode(&data);
            assert_eq!(encoded.len(), len.div_ceil(3) * 4, "len {len}");
            assert_eq!(encoded.matches('=').count(), (3 - len % 3) % 3);
        }
    }

    fn frame() -> Frame {
        Frame {
            pixels: (1600, 1200),
            ratio: 2.0,
            origin: Point::new(100.0, 50.0),
        }
    }

    #[test]
    fn ground_kind_is_recognised_and_carries_its_tag() {
        let mut m = Model {
            kind: "ground".into(),
            ..Default::default()
        };
        assert_eq!(Kind::of(&m), Kind::Ground);
        assert_eq!(Kind::Ground.tag(), "ground");
        m.kind = "grounding".into();
        assert_eq!(Kind::of(&m), Kind::Ground);
        m.kind.clear();
        assert_eq!(Kind::of(&m), Kind::Ground, "empty kind defaults to ground");
        m.kind = "caption".into();
        assert_eq!(Kind::of(&m), Kind::Caption);
    }

    #[test]
    fn an_explicit_caption_role_wins_and_grounding_never_captions() {
        let caption = Model {
            url: "127.0.0.1:11434".into(),
            model: "qwen3.5:4b".into(),
            enabled: true,
            ..Model::default()
        };
        let ground = Model {
            url: "127.0.0.1:11434".into(),
            model: "holo".into(),
            kind: "ground".into(),
            enabled: true,
            ..Model::default()
        };
        let picked = caption_role(Some(caption.clone()), Some(ground.clone())).expect("caption");
        assert_eq!(picked.kind, "caption");
        assert_eq!(picked.model, "qwen3.5:4b");
        assert!(
            caption_role(None, Some(ground)).is_none(),
            "a grounding vision role must not answer scene captions"
        );
        let legacy = Model {
            kind: "caption".into(),
            ..caption
        };
        assert!(caption_role(None, Some(legacy)).is_some());
    }

    #[test]
    fn a_grounded_coordinate_becomes_a_box_around_that_point() {
        let f = Frame {
            pixels: (880, 904),
            ratio: 2.0,
            origin: Point::new(240.0, 330.0),
        };
        let raw = concat!(
            r#"{"choices":[{"message":{"content":"","tool_calls":[{"type":"function","#,
            r#""function":{"name":"computer_use","arguments":"#,
            r#""{\"action\":\"left_click\",\"coordinate\":[105,826]}"}}]}}]}"#
        );
        let els = parse_ground(raw, &f, "Add").expect("parsed");
        assert_eq!(els.len(), 1);
        let c = els[0].rect.center();
        assert!((c.x - 105.0 / 1000.0 * 880.0).abs() < 0.01, "{c:?}");
        assert!((c.y - 826.0 / 1000.0 * 904.0).abs() < 0.01, "{c:?}");
        assert_eq!(els[0].label, "Add");
    }

    #[test]
    fn ground_reads_object_arguments_and_content_json_and_refuses_prose() {
        let f = frame();
        let object_args = concat!(
            r#"{"choices":[{"message":{"tool_calls":[{"function":"#,
            r#"{"arguments":{"coordinate":[500,500]}}}]}}]}"#
        );
        assert!(parse_ground(object_args, &f, "x").is_ok());
        let content_json = concat!(
            r#"{"choices":[{"message":{"content":"#,
            r#""{\"action\":\"left_click\",\"coordinate\":[500,500]}"}}]}"#
        );
        assert!(parse_ground(content_json, &f, "x").is_ok());
        let prose = r#"{"choices":[{"message":{"content":"Click the Add button."}}]}"#;
        assert!(parse_ground(prose, &f, "x").is_err());
    }

    #[test]
    fn ground_reads_the_clean_xy_answer_and_tolerates_broken_pairs() {
        let f = frame();
        let clean = concat!(
            r#"{"choices":[{"message":{"content":"#,
            r#""{\"action\":\"left_click\",\"x\":108,\"y\":828}"}}]}"#
        );
        let els = parse_ground(clean, &f, "Add").expect("xy");
        assert_eq!(els[0].label, "Add");
        let split = concat!(
            r#"{"choices":[{"message":{"content":"#,
            r#""{\"action\":\"left_click\",\"coordinate\":104,\"y\":828}"}}]}"#
        );
        assert!(parse_ground(split, &f, "Add").is_ok());
        let malformed = concat!(
            r#"{"choices":[{"message":{"content":"#,
            r#""{\"action\":\"left_click\",\"coordinate\":106, 825}"}}]}"#
        );
        let els = parse_ground(malformed, &f, "Add").expect("malformed pair");
        let c = els[0].rect.center();
        assert!(
            (c.x - 106.0 / 1000.0 * f.pixels.0 as f64).abs() < 0.01,
            "{c:?}"
        );
    }

    #[test]
    fn image_pixels_become_physical_pixels_with_the_window_origin() {
        let f = frame();
        // The window starts at 100,50 pt, which is 200,100 px at 2x. A rect
        // 10,10 px inside the image therefore sits at 210,110 px on the screen —
        // the offset is in pixels, the origin is in points.
        let r = f.to_pixels(Rect::new(10.0, 10.0, 20.0, 20.0));
        assert_eq!(r, Rect::new(210.0, 110.0, 20.0, 20.0));
        // And back to points for the click: the centre of that rectangle.
        let centre = f.to_points(r.center());
        assert_eq!(centre, Point::new(110.0, 60.0));
    }

    #[test]
    fn the_id_is_stable_for_the_same_element_and_different_for_another() {
        let a = id_of("button", "Save", Rect::new(10.0, 20.0, 80.0, 24.0));
        let b = id_of("button", "Save", Rect::new(10.0, 20.0, 80.0, 24.0));
        assert_eq!(a, b, "the same element has to keep its id");
        // Sub-pixel noise from a model is not a different element.
        let jitter = id_of("button", "Save", Rect::new(10.4, 20.3, 80.0, 24.0));
        assert_eq!(a, jitter);
        // Another label, another role, another place: three other elements.
        assert_ne!(
            a,
            id_of("button", "Cancel", Rect::new(10.0, 20.0, 80.0, 24.0))
        );
        assert_ne!(a, id_of("link", "Save", Rect::new(10.0, 20.0, 80.0, 24.0)));
        assert_ne!(
            a,
            id_of("button", "Save", Rect::new(10.0, 60.0, 80.0, 24.0))
        );
        // And it is not a tree id: the tag separates the two spaces.
        let tree = NodeId::derive("com.example", "win", "button", "Save", &[0]);
        assert_ne!(a, tree);
    }

    #[test]
    fn roles_are_mapped_onto_the_gates_vocabulary() {
        assert_eq!(ax_role("button"), "AXButton");
        assert_eq!(ax_role("Menu item"), "AXMenuItem");
        assert_eq!(ax_role("text_field"), "AXTextField");
        assert_eq!(ax_role("search input"), "AXTextField");
        assert_eq!(ax_role("icon"), "AXImage");
        assert_eq!(ax_role("text"), "AXStaticText");
        // Unknown stays unknown: the gate asks instead of trusting a guess.
        assert_eq!(ax_role("gizmo"), "AXUnknown");
        assert_eq!(ax_role(""), "AXUnknown");
    }

    #[test]
    fn ocr_lines_become_clickable_nodes() {
        let f = frame();
        let lines = vec![
            TextLine {
                text: "Cancel".into(),
                confidence: 0.98,
                rect: Rect::new(400.0, 300.0, 120.0, 30.0),
            },
            // Below half confidence the recognizer is guessing.
            TextLine {
                text: "Carncil".into(),
                confidence: 0.3,
                rect: Rect::new(400.0, 340.0, 120.0, 30.0),
            },
        ];
        let nodes = ocr_nodes(&f, &lines);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].label, "Cancel");
        assert_eq!(nodes[0].role, "AXStaticText");
        assert!(
            nodes[0].is_target(),
            "a label without an action is no target"
        );
        // 400,300 in the image, plus the window origin 100,50 pt = 200,100 px.
        assert_eq!(nodes[0].bounds, Rect::new(600.0, 400.0, 120.0, 30.0));
    }

    #[test]
    fn a_model_box_over_text_ocr_already_read_is_dropped() {
        let f = frame();
        let known = [Rect::new(400.0, 300.0, 120.0, 30.0)];
        let elements = vec![
            // Same place, a model's own spelling: dropped, the OCR label wins.
            Element {
                role: "button".into(),
                label: "Cancel".into(),
                rect: Rect::new(402.0, 301.0, 118.0, 29.0),
            },
            // Somewhere else: an element OCR could not read, kept.
            Element {
                role: "image".into(),
                label: "gear".into(),
                rect: Rect::new(900.0, 100.0, 40.0, 40.0),
            },
        ];
        let nodes = model_nodes(&f, &elements, &known);
        assert_eq!(nodes.len(), 1, "{nodes:?}");
        assert_eq!(nodes[0].label, "gear");
        assert_eq!(nodes[0].role, "AXImage");
    }

    #[test]
    fn an_element_list_is_read_out_of_a_chatty_answer() {
        let raw = "Sure! Here are the elements:\n```json\n[\
                   {\"role\": \"button\", \"label\": \"Save\", \"x\": 10, \"y\": 20, \"w\": 80, \"h\": 24},\
                   {\"role\": \"button\", \"label\": \"Cancel\", \"x\": 100, \"y\": 20, \"w\": 80, \"h\": 24}\
                   ]\n```\nLet me know if you need more.";
        let elements = parse_elements(raw, (1600, 1200)).expect("parsed");
        assert_eq!(elements.len(), 2);
        assert_eq!(elements[1].label, "Cancel");
        assert_eq!(elements[0].rect, Rect::new(10.0, 20.0, 80.0, 24.0));
    }

    #[test]
    fn other_key_spellings_are_the_same_intent() {
        // left/top/width/height with numbers as strings.
        let raw =
            r#"[{"type":"link","text":"Docs","left":"5","top":"6","width":"70","height":"20"}]"#;
        let e = parse_elements(raw, (1600, 1200)).expect("parsed");
        assert_eq!(e[0].rect, Rect::new(5.0, 6.0, 70.0, 20.0));
        assert_eq!(e[0].role, "link");

        // A nested box.
        let raw = r#"[{"role":"checkbox","label":"Remember me","bbox":[8,9,10,11]}]"#;
        let e = parse_elements(raw, (1600, 1200)).expect("parsed");
        assert_eq!(e[0].rect, Rect::new(8.0, 9.0, 10.0, 11.0));
    }

    #[test]
    fn a_truncated_array_keeps_the_elements_it_holds() {
        let raw = r#"[{"role":"button","label":"Save","x":10,"y":20,"w":80,"h":24},
                      {"role":"button","label":"Cancel","x":100,"y":20,"w":"#;
        let e = parse_elements(raw, (1600, 1200)).expect("parsed");
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].label, "Save");
    }

    #[test]
    fn a_rectangle_outside_the_image_is_no_element() {
        // A hallucinated box at 9000,9000 would become a click on another
        // display, or on nothing.
        let raw = r#"[{"role":"button","label":"Ghost","x":9000,"y":9000,"w":80,"h":24}]"#;
        assert!(parse_elements(raw, (1600, 1200)).is_err());
        // Half outside is outside.
        let raw = r#"[{"role":"button","label":"Edge","x":1590,"y":10,"w":80,"h":24}]"#;
        assert!(parse_elements(raw, (1600, 1200)).is_err());
        // Zero size is no target.
        let raw = r#"[{"role":"button","label":"Flat","x":10,"y":10,"w":0,"h":0}]"#;
        assert!(parse_elements(raw, (1600, 1200)).is_err());
    }

    #[test]
    fn an_answer_without_an_array_is_an_error_not_an_element() {
        assert!(parse_elements("I cannot see a window here.", (100, 100)).is_err());
        assert!(parse_elements("[]", (100, 100)).is_err());
        assert!(parse_elements(r#"[{"x": 1}]"#, (100, 100)).is_err());
    }

    #[test]
    fn the_caption_request_turns_reasoning_off_for_both_server_families() {
        // Same pair as the chat request: a local qwen3-vl running through
        // Ollama leaves `content` empty unless reasoning_effort is "none".
        let f = frame();
        let body: serde_json::Value =
            serde_json::from_str(&caption_body("qwen3-vl:2b", &f, b"png", Some("Save")))
                .expect("json");
        assert_eq!(body["reasoning_effort"], "none");
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
        assert_eq!(body["messages"][0]["role"], "system");
        let parts = &body["messages"][1]["content"];
        assert!(
            parts[1]["image_url"]["url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
    }

    #[test]
    fn the_stage_decision_names_the_refusal_instead_of_guessing() {
        // No OCR text and no role: there is no pixel path, and the caller has to
        // say so with the config line.
        assert_eq!(stage(0, None), Stage::None);
        // Text alone is a path on its own: it needs no endpoint.
        assert_eq!(stage(3, None), Stage::Ocr);
        // A role can propose geometry OCR did not find.
        assert_eq!(stage(0, Some(&model())), Stage::OcrAndRole);
        assert_eq!(stage(12, Some(&model())), Stage::OcrAndRole);
    }

    fn model() -> Model {
        Model {
            url: "127.0.0.1:11434".into(),
            model: "qwen2.5vl:3b".into(),
            api_key: None,
            enabled: true,
            kind: "caption".into(),
            provider: String::new(),
        }
    }

    #[test]
    fn a_pixel_press_is_decided_by_the_same_ranker_as_the_tree() {
        // Two stub candidates, as a caption or OCR stage would deliver them.
        let f = frame();
        let elements = vec![
            Element {
                role: "button".into(),
                label: "Save".into(),
                rect: Rect::new(900.0, 40.0, 90.0, 30.0),
            },
            Element {
                role: "button".into(),
                label: "Cancel".into(),
                rect: Rect::new(1000.0, 40.0, 90.0, 30.0),
            },
        ];
        let nodes = model_nodes(&f, &elements, &[]);
        assert_eq!(nodes.len(), 2);

        // The tree's ranker and gate, unchanged, over the pixel nodes.
        let choice = crate::task::resolve(&nodes, "cancel", false).expect("found");
        assert_eq!(choice.node.label, "Cancel");
        assert_eq!(choice.decision, rustdive_core::Decision::Ask);
        // A click on that node lands in its rectangle: the centre is what the
        // pixel path presses.
        let centre = f.to_points(choice.node.bounds.center());
        assert_eq!(centre, Point::new(622.5, 77.5));
        let expected = f.to_pixels(Rect::new(1000.0, 40.0, 90.0, 30.0)).center();
        assert_eq!(centre, f.to_points(expected));

        // A goal that names nothing on this screen is no candidate at all.
        assert!(crate::task::resolve(&nodes, "print", false).is_err());
    }

    #[test]
    fn a_missing_permission_is_reported_with_the_way_to_grant_it() {
        let denied = rustdive_core::SourceError::PermissionDenied("Screen Recording");
        let text = describe_capture(&denied);
        assert!(text.contains("Screen Recording"), "{text}");
        assert!(text.contains("rustdive trust --ask"), "{text}");
        // Everything else is a message, not a permission problem.
        let other = rustdive_core::SourceError::Os("no window".into());
        assert!(describe_capture(&other).starts_with("no capture:"));
    }

    // ---- The text postcondition
    //
    // The window's words, before and after a pixel click. The helper builds the
    // lines the recogniser would return, with boxes that the comparison must not
    // see: only text survives into a `TextSet`.
    fn line(text: &str, x: f64) -> TextLine {
        TextLine {
            text: text.to_string(),
            confidence: 0.9,
            rect: Rect::new(x, 40.0, 120.0, 18.0),
        }
    }

    fn set(lines: &[&str]) -> TextSet {
        let lines: Vec<_> = lines
            .iter()
            .enumerate()
            .map(|(i, l)| line(l, i as f64 * 10.0))
            .collect();
        TextSet::of(&lines)
    }

    #[test]
    fn two_identical_looks_decide_nothing() {
        let before = set(&["Projekte", "RustDive parity gap roadmap", "Datei"]);
        let change = compare(
            &before,
            &set(&["Projekte", "RustDive parity gap roadmap", "Datei"]),
        );
        assert_eq!(change.signal(), Signal::Unchanged);
        // A set that did not move is the absence of a signal, not evidence that
        // nothing happened, so it may not decide the step either way.
        assert_eq!(change.signal().decides(), None);
        assert_eq!(change.shared, 3);
        assert_eq!((change.before, change.after), (3, 3));
        assert!(change.summary().contains("+0 −0"), "{}", change.summary());
    }

    #[test]
    fn a_line_that_appeared_is_a_change() {
        let before = set(&["Datei", "Bearbeiten"]);
        let after = set(&["Datei", "Bearbeiten", "Einstellungen …"]);
        let change = compare(&before, &after);
        assert_eq!(change.signal(), Signal::Changed);
        assert_eq!(change.signal().decides(), Some(true));
        assert_eq!(change.added, vec!["einstellungen …".to_string()]);
        assert!(change.removed.is_empty());
        assert_eq!(
            change.words_added,
            vec!["einstellungen".to_string(), "…".to_string()]
        );
    }

    #[test]
    fn a_line_that_left_is_a_change() {
        // A dialog closing is a step too: what it said is gone.
        let before = set(&["Datei", "Einstellungen …"]);
        let after = set(&["Datei"]);
        let change = compare(&before, &after);
        assert_eq!(change.signal(), Signal::Changed);
        assert_eq!(change.removed, vec!["einstellungen …".to_string()]);
        assert_eq!(
            change.words_removed,
            vec!["einstellungen".to_string(), "…".to_string()]
        );
    }

    #[test]
    fn a_reorder_with_equal_words_is_not_a_change() {
        // Same words, read in another order and at other places: OCR re-reads a
        // window it already read, and a scroll must not pass for a click landing.
        let before = TextSet::of(&[line("Projekte", 10.0), line("Datei", 300.0)]);
        let after = TextSet::of(&[line("Datei", 10.0), line("Projekte", 300.0)]);
        assert_eq!(before, after);
        assert_eq!(compare(&before, &after).signal(), Signal::Unchanged);
    }

    #[test]
    fn a_case_only_change_is_not_a_change() {
        // The recogniser is inconsistent about case between two passes over the
        // same pixels; a person would not call that a change.
        let before = set(&["Projekte"]);
        let after = set(&["projekte"]);
        assert_eq!(compare(&before, &after).signal(), Signal::Unchanged);
        // Nor is a run of spaces, which the recogniser splits differently.
        let spaced = TextSet::of(&[line("RustDive   parity", 10.0)]);
        assert_eq!(
            compare(&set(&["RustDive parity"]), &spaced).signal(),
            Signal::Unchanged
        );
    }

    #[test]
    fn duplicates_collapse_so_one_label_cannot_claim_two_lines() {
        let before = TextSet::of(&[line("Save", 10.0)]);
        let after = TextSet::of(&[line("Save", 10.0), line("Save", 400.0)]);
        assert_eq!(before, after);
        assert_eq!(compare(&before, &after).signal(), Signal::Unchanged);
    }

    #[test]
    fn a_window_with_no_text_on_either_side_is_no_signal() {
        // Nothing was read, so nothing can be compared. This must never read as
        // green: an empty set is not evidence that the click worked.
        let empty = TextSet::default();
        let change = compare(&empty, &empty);
        assert_eq!(change.signal(), Signal::NoSignal);
        assert_eq!(change.signal().decides(), None);
        assert_eq!(change.summary(), "0 → 0 line(s) · +0 −0 · words +0 −0");
        // Empty on one side only is a real change, not a missing signal: a window
        // that suddenly says something did something.
        assert_eq!(compare(&empty, &set(&["Datei"])).signal(), Signal::Changed);
    }

    #[test]
    fn a_line_below_the_confidence_floor_cannot_read_as_a_change() {
        // The recogniser guesses at low confidence, and it guesses differently
        // every pass. If a guess entered the set, every other click would look
        // like it worked.
        let mut guess = line("◊°≈", 20.0);
        guess.confidence = 0.3;
        let before = TextSet::of(&[line("Datei", 10.0)]);
        let after = TextSet::of(&[line("Datei", 10.0), guess]);
        assert_eq!(before, after);
        assert_eq!(compare(&before, &after).signal(), Signal::Unchanged);
    }

    #[test]
    fn a_second_look_can_be_restricted_to_a_crop() {
        // The cheaper variant: only the lines a crop could show may be compared.
        let lines = [
            line("Datei", 10.0),
            line("Bearbeiten", 100.0),
            line("unten links", 20.0),
        ];
        let mut lines = lines;
        lines[2].rect = Rect::new(20.0, 900.0, 120.0, 18.0);
        let top = Rect::new(0.0, 0.0, 700.0, 200.0);
        let set = TextSet::within(&lines, top);
        assert_eq!(
            set.lines,
            vec!["bearbeiten".to_string(), "datei".to_string()]
        );
        // A line whose centre is outside the crop is not in it, and a line on the
        // edge is decided by its centre, not its corner.
        assert!(TextSet::within(&lines, Rect::new(900.0, 900.0, 100.0, 100.0)).is_empty());
    }

    fn second(window: WindowRef, lines: &[&str]) -> Second {
        Second {
            text: set(lines),
            window,
            capture_ms: 0.0,
            ocr_ms: 0.0,
        }
    }

    fn window(id: u32, pid: i32) -> WindowRef {
        WindowRef {
            pid,
            id,
            title: "fixture".into(),
            origin: Point { x: 0.0, y: 0.0 },
            size: (900.0, 600.0),
        }
    }

    #[test]
    fn a_green_cannot_come_from_another_windows_words() {
        let before = set(&["datei", "bearbeiten"]);
        let same = window(7, 42);

        // The same window, one line more: the step landed.
        let after = second(window(7, 42), &["datei", "bearbeiten", "einstellungen …"]);
        let change = compare_in(&before, &same, &after);
        assert_eq!(change.signal(), Signal::Changed);
        assert!(!change.other_window);

        // A click that opened a document: another window, whose words differ by
        // definition. Without the identity check this reads as a change — the
        // one green this channel must never produce.
        let opened = second(window(99, 42), &["bericht.txt", "seite 1 von 4"]);
        let change = compare_in(&before, &same, &opened);
        assert_eq!(change.signal(), Signal::OtherWindow);
        assert_eq!(change.signal().decides(), None);
        assert!(change.added.len() == 2, "{change:?}");
        assert_eq!(
            change.summary(),
            "a different window answered · nothing compared"
        );

        // A person switching to another app's window under the same process is
        // the same case, and so is a window that only moved: identity is the id,
        // not the rectangle, so a moved window is still comparable.
        let mut moved = window(7, 42);
        moved.origin = Point { x: 300.0, y: 200.0 };
        let change = compare_in(&before, &window(7, 42), &second(moved, &["datei"]));
        assert_eq!(change.signal(), Signal::Changed);
    }

    #[test]
    fn only_a_change_promotes_a_pixel_press_to_green() {
        // The verdict, as `run` computes it: an observation decides, and the text
        // channel can only ever say yes.
        assert_eq!(Signal::Changed.decides(), Some(true));
        assert_eq!(Signal::Unchanged.decides(), None);
        assert_eq!(Signal::NoSignal.decides(), None);
        assert_eq!(Signal::Unchanged.tag(), "unchanged");
        assert_eq!(Signal::NoSignal.tag(), "no text to compare");
        // A different window is not evidence either, however different its
        // words are.
        assert_eq!(Signal::OtherWindow.tag(), "another window");
        assert_eq!(Signal::OtherWindow.decides(), None);
    }

    /// Not a test: the cost ledger for a second look, and the live output of an
    /// unchanged one. Run it with a window on screen:
    ///
    /// ```text
    /// PROBE_PID=679 PROBE_RUNS=5 cargo test -p rustdive probe_pixel_costs \
    ///     -- --ignored --nocapture
    /// ```
    ///
    /// It posts no click — it reads the same window twice, which is exactly what
    /// a pixel press does around its press. The numbers in
    /// `docs/measurements/pixels.md` come from here, so they can be re-taken on
    /// another machine instead of trusted.
    #[test]
    #[ignore]
    fn probe_pixel_costs() {
        let Ok(pid) = std::env::var("PROBE_PID")
            .unwrap_or_default()
            .parse::<i32>()
        else {
            eprintln!("Set PROBE_PID to a process with a window on screen.");
            return;
        };
        let runs: usize = std::env::var("PROBE_RUNS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(5);
        let Ok(cap) = screen::capture(pid) else {
            eprintln!("pid {pid} has no window to capture right now");
            return;
        };
        let (w, h) = (cap.window.size.0, cap.window.size.1);
        eprintln!(
            "window {} · {w:.0}x{h:.0} pt · {:?} px · {}",
            cap.window.id, cap.pixels, cap.window.title
        );
        drop(cap);

        let centre = |cw: f64, ch: f64| {
            let (cw, ch) = (cw.min(w), ch.min(h));
            Rect::new(w / 2.0 - cw / 2.0, h / 2.0 - ch / 2.0, cw, ch)
        };
        for (label, rect) in [
            ("full", None),
            ("three quarters", Some(centre(w * 0.75, h * 0.6))),
            ("400x300 centre", Some(centre(400.0, 300.0))),
            ("top strip, 200 pt", Some(Rect::new(0.0, 0.0, w, 200.0))),
        ] {
            let (mut caps, mut ocrs) = (Vec::new(), Vec::new());
            let mut lines = 0;
            for _ in 0..runs {
                let t = std::time::Instant::now();
                let Ok(c) = screen::capture(pid) else {
                    eprintln!("pid {pid} stopped answering mid-run");
                    return;
                };
                caps.push(t.elapsed().as_secs_f64() * 1000.0);
                let t = std::time::Instant::now();
                let text = match rect {
                    None => c.text(),
                    Some(r) => c.text_in(r),
                };
                let Ok(text) = text else { return };
                ocrs.push(t.elapsed().as_secs_f64() * 1000.0);
                lines = usable_lines(&text).len();
            }
            caps.sort_by(f64::total_cmp);
            ocrs.sort_by(f64::total_cmp);
            let (c, o) = (caps[runs / 2], ocrs[runs / 2]);
            eprintln!(
                "{label:18} capture {c:6.1} · ocr {o:6.1} · total {:6.1} ms · {lines} lines",
                c + o
            );
        }

        // And the output a person sees when the step changed nothing: the exact
        // strings `run` prints, from two real reads.
        let first = look_again(pid, None);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let second = look_again(pid, None);
        if let (Ok(a), Ok(b)) = (first, second) {
            let change = compare(&a.text, &b.text);
            eprintln!(
                "Text     {:.0} ms · {}",
                b.capture_ms + b.ocr_ms,
                change.summary()
            );
            eprintln!("{}", crate::run::text_sets(&a.text, &b.text, 12));
        }
    }

    #[test]
    fn a_reply_without_an_embedding_is_an_error() {
        // The common `/v1` shape and Ollama's own.
        assert_eq!(
            embedding_of(r#"{"data":[{"embedding":[0.1,-0.2]}]}"#),
            Ok(vec![0.1, -0.2])
        );
        assert_eq!(
            embedding_of(r#"{"embeddings":[[0.1,-0.2]]}"#),
            Ok(vec![0.1, -0.2])
        );
        assert!(embedding_of(r#"{"data":[]}"#).is_err());
        assert!(embedding_of(r#"{"data":[{"embedding":[]}]}"#).is_err());
        assert!(embedding_of("no json at all").is_err());
    }
}
