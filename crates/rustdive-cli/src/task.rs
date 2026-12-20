//! The smallest chain: several steps, each with its own postcondition.
//!
//! One act plus one check is a demo. Three acts with one postcondition
//! each are a tool — for the first time a decision depends on the
//! previous one.
//!
//! What deliberately does not happen here:
//!
//! * **No state between steps except the number.** Node IDs
//!   are derived from (bundle, window, role, label, path) and do not
//!   survive an action: a dialog opens, a menu closes,
//!   and the same number then points at something else or at nothing.
//!   Every step therefore reads the tree fresh. That costs around 4 ms and
//!   is the only variant that does not eventually click on a dead node.
//! * **No replan and no retry.** After the first red step it is
//!   over, even if the next one would be harmless. A tool that continues
//!   after a failure turns one wrong click into three.
//! * **No concurrency.** The steps run one after another; they
//!   change the same screen that the next one reads again.
//! * **One app per chain.** The handle hangs on the PID from the
//!   command line. A step that switches the app is a second call
//!   and no continuation — otherwise step 2 reads the tree of an app
//!   that is no longer in front.
//!
//! Why the postcondition is not reinvented: `postcondition::check` is
//! the one definition, and an `Expect` may be passed. Today the
//! chain passes none — it knows a goal as text, not a target state. The
//! hook for that stands in `Host::settle`: the stub in the tests delivers
//! the verdict, the real host calls `check`.
//!
//! Why a trait and not `AppHandle` directly: `run` and `serve` still carry
//! their own orchestration, and merging them is a step of its own.
//! Until then this trait is the seam at which the chain can be tested
//! without a machine — and exactly the two properties that matter ("stops
//! at the first red step", "keeps the upper bound") can be proven with it
//! instead of asserted.
//!
//! And one thing that is checked rather than assumed: a run can end without
//! anything going wrong. `rustdive stop --once` writes a marker that the first
//! look consumes, and a person who types or moves the mouse while the chain runs
//! ends it too. Both are looked at before every step, immediately before the press
//! and between the pieces of the postcondition wait — and both end the chain with a
//! name (`barge-in`, `human-input`) instead of a red step that would blame an app
//! which answered exactly as it should. Why the press has to wait for the look:
//! an interrupt that arrives after the press has had no effect at all.
//!
//! And one decision that is not a miss and not a failure: a goal that scores the
//! same on more than one element names none of them. `outcome` says so, every
//! caller reports it and presses nothing, and the sentence names two or three of
//! the candidates and counts the rest. It is the one refusal that got *more*
//! likely when the ranker learned to read `value`: measured, a Finder window with
//! 1200 files offers 291 rows at 45 points for a goal naming a file that is not in
//! it, and before this the first of them was pressed. What separates a tie from
//! one element delivered three times is `same_element` — same role, name, value,
//! identifier and rectangle — which the platform produces and a person does not.
//!
//! The same refusal covers the menu bar, for a different reason: equality beats
//! closeness there (a prefix is a different command), and `menu_nodes` hands over
//! every menu of the bar as one list — so one title on two items, which is the
//! everyday case of View and Window, names neither of them. The two kinds need
//! different advice, so `Tie` carries which one it is: a longer name separates rows
//! at one score, while nothing but the id separates two menu items with one title.

use std::path::{Path, PathBuf};
use std::time::Instant;

use rustdive_core::{
    Decision, Expect, Journal, Kind, Node, NodeId, Platform, Rect, Risk, SceneSnapshot, classify,
    decide_with_policy, risk_input, tree_context,
};
use rustdive_mac::ax::AppHandle;

use crate::plan;
use crate::postcondition::{self, Verdict};

/// A chain does not accept more steps.
///
/// The number is not a measurement but an emergency brake: a chain that
/// extends itself is a bug, not a feature. Twelve steps cover
/// every flow this tool can meaningfully do today.
pub const MAX_STEPS: usize = 12;

/// What an action reported.
pub struct Press {
    pub action: String,
    pub performed: bool,
}

/// Everything the chain needs from the world.
///
/// Four methods, because a step does exactly four things: see, decide,
/// act, look. More interface would be a bet on a future
/// that nobody knows yet.
/// An annotated screenshot sent to a vision planner.
#[derive(Debug, Clone, PartialEq)]
pub struct Shot {
    pub png: Vec<u8>,
    /// Image size in pixels after the encoder's downscale.
    pub pixels: (u32, u32),
}

/// Largest text file read/written by the planner's file tools.
pub const MAX_FILE_BYTES: usize = 64 * 1024;

fn canonical_prefix(path: &Path) -> PathBuf {
    let mut existing = path.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name().map(|n| n.to_os_string()) else {
            break;
        };
        tail.push(name);
        if !existing.pop() {
            break;
        }
    }
    let mut base = existing.canonicalize().unwrap_or(existing);
    for part in tail.into_iter().rev() {
        base.push(part);
    }
    base
}

/// Resolves a path under the user's home or the system temp directory and
/// refuses sensitive locations and anything outside that scope.
///
/// A model-supplied path is untrusted input: "read this file" or "write that
/// file" must not reach keychains, SSH keys or RustDive's own config/journal.
pub fn scoped_path(raw: &str, for_write: bool) -> Result<PathBuf, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.chars().any(|c| c.is_control()) {
        return Err("path must be a non-empty single-line string".into());
    }
    let expanded = if let Some(rest) = raw.strip_prefix("~/") {
        let home = std::env::var("HOME").map_err(|_| "HOME is not set".to_string())?;
        format!("{home}/{rest}")
    } else if raw == "~" {
        std::env::var("HOME").map_err(|_| "HOME is not set".to_string())?
    } else {
        raw.to_string()
    };
    let path = PathBuf::from(&expanded);
    if !path.is_absolute() {
        return Err(format!("path {raw:?} must be absolute or start with ~/"));
    }
    if for_write && path.exists() && path.is_dir() {
        return Err(format!("path {raw:?} is a directory"));
    }
    let resolved = canonical_prefix(&path);
    let home = std::env::var("HOME")
        .ok()
        .map(|h| canonical_prefix(Path::new(&h)));
    let tmp = canonical_prefix(&std::env::temp_dir());
    let temp_roots = [tmp, PathBuf::from("/tmp"), PathBuf::from("/private/tmp")];
    let in_home = home.as_ref().is_some_and(|h| resolved.starts_with(h));
    let in_tmp = temp_roots.iter().any(|root| {
        let root = canonical_prefix(root);
        resolved.starts_with(root)
    });
    if !in_home && !in_tmp {
        return Err(format!(
            "path {raw:?} is outside the allowed scope (home or temp)"
        ));
    }
    if let Some(home) = &home
        && resolved.starts_with(home)
    {
        let deny = [
            ".ssh",
            ".aws",
            ".gnupg",
            ".config",
            ".local",
            ".kube",
            ".docker",
            ".netrc",
            ".git-credentials",
            ".password-store",
            ".npmrc",
            ".pypirc",
            ".qoder",
            "Library/Keychains",
            "Library/Cookies",
            "Library/Mail",
            "Library/Messages",
            "Library/Safari",
            "Library/Application Support/rustdive",
        ];
        for d in deny {
            if resolved.starts_with(home.join(d)) {
                return Err(format!("path {raw:?} is in a protected location"));
            }
        }
    }
    Ok(resolved)
}

pub fn read_scoped_file(raw: &str) -> Result<String, String> {
    let path = scoped_path(raw, false)?;
    let meta = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.is_dir() {
        return Err(format!("{} is a directory", path.display()));
    }
    if meta.len() > MAX_FILE_BYTES as u64 {
        return Err(format!(
            "{} is larger than {MAX_FILE_BYTES} bytes",
            path.display()
        ));
    }
    std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn write_scoped_file(raw: &str, text: &str) -> Result<String, String> {
    let path = scoped_path(raw, true)?;
    let bytes = text.as_bytes();
    if bytes.len() > MAX_FILE_BYTES {
        return Err(format!("text is larger than {MAX_FILE_BYTES} bytes"));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension(format!(
        "{}.tmp.{}",
        path.extension().and_then(|e| e.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    std::fs::write(&tmp, bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    let meta = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.len() as usize != bytes.len() {
        return Err(format!(
            "{} has {} bytes after write, expected {}",
            path.display(),
            meta.len(),
            bytes.len()
        ));
    }
    Ok(format!("wrote {} bytes to {}", bytes.len(), path.display()))
}

pub fn list_scoped_dir(raw: &str) -> Result<String, String> {
    let path = scoped_path(raw, false)?;
    let mut names: Vec<String> = std::fs::read_dir(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .filter_map(|e| e.ok())
        .map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                format!("{name}/")
            } else {
                name
            }
        })
        .collect();
    names.sort();
    if names.len() > 200 {
        names.truncate(200);
        names.push("… (more entries)".into());
    }
    if names.is_empty() {
        Ok("(empty directory)".into())
    } else {
        Ok(names.join("\n"))
    }
}

/// Read-only commands the planner may run, mapped to absolute binaries so a
/// PATH entry cannot redirect them. No shell is involved and shell
/// metacharacters are refused before anything is spawned.
pub const ALLOWED_COMMANDS: &[(&str, &str)] = &[
    ("ls", "/bin/ls"),
    ("pwd", "/bin/pwd"),
    ("date", "/bin/date"),
    ("uname", "/usr/bin/uname"),
    ("whoami", "/usr/bin/whoami"),
    ("hostname", "/bin/hostname"),
    ("df", "/bin/df"),
    ("cat", "/bin/cat"),
    ("head", "/usr/bin/head"),
    ("tail", "/usr/bin/tail"),
    ("wc", "/usr/bin/wc"),
    ("stat", "/usr/bin/stat"),
    ("file", "/usr/bin/file"),
];

pub fn run_scoped_command(command: &str) -> Result<String, String> {
    let command = command.trim();
    if command.is_empty() || command.chars().count() > 500 {
        return Err("command must be 1..500 characters".into());
    }
    if command.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '|' | '&' | ';' | '>' | '<' | '`' | '$' | '(' | ')' | '\\' | '"' | '\'' | '\n'
            )
    }) {
        return Err("command contains shell metacharacters — plain read-only commands only".into());
    }
    let parts: Vec<&str> = command.split_whitespace().collect();
    if parts.is_empty() || parts.len() > 20 {
        return Err("command needs a program and at most 20 arguments".into());
    }
    let program = parts[0];
    let Some(bin) = ALLOWED_COMMANDS
        .iter()
        .find(|(name, _)| *name == program)
        .map(|(_, bin)| *bin)
    else {
        return Err(format!(
            "{program:?} is not in the read-only command allowlist ({})",
            ALLOWED_COMMANDS
                .iter()
                .map(|(n, _)| *n)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    };
    let mut args: Vec<String> = Vec::new();
    for arg in &parts[1..] {
        if arg.starts_with('-')
            || arg.chars().all(|c| c.is_ascii_digit())
            || (program == "date" && arg.starts_with('+'))
        {
            args.push((*arg).to_string());
            continue;
        }
        let resolved = scoped_path(arg, false)?;
        args.push(resolved.display().to_string());
    }
    let out = std::process::Command::new(bin)
        .args(&args)
        .output()
        .map_err(|e| format!("{program} failed: {e}"))?;
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        if !err.trim().is_empty() {
            return Err(format!("{program}: {}", err.trim()));
        }
        return Err(format!(
            "{program} exited with {}",
            out.status.code().unwrap_or(-1)
        ));
    }
    if text.chars().count() > 6000 {
        text = text.chars().take(6000).collect();
        text.push_str("\n… (truncated)");
    }
    Ok(text)
}

/// An app launch/switch may have fired, but its target identity was not proved.
/// This is not a repairable "try another app name" refusal.
pub const APP_SWITCH_SENT_UNVERIFIED: &str =
    "app launch/switch was sent but target identity is unverified — re-observe before any retry";
pub const NAVIGATION_SENT_UNVERIFIED: &str =
    "browser navigation was sent but no settled target was verified — re-observe before any retry";

/// Error taxonomy retained for old journals and replays: an uncertain page
/// effect must remain non-retryable even though new page effects are native.
pub const DOM_ACTION_SENT_UNVERIFIED: &str =
    "Safari page action was sent but is unverified — re-observe before any retry";
pub const DOM_CLEANUP_UNCERTAIN: &str =
    "Safari target metadata cleanup is uncertain — re-observe before further DOM effects";

/// The element a cached tree named is not what answers now. Nothing was
/// pressed; the refusal is repairable because a fresh observation can name
/// the target again.
pub const TARGET_DRIFTED: &str = "no longer the node the tree named";
pub const TARGET_SILENT: &str = "the element no longer answers";

fn native_display_scale() -> Result<rustdive_core::Scale, String> {
    rustdive_mac::display_scale_checked()
}

/// Text of the current Safari tab through native Accessibility, including
/// pages behind a login. Secure values remain redacted and output is bounded.
pub fn safari_page() -> Result<String, String> {
    let pid =
        rustdive_mac::ax::frontmost_pid().ok_or_else(|| "Safari is not frontmost".to_string())?;
    if !crate::native::safari_pids_checked()?.contains(&pid) {
        return Err("page read target is not Safari".into());
    }
    let handle = AppHandle::attach(pid, native_display_scale()?).map_err(|e| e.to_string())?;
    crate::native::page_text(&handle, pid)
}

/// Current Safari URL and native AX web-content readiness from one strict
/// generation. This never evaluates JavaScript in the page.
pub fn safari_navigation_state() -> Result<(String, bool), String> {
    let pid =
        rustdive_mac::ax::frontmost_pid().ok_or_else(|| "Safari is not frontmost".to_string())?;
    if !crate::native::safari_pids_checked()?.contains(&pid) {
        return Err("navigation state target is not Safari".into());
    }
    let handle = AppHandle::attach(pid, native_display_scale()?).map_err(|e| e.to_string())?;
    crate::native::page_state(&handle, pid)
}

/// Compatibility wrapper: Safari DOM JavaScript is disabled. Native AX/CGEvent
/// paths are the only supported browser automation path.
pub fn safari_dom_focus_goal(goal: &str, text: &str) -> Result<String, String> {
    let _ = (goal, text);
    Err("Safari DOM JavaScript is disabled — no page action sent".into())
}

/// Compatibility wrapper: Safari DOM JavaScript is disabled.
pub fn safari_dom_type_check(text: &str) -> Result<Option<bool>, String> {
    let _ = text;
    Err("Safari DOM JavaScript is disabled — no page action sent".into())
}

/// Compatibility wrapper: Safari DOM JavaScript is disabled.
pub fn safari_dom_text() -> Result<String, String> {
    Err("Safari DOM JavaScript is disabled — no page action sent".into())
}

/// Structured result of a native page click or field focus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageClickOutcome {
    pub note: String,
    pub focused: bool,
}

/// Compatibility wrapper: Safari DOM JavaScript is disabled.
pub fn safari_dom_click(text: &str) -> Result<PageClickOutcome, String> {
    let _ = text;
    Err("Safari DOM JavaScript is disabled — no page action sent".into())
}

pub trait Host {
    /// Reads the tree and seals it.
    fn capture(&mut self) -> Result<SceneSnapshot, String>;

    /// Which app is in front? The focus change is one of the signals.
    fn front(&mut self) -> Option<i32>;

    /// Presses a node.
    fn press(&mut self, id: NodeId) -> Result<Press, String>;

    /// Looks whether the action took effect.
    ///
    /// The signature is that of `postcondition::check` without the handle —
    /// the real host only passes through. That way there is one definition
    /// of what "worked" means, and the chain can still run without a machine.
    fn settle(
        &mut self,
        before: &SceneSnapshot,
        node: NodeId,
        front_before: Option<i32>,
        budget_ms: u64,
        expect: Option<&Expect>,
    ) -> Result<Verdict, String>;

    /// The menu bar, read only when asked for.
    ///
    /// Separate from `capture`, because it hangs on the app and not on the
    /// window: the window walk never sees it. Hanging it into every capture
    /// would be the easy way and the wrong one — 116 to 176 points that
    /// are almost never the target, in every step. The default is empty,
    /// so that every stub manages without a menu and a host without a bar
    /// invents nothing.
    fn menus(&mut self) -> Vec<Node> {
        Vec::new()
    }

    /// Type text into the focused field. Default refuses: a stub host must not
    /// silently pretend typing happened.
    fn type_text(&mut self, _text: &str) -> Result<Press, String> {
        Err("this host cannot type".into())
    }

    /// Press one named key.
    fn press_key(&mut self, _key: &str) -> Result<Press, String> {
        Err("this host cannot press keys".into())
    }

    /// Click the centre of a resolved node's frame.
    fn click(&mut self, _id: NodeId) -> Result<Press, String> {
        Err("this host cannot click".into())
    }

    /// Click one resolved action and verify only the trusted observation
    /// declared for this run. Default refuses: a stub must never invent proof.
    /// The callback reports interruption while the post-effect read is bounded.
    fn click_expected(
        &mut self,
        _id: NodeId,
        _expectation: &crate::native::ClickExpectation,
        _interrupted: &mut dyn FnMut() -> bool,
    ) -> Result<Press, String> {
        Err("this host cannot click with a trusted expectation".into())
    }

    /// Double-click the centre of a resolved node's frame.
    fn double_click(&mut self, _id: NodeId) -> Result<Press, String> {
        Err("this host cannot double click".into())
    }

    /// Scroll at the centre of a resolved node's frame.
    fn scroll(&mut self, _id: NodeId, _dx: i32, _dy: i32) -> Result<Press, String> {
        Err("this host cannot scroll".into())
    }

    /// Drag from one resolved node's centre to another's.
    fn drag(&mut self, _from: NodeId, _to: NodeId) -> Result<Press, String> {
        Err("this host cannot drag".into())
    }

    /// Launch or switch to an app by name (no shell, arguments passed directly).
    fn launch(&mut self, _app: &str) -> Result<Press, String> {
        Err("this host cannot launch apps".into())
    }

    /// Open a URL in the default browser, or in the named app.
    fn open_url(&mut self, _url: &str, _app: Option<&str>) -> Result<Press, String> {
        Err("this host cannot open URLs".into())
    }

    /// On-device OCR lines of the window in front, for the planner prompt.
    ///
    /// The default is empty: a stub host and a host that cannot look invent
    /// nothing. The real host reads the same Vision OCR `stream` uses.
    fn screen_lines(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// The window as PNG with numbered boxes at the given physical-pixel
    /// rectangles (Set-of-Mark), for a vision planner. The default is `None`:
    /// a host that cannot look attaches no image and the prompt stays text.
    fn annotated_shot(&mut self, _marks: &[(usize, Rect)]) -> Option<Shot> {
        None
    }

    /// Pixel-side candidates for a goal the tree and menu bar did not show:
    /// OCR lines plus a vision role's grounding box.
    fn pixel_nodes(&mut self, _goal: &str) -> Vec<Node> {
        Vec::new()
    }

    /// Click a point given as a node rectangle in physical pixels.
    fn click_pixels(&mut self, _bounds: Rect) -> Result<Press, String> {
        Err("this host cannot click a pixel target".into())
    }

    /// Fetch a web page and return its visible text (bounded).
    fn fetch_url(&mut self, _url: &str) -> Result<String, String> {
        Err("this host cannot fetch URLs".into())
    }

    /// Titles of the app's open windows, front to back.
    fn windows(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// Raises one window of the app by title and confirms it is focused.
    fn focus_window(&mut self, _title: &str) -> Result<String, String> {
        Err("this host cannot focus windows".into())
    }

    /// Reads a text file under the allowed scope (home or temp).
    fn read_file(&mut self, _path: &str) -> Result<String, String> {
        Err("this host cannot read files".into())
    }

    /// Writes a text file under the allowed scope and verifies its size.
    fn write_file(&mut self, _path: &str, _text: &str) -> Result<String, String> {
        Err("this host cannot write files".into())
    }

    /// Lists a directory under the allowed scope.
    fn list_dir(&mut self, _path: &str) -> Result<String, String> {
        Err("this host cannot list directories".into())
    }

    /// Runs a read-only command from the allowlist with scoped path arguments.
    fn run_command(&mut self, _command: &str) -> Result<String, String> {
        Err("this host cannot run commands".into())
    }

    /// Reads the current Safari tab's visible text through the running app.
    fn read_page(&mut self) -> Result<String, String> {
        Err("this host cannot read a browser page".into())
    }

    /// Reads the current Safari tab from the live DOM (innerText).
    fn page_dom(&mut self) -> Result<String, String> {
        Err("this host cannot read a browser DOM".into())
    }

    /// Clicks a control or focuses a field in the front Safari tab by label.
    fn page_click(&mut self, _text: &str) -> Result<PageClickOutcome, String> {
        Err("this host cannot click inside a browser page".into())
    }

    /// Focuses a visible page input for the goal/text without clicking
    /// buttons; `Ok(None)` means this host has no browser page. A browser host
    /// returns an error when the intended field cannot be focused unambiguously.
    fn page_focus_for_goal(&mut self, _goal: &str, _text: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    /// Label of the currently focused editable DOM field, read without any
    /// mutation. None means no browser, no editable focus, or an unreadable target.
    fn page_focused_field(&mut self) -> Option<String> {
        None
    }

    /// Whether a typed text is verified in the focused browser page field.
    /// `Ok(None)` is unknown, `Ok(Some(false))` is a proven negative, and an
    /// error after a possible post must stop as sent-unverified.
    fn page_type_verified(&mut self, _text: &str) -> Result<Option<bool>, String> {
        Ok(None)
    }

    /// Whether this host requires a post-typing page-value proof before the
    /// planner may continue. Native Safari always requires it.
    fn requires_page_type_verification(&mut self) -> bool {
        false
    }

    /// Native Safari effects are single-attempt: an AX/mouse retry ladder must
    /// never turn an uncertain post into a second click or key event.
    fn single_attempt_native_effects(&mut self) -> bool {
        false
    }

    /// Current browser URL and ready flag, when the host can read it.
    fn page_state(&mut self) -> Option<(String, bool)> {
        None
    }

    /// URL, readiness and proven target metadata from one generation. Unbound
    /// compatibility hosts can never commit navigation.
    fn page_state_snapshot(&mut self) -> Option<crate::native::PageStateSnapshot> {
        self.page_state()
            .map(|(url, ready)| crate::native::PageStateSnapshot::unbound(url, ready))
    }

    /// Upper bound for waiting after an open_url/search navigation.
    /// Zero keeps test stubs instant; the real browser host allows the full
    /// load window and polls page_state instead of sleeping blindly.
    fn navigation_wait_ms(&mut self) -> u64 {
        0
    }

    /// Commits only the exact observed generation, or keeps the target blocked.
    /// Returns true only when the host proved and adopted that generation.
    fn finish_navigation(&mut self, _settled: Option<crate::native::PageStateSnapshot>) -> bool {
        false
    }

    /// Lists the newest inbox messages through Mail.app.
    fn mail_list(&mut self) -> Result<String, String> {
        Err("this host cannot list mail".into())
    }

    /// Reads one inbox message by index or search term through Mail.app.
    fn mail_read(&mut self, _query: &str) -> Result<String, String> {
        Err("this host cannot read mail".into())
    }

    /// Saves a draft in Mail.app without sending.
    fn mail_draft(&mut self, _to: &str, _subject: &str, _body: &str) -> Result<String, String> {
        Err("this host cannot draft mail".into())
    }

    /// Sends a message through Mail.app; the caller confirms first.
    fn mail_send(&mut self, _to: &str, _subject: &str, _body: &str) -> Result<String, String> {
        Err("this host cannot send mail".into())
    }
}

/// Arguments for one bounded HTTP fetch. Plain protocols only, and a cookie
/// jar that survives between steps.
///
/// No `-L`: `fetch_url` follows redirects itself, validating every target (and
/// its DNS results) against local/private addresses before the next request.
fn curl_args(jar: &std::path::Path) -> Vec<String> {
    vec![
        "-s".into(),
        "--compressed".into(),
        "--max-time".into(),
        "8".into(),
        "--max-filesize".into(),
        "2000000".into(),
        "--max-redirs".into(),
        "5".into(),
        "--proto".into(),
        "=http,https".into(),
        "--proto-redir".into(),
        "=http,https".into(),
        "-A".into(),
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15".into(),
        "-H".into(),
        "Accept-Language: de-DE,de;q=0.9,en;q=0.8".into(),
        "-c".into(),
        jar.display().to_string(),
        "-b".into(),
        jar.display().to_string(),
    ]
}

const MAX_FETCH_REDIRECTS: usize = 5;
const CURL_META_MARKER: &str = "\n__RUSTDIVE_CURL_META__\n";

/// Scheme, host and effective port of a plain http(s) URL, plus the addresses
/// that passed validation. `ips` is empty for a strict IP-literal host, which
/// curl connects to without any DNS lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PublicUrl {
    scheme: String,
    host: String,
    port: u16,
    ips: Vec<std::net::IpAddr>,
}

fn parse_http_url(url: &str) -> Result<PublicUrl, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.len() > 800 {
        return Err("fetch_url needs a plain http(s) URL (1..800 characters)".into());
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("URL must not contain control characters or whitespace".into());
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return Err("fetch_url needs a plain http(s) URL".into());
    };
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err("fetch_url allows only http:// and https:// URLs".into());
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let hostport = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    let default_port = if scheme == "https" { 443 } else { 80 };
    let (host, port) = if let Some(after_bracket) = hostport.strip_prefix('[') {
        let Some((h, tail)) = after_bracket.split_once(']') else {
            return Err("unterminated IPv6 host in URL".into());
        };
        let port = match tail.strip_prefix(':') {
            Some(p) => p
                .parse::<u16>()
                .map_err(|_| "URL port is not a number".to_string())?,
            None if tail.is_empty() => default_port,
            None => return Err("unexpected text after IPv6 host in URL".into()),
        };
        (h.to_string(), port)
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => {
                if h.contains(':') {
                    return Err("IPv6 hosts in URLs must be written in brackets".into());
                }
                let port = p
                    .parse::<u16>()
                    .map_err(|_| "URL port is not a number".to_string())?;
                (h.to_string(), port)
            }
            None => (hostport.to_string(), default_port),
        }
    };
    if host.is_empty() {
        return Err("URL has no host".into());
    }
    if port == 0 {
        return Err("URL port must be 1..65535".into());
    }
    Ok(PublicUrl {
        scheme,
        host: host.to_ascii_lowercase(),
        port,
        ips: Vec::new(),
    })
}

fn host_is_localhost(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h == "localhost"
        || h.ends_with(".localhost")
        || h == "localhost.localdomain"
        || h == "ip6-localhost"
        || h == "ip6-loopback"
}

/// Addresses an SSRF guard must refuse: loopback, private, link-local,
/// unspecified, multicast, broadcast, CGNAT and reserved ranges, including
/// IPv4 embedded in IPv6 forms.
fn blocked_ip(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
                || o[0] >= 240
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                || (o[0] == 198 && o[1] == 51 && o[2] == 100)
                || (o[0] == 203 && o[1] == 0 && o[2] == 113)
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return blocked_ip(IpAddr::V4(mapped));
            }
            let s = v6.segments();
            let low = s[0] == 0 && s[1] == 0 && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0;
            if low && (s[6] != 0 || s[7] > 1) {
                let embedded = std::net::Ipv4Addr::new(
                    (s[6] >> 8) as u8,
                    s[6] as u8,
                    (s[7] >> 8) as u8,
                    s[7] as u8,
                );
                return blocked_ip(IpAddr::V4(embedded));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || (s[0] == 0x2001 && s[1] == 0x0db8)
                || (s[0] == 0x2001 && s[1] == 0x0000)
                || s[0] == 0x2002
                || (s[0] == 0x0064 && s[1] == 0xff9b)
                || (s[0] & 0xffc0) == 0xfec0
        }
    }
}

/// inet_aton-style numeric host forms: `2130706433`, `0x7f000001`, `127.1`,
/// `0177.0.0.1`. getaddrinfo accepts these; the guard must see their address.
fn parse_lenient_ipv4(host: &str) -> Option<std::net::Ipv4Addr> {
    let host = host.trim_end_matches('.');
    let parts: Vec<&str> = host.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut nums: Vec<u64> = Vec::with_capacity(parts.len());
    for part in &parts {
        if part.is_empty() {
            return None;
        }
        let n = if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
            if hex.is_empty() {
                0
            } else {
                u64::from_str_radix(hex, 16).ok()?
            }
        } else if part.len() > 1 && part.starts_with('0') {
            u64::from_str_radix(&part[1..], 8).ok()?
        } else {
            part.parse::<u64>().ok()?
        };
        nums.push(n);
    }
    let last = nums.len() - 1;
    let mut value: u64 = 0;
    for (i, n) in nums.iter().enumerate() {
        if i < last {
            if *n > 255 {
                return None;
            }
            value = (value << 8) | *n;
        } else {
            let remaining = 4 - last;
            let max = match remaining {
                4 => u32::MAX as u64,
                3 => 0x00ff_ffff,
                2 => 0x0000_ffff,
                _ => 0xff,
            };
            if *n > max {
                return None;
            }
            value = (value << (8 * remaining as u32)) | *n;
        }
    }
    Some(std::net::Ipv4Addr::from(value as u32))
}

/// Parses and validates a fetch target: only http/https, and neither the host
/// literal nor any DNS result may be loopback, private, link-local,
/// unspecified, multicast, broadcast or otherwise non-public.
fn validate_fetch_url(url: &str) -> Result<PublicUrl, String> {
    let mut parsed = parse_http_url(url)?;
    if parsed.scheme != "http" && parsed.scheme != "https" {
        return Err("fetch_url allows only http:// and https:// URLs".into());
    }
    if host_is_localhost(&parsed.host) {
        return Err(format!("fetch_url refuses local host {:?}", parsed.host));
    }
    if let Ok(ip) = parsed.host.parse::<std::net::IpAddr>() {
        if blocked_ip(ip) {
            return Err(format!("fetch_url refuses local or private address {ip}"));
        }
        return Ok(parsed);
    }
    if let Some(v4) = parse_lenient_ipv4(&parsed.host) {
        let ip = std::net::IpAddr::V4(v4);
        if blocked_ip(ip) {
            return Err(format!("fetch_url refuses local or private address {ip}"));
        }
        parsed.ips = vec![ip];
        return Ok(parsed);
    }
    use std::net::ToSocketAddrs;
    let resolved: Vec<std::net::IpAddr> = (parsed.host.as_str(), parsed.port)
        .to_socket_addrs()
        .map_err(|e| format!("fetch_url could not resolve {:?}: {e}", parsed.host))?
        .map(|a| a.ip())
        .collect();
    if resolved.is_empty() {
        return Err(format!("fetch_url could not resolve {:?}", parsed.host));
    }
    for ip in &resolved {
        if blocked_ip(*ip) {
            return Err(format!(
                "fetch_url refuses {:?}: it resolves to local or private address {ip}",
                parsed.host
            ));
        }
    }
    parsed.ips = resolved;
    Ok(parsed)
}

/// Pins a hop's validated addresses into curl's resolver (`--resolve`), so
/// curl connects to exactly the addresses the SSRF guard checked instead of
/// resolving the host again and risking a rebinding answer. Strict IP-literal
/// hosts need no pin: curl connects to them without a lookup.
fn resolve_args(pin: &PublicUrl) -> Vec<String> {
    if pin.host.parse::<std::net::IpAddr>().is_ok() || pin.ips.is_empty() {
        return Vec::new();
    }
    let addrs: Vec<String> = pin
        .ips
        .iter()
        .map(|ip| match ip {
            std::net::IpAddr::V4(v4) => v4.to_string(),
            std::net::IpAddr::V6(v6) => format!("[{v6}]"),
        })
        .collect();
    vec![
        "--resolve".into(),
        format!("{}:{}:{}", pin.host, pin.port, addrs.join(",")),
    ]
}

/// Splits curl's stdout into body, HTTP status and redirect target, as laid
/// out by `-w {CURL_META_MARKER}%{{http_code}}\n%{{redirect_url}}`.
fn parse_curl_output(stdout: &str) -> Result<(&str, u16, &str), String> {
    let Some((body, meta)) = stdout.rsplit_once(CURL_META_MARKER) else {
        return Err("fetch produced no HTTP status".into());
    };
    let mut lines = meta.splitn(2, '\n');
    let status = lines
        .next()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .ok_or_else(|| "fetch status was not readable".to_string())?;
    let redirect = lines.next().unwrap_or("").trim();
    Ok((body, status, redirect))
}

/// Turns fetched HTML into readable text: scripts and styles dropped, tags
/// become spaces, a handful of entities decoded, whitespace collapsed.
pub(crate) fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len().min(8192));
    let bytes = html.as_bytes();
    let mut i = 0usize;
    let mut skip_until: Option<&str> = None;
    while i < bytes.len() {
        if let Some(close) = skip_until {
            if let Some(pos) = html[i..].to_ascii_lowercase().find(close) {
                i += pos + close.len();
                skip_until = None;
            } else {
                break;
            }
            continue;
        }
        let rest = &html[i..];
        let low = rest
            .get(..16.min(rest.len()))
            .unwrap_or(rest)
            .to_ascii_lowercase();
        if low.starts_with("<!--") {
            skip_until = Some("-->");
            continue;
        }
        if low.starts_with("<script") {
            skip_until = Some("</script>");
            continue;
        }
        if low.starts_with("<style") {
            skip_until = Some("</style>");
            continue;
        }
        let ch = rest.chars().next().unwrap_or(' ');
        if ch == '<' {
            if let Some(end) = rest.find('>') {
                out.push(' ');
                i += end + 1;
                continue;
            }
            break;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The real host: one opened connection to the app.
pub struct MacHost {
    pid: i32,
    scale: rustdive_core::Scale,
    /// Identity proved when this host was attached; an identity-query error
    /// aborts attachment instead of selecting a less strict input path later.
    safari_attached: bool,
    handle: AppHandle,
    /// The tree of the last access.
    ///
    /// `press` takes the node and the handle to the element from it. Without
    /// it the press would have to read the tree a second time just to find
    /// the same node again — and that is the most expensive part of the action.
    tree: Option<rustdive_mac::ax::AxTree>,
    /// The menu items of the last menu access.
    ///
    /// They stand in no window tree, so `press` has to find them here:
    /// the node comes from `menus`, the handle from the handle.
    menus: Vec<Node>,
    /// Blocks native target adoption while an intentional navigation is unsettled.
    navigation_pending: bool,
    /// Metadata from the same strict native page generation as `tree`.
    native_metadata: Option<crate::native::SafariMetadata>,
    /// The exact field authorized for the next native typing step.
    native_pending: Option<crate::native::PendingTyping>,
}

/// The drift decision for one press, as a pure function so it is testable
/// without a machine: the live state of the element (or `None` when it no
/// longer answers) against the node the cached tree named.
fn proved_bounds(live: Option<rustdive_mac::ax::NodeState>, node: &Node) -> Result<Rect, String> {
    match live {
        Some(live) => match live.drift_from(node) {
            rustdive_mac::ax::Drift::Same => Ok(node.bounds),
            rustdive_mac::ax::Drift::Moved => {
                if live.has_frame && live.bounds.area() > 0.0 {
                    Ok(live.bounds)
                } else {
                    Err("the element moved but reports no frame — nothing pressed".into())
                }
            }
            rustdive_mac::ax::Drift::Changed => Err(format!("{TARGET_DRIFTED} — nothing pressed")),
        },
        None => Err(format!("{TARGET_SILENT} — nothing pressed; observe again")),
    }
}

/// Is this AX refusal a transient capture state? Right after typing or during
/// a page load the web content is briefly incomplete, and the strict native
/// capture refuses it for a few hundred ms. Those refusals deserve a bounded
/// retry; every other error stays immediate and fail-closed.
fn is_transient_ax_refusal(error: &str) -> bool {
    error.contains("not complete and ready") || error.contains("strict element tree is incomplete")
}

/// Retry a strict AX capture through the transient not-ready window before
/// the fail-closed refusal. Four attempts 150 ms apart cost at most ~450 ms
/// and only ever run when the capture actually refused transiently.
fn transient_ax_retry<T>(mut f: impl FnMut() -> Result<T, String>) -> Result<T, String> {
    const ATTEMPTS: u32 = 4;
    const PAUSE: std::time::Duration = std::time::Duration::from_millis(150);
    let mut attempt = 0;
    loop {
        attempt += 1;
        match f() {
            Err(e) if attempt < ATTEMPTS && is_transient_ax_refusal(&e) => {
                std::thread::sleep(PAUSE);
            }
            other => return other,
        }
    }
}

impl MacHost {
    fn native_safari(&self) -> bool {
        self.safari_attached
    }

    fn invalidate_native(&mut self) {
        self.native_metadata = None;
        self.native_pending = None;
    }

    /// Visible web nodes from the last strict native page generation.
    fn native_nodes(&self) -> Result<Vec<Node>, String> {
        let tree = self
            .tree
            .as_ref()
            .ok_or_else(|| "no native page capture — observe Safari first".to_string())?;
        Ok(tree
            .web_nodes()
            .into_iter()
            .filter(|node| node.bounds.area() > 0.0)
            .cloned()
            .collect())
    }

    fn native_field(&self, goal: &str) -> Result<Node, String> {
        let nodes = self.native_nodes()?;
        let resolution = crate::text::resolve(&nodes, goal);
        if resolution.is_ambiguous() {
            return Err(format!("ambiguous native Safari text field for {goal:?}"));
        }
        if let Some(disabled) = resolution.only_disabled() {
            return Err(format!(
                "native Safari text field is disabled: {}",
                disabled.describe()
            ));
        }
        let found = resolution.single().ok_or_else(|| {
            format!("no unique enabled native Safari text field matches {goal:?}")
        })?;
        if found.node.is_secure() {
            return Err("secure native Safari fields cannot be focused or read".into());
        }
        Ok(found.node.clone())
    }

    fn native_click_node(&self, text: &str) -> Result<Node, String> {
        let nodes: Vec<Node> = self
            .native_nodes()?
            .into_iter()
            .filter(|node| {
                node.enabled
                    && (!node.actions.is_empty()
                        || crate::text::is_text_input(node)
                        || matches!(
                            node.role.as_str(),
                            "AXLink" | "AXButton" | "AXCheckBox" | "AXRadioButton" | "AXMenuItem"
                        ))
            })
            .collect();
        let choice = resolve(&nodes, text, false)
            .map_err(|_| format!("no element on the Safari page matches {text:?}"))?;
        Ok(choice.node.clone())
    }

    fn native_target(&self, node: &Node) -> Result<crate::native::SafariTarget, String> {
        self.native_target_scoped(node, true)
    }

    fn native_target_scoped(
        &self,
        node: &Node,
        web_only: bool,
    ) -> Result<crate::native::SafariTarget, String> {
        if self.navigation_pending {
            return Err("Safari navigation is still unsettled — no native event sent".into());
        }
        crate::native::capture_target(&self.handle, self.pid, node, web_only)
    }

    fn native_node_id(&self, id: NodeId) -> Result<(Node, bool), String> {
        let tree = self
            .tree
            .as_ref()
            .ok_or_else(|| "no native tree read — nothing clicked".to_string())?;
        let node = tree
            .nodes
            .iter()
            .find(|node| node.id == id)
            .cloned()
            .ok_or_else(|| "node not in the native tree — nothing clicked".to_string())?;
        let web_only = tree.web_node_ids.contains(&id);
        Ok((node, web_only))
    }

    fn native_apply_click(
        &mut self,
        node: &Node,
        web_only: bool,
    ) -> Result<PageClickOutcome, String> {
        let target = self.native_target_scoped(node, web_only)?;
        if crate::text::is_text_input(node) {
            let after =
                crate::native::focus_target(&self.handle, self.pid, &target, self.scale.factor)?;
            let label = if after.element.node.label.trim().is_empty() {
                "field".to_string()
            } else {
                after.element.node.label.clone()
            };
            self.native_metadata = Some(after.metadata.clone());
            self.native_pending = Some(crate::native::PendingTyping {
                target: after,
                before_value: None,
            });
            self.tree = None;
            return Ok(PageClickOutcome {
                note: format!("focused native Safari field {label:?}"),
                focused: true,
            });
        }
        match crate::native::click_target(&self.handle, self.pid, &target, self.scale.factor)? {
            crate::native::NativeClickOutcome::Same(after) => {
                self.native_metadata = Some(after.metadata.clone());
                self.native_pending = None;
                self.tree = None;
                Ok(PageClickOutcome {
                    note: format!("clicked native Safari control {:?}", node.label),
                    focused: false,
                })
            }
            crate::native::NativeClickOutcome::Navigated(metadata) => {
                let url = metadata.url.clone();
                self.native_metadata = Some(metadata);
                self.native_pending = None;
                self.tree = None;
                Ok(PageClickOutcome {
                    note: format!("native Safari navigation to {url:?} verified"),
                    focused: false,
                })
            }
        }
    }

    fn native_apply_key(&mut self, key: &str) -> Result<Press, String> {
        let pending = self
            .native_pending
            .clone()
            .ok_or_else(|| "no exact native Safari field is pending — no key sent".to_string())?;
        match crate::native::key_target(&self.handle, self.pid, &pending, key)? {
            crate::native::NativeClickOutcome::Same(after) => {
                self.native_metadata = Some(after.metadata.clone());
                self.native_pending = Some(crate::native::PendingTyping {
                    target: *after,
                    before_value: None,
                });
                self.tree = None;
            }
            crate::native::NativeClickOutcome::Navigated(metadata) => {
                self.native_metadata = Some(metadata);
                self.native_pending = None;
                self.tree = None;
            }
        }
        Ok(Press {
            action: format!("native Safari key {key} verified"),
            performed: true,
        })
    }

    /// What the blind-post gate needs to know about the machine, read now.
    ///
    /// Read at the moment of the post and not at the start of the step: the
    /// window can have moved and another app can have come to the front while the
    /// tree was being ranked, and the point was computed from that tree.
    ///
    /// The window lookup is `CGWindowListCopyWindowInfo` — geometry only, no
    /// Screen Recording grant needed for a frame, and one list read that is
    /// measured in `docs/measurements/approvals.md`. Without it there is no
    /// rectangle to test against, so an unreadable window refuses the post
    /// instead of aiming blind.
    fn reach(&self) -> rustdive_mac::input::Reach {
        let window = rustdive_mac::screen::focused_window(self.pid).ok();
        rustdive_mac::input::Reach {
            pid: self.pid,
            frontmost: rustdive_mac::ax::frontmost_pid(),
            braked: crate::serve::brake_is_set(),
            window: window
                .as_ref()
                .map(|w| rustdive_core::Rect::new(w.origin.x, w.origin.y, w.size.0, w.size.1)),
            window_id: window.map(|w| w.id),
        }
    }

    pub fn attach(pid: i32, scale: rustdive_core::Scale) -> Result<MacHost, String> {
        let safari_attached = crate::native::safari_pids_checked()?.contains(&pid);
        let handle = AppHandle::attach(pid, scale).map_err(|e| e.to_string())?;
        // Native Safari metadata is captured with the first strict page generation.
        Ok(MacHost {
            pid,
            scale,
            safari_attached,
            handle,
            tree: None,
            menus: Vec::new(),
            navigation_pending: false,
            native_metadata: None,
            native_pending: None,
        })
    }
}

fn navigation_commit_matches(
    candidate: &crate::native::PageStateSnapshot,
    fresh: &crate::native::PageStateSnapshot,
) -> bool {
    let Some(expected) = candidate.metadata.as_ref() else {
        return false;
    };
    candidate.ready
        && fresh.ready
        && !candidate.url.trim().is_empty()
        && expected.window > 0
        && expected.tab > 0
        && expected.tab_pid > 0
        && fresh.url == candidate.url
        && fresh.metadata.as_ref() == Some(expected)
}

impl Host for MacHost {
    fn capture(&mut self) -> Result<SceneSnapshot, String> {
        let safari = self.native_safari();
        let pending = if safari {
            self.native_pending.clone()
        } else {
            None
        };
        if safari {
            // Keep a pending target only until the fresh generation has been
            // read. A failed capture below invalidates it; a successful one
            // must prove the same exact target before it can survive.
            self.tree = None;
            self.native_metadata = None;
        }
        let (tree, metadata) = if safari {
            let handle = &self.handle;
            let pid = self.pid;
            match transient_ax_retry(|| crate::native::capture_page(handle, pid)) {
                Ok((tree, metadata)) => (tree, Some(metadata)),
                Err(error) => {
                    let had_pending = pending.is_some();
                    self.native_pending = None;
                    if had_pending {
                        return Err(format!(
                            "{}: pending native page could not be captured: {error}",
                            crate::native::NATIVE_SENT_UNVERIFIED
                        ));
                    }
                    return Err(error);
                }
            }
        } else {
            (self.handle.capture().map_err(|e| e.to_string())?, None)
        };
        if let Some(pending) = pending {
            let handle = &self.handle;
            let pid = self.pid;
            match transient_ax_retry(|| {
                crate::native::refresh_target(handle, pid, &pending.target, pending.target.web_only)
            }) {
                Ok(target) => {
                    self.native_pending = Some(crate::native::PendingTyping {
                        target,
                        before_value: pending.before_value,
                    });
                }
                Err(error) => {
                    self.native_pending = None;
                    return Err(format!(
                        "{}: pending native target could not be revalidated: {error}",
                        crate::native::NATIVE_SENT_UNVERIFIED
                    ));
                }
            }
        } else if !safari {
            self.native_pending = None;
        }
        // The nodes are cloned because the tree is needed beyond this:
        // it holds the handles with which the press manages without a second
        // walk. A clone over 124 nodes costs microseconds, the
        // second walk 85 ms.
        let snapshot = SceneSnapshot::seal_with(
            Platform::MacOs,
            rustdive_mac::display_info(),
            tree.nodes.clone(),
            tree.degraded || tree.truncated,
        );
        self.tree = Some(tree);
        self.native_metadata = metadata;
        Ok(snapshot)
    }

    fn menus(&mut self) -> Vec<Node> {
        // A read error is no reason to abort here: without a bar there is
        // nothing to find, and the caller reports the goal as not
        // found — the same information as "app without a menu bar".
        let nodes = self.handle.menu_nodes().unwrap_or_default();
        self.menus = nodes.clone();
        nodes
    }

    fn front(&mut self) -> Option<i32> {
        rustdive_mac::ax::frontmost_pid()
    }

    fn press(&mut self, id: NodeId) -> Result<Press, String> {
        // The chain presses in this process, so the service's guard never runs
        // for it. Checking here is the difference between a brake that stops the
        // next step and one that only stops the next command.
        if crate::serve::brake_is_set() {
            return Err("stopped — clear it with `rustdive stop --clear`".into());
        }
        if self.native_safari() {
            let (node, web_only) = self.native_node_id(id)?;
            let outcome = self.native_apply_click(&node, web_only)?;
            return Ok(Press {
                action: outcome.note,
                performed: true,
            });
        }
        // The node stands in the tree of the last access, and the handle to
        // it in the handle. If one of the two is missing, that is a failure
        // and no reason to read the tree again: the chain has just read it.
        let Some(tree) = self.tree.as_ref() else {
            return Err("no tree read — nothing pressed".into());
        };
        // Window first, then menu: a menu item stands in no window.
        let node = tree
            .nodes
            .iter()
            .find(|n| n.id == id)
            .or_else(|| self.menus.iter().find(|n| n.id == id));
        let Some(node) = node else {
            return Err("node not in the tree of this step — nothing pressed".into());
        };
        let Some(element) = self.handle.element(id) else {
            return Err("element no longer in the tree — nothing pressed".into());
        };

        let outcome = self
            .handle
            .press_resolved(&tree.nodes, node, &element)
            .map_err(|e| e.to_string())?;

        Ok(Press {
            action: outcome.action,
            performed: outcome.performed,
        })
    }

    fn settle(
        &mut self,
        before: &SceneSnapshot,
        node: NodeId,
        front_before: Option<i32>,
        budget_ms: u64,
        expect: Option<&Expect>,
    ) -> Result<Verdict, String> {
        postcondition::check(&self.handle, before, node, front_before, budget_ms, expect)
    }

    fn type_text(&mut self, text: &str) -> Result<Press, String> {
        if crate::serve::brake_is_set() {
            return Err("stopped — clear it with `rustdive stop --clear`".into());
        }
        if text.is_empty() || text.chars().count() > 4096 {
            return Err("text must contain 1..4096 characters".into());
        }
        if self.native_safari() {
            let pending = self.native_pending.as_mut().ok_or_else(|| {
                "no exact native Safari field is pending — nothing typed".to_string()
            })?;
            crate::native::type_text(&self.handle, self.pid, pending, text)
                .map_err(crate::native::sent)?;
            return Ok(Press {
                action: format!(
                    "type {} chars into the pending native field",
                    text.chars().count()
                ),
                performed: true,
            });
        }
        if rustdive_mac::ax::frontmost_pid() != Some(self.pid) {
            return Err("target app is not frontmost — nothing typed".into());
        }
        let ok = rustdive_mac::input::type_text(text);
        Ok(Press {
            action: format!("type {} chars", text.chars().count()),
            performed: ok,
        })
    }

    fn press_key(&mut self, key: &str) -> Result<Press, String> {
        if crate::serve::brake_is_set() {
            return Err("stopped — clear it with `rustdive stop --clear`".into());
        }
        if self.native_safari() {
            return self.native_apply_key(key);
        }
        let chord = key.contains('+');
        if chord {
            if rustdive_mac::input::chord(key).is_none() {
                return Err(format!("unknown key: {key}"));
            }
        } else if rustdive_mac::input::Key::from_name(key).is_none() {
            return Err(format!("unknown key: {key}"));
        }
        if rustdive_mac::ax::frontmost_pid() != Some(self.pid) {
            return Err("target app is not frontmost — no key pressed".into());
        }
        let ok = if chord {
            rustdive_mac::input::press_chord(key)
        } else {
            rustdive_mac::input::press_key(
                rustdive_mac::input::Key::from_name(key).expect("checked above"),
            )
        };
        Ok(Press {
            action: format!("key {key}"),
            performed: ok,
        })
    }

    fn click(&mut self, id: NodeId) -> Result<Press, String> {
        if self.native_safari() {
            let (node, web_only) = self.native_node_id(id)?;
            let outcome = self.native_apply_click(&node, web_only)?;
            return Ok(Press {
                action: outcome.note,
                performed: true,
            });
        }
        let (x, y) = self.clickable_point(id)?;
        let ok = rustdive_mac::input::click_at(x, y);
        Ok(Press {
            action: format!("click {x:.0},{y:.0} pt"),
            performed: ok,
        })
    }

    fn click_expected(
        &mut self,
        id: NodeId,
        expectation: &crate::native::ClickExpectation,
        interrupted: &mut dyn FnMut() -> bool,
    ) -> Result<Press, String> {
        if crate::serve::brake_is_set() {
            return Err("stopped — clear it with `rustdive stop --clear`".into());
        }
        if !self.native_safari() {
            return Err(
                "expected click needs the strict native Safari binding — no event sent".into(),
            );
        }
        if self.navigation_pending {
            return Err(NAVIGATION_SENT_UNVERIFIED.into());
        }
        let (action_node, action_web_only) = self.native_node_id(id)?;
        if !crate::native::selector_matches(&expectation.action, &action_node, action_web_only) {
            return Err(
                "native Safari action selector does not match the resolved click — no event sent"
                    .into(),
            );
        }
        let (observe_node, observe_web_only) = {
            let tree = self
                .tree
                .as_ref()
                .ok_or_else(|| "no native tree read — nothing clicked".to_string())?;
            let node = tree
                .nodes
                .iter()
                .find(|node| node.id.0 == expectation.observe.id)
                .cloned()
                .ok_or_else(|| {
                    "native Safari observation selector is absent from the current tree — no event sent"
                        .to_string()
                })?;
            let web_only = tree.web_node_ids.contains(&node.id);
            if !crate::native::selector_matches(&expectation.observe, &node, web_only) {
                return Err("native Safari observation selector mismatch — no event sent".into());
            }
            (node, web_only)
        };
        match crate::native::click_target_expected(
            &self.handle,
            self.pid,
            &action_node,
            action_web_only,
            &observe_node,
            observe_web_only,
            expectation,
            self.scale.factor,
            interrupted,
        ) {
            Ok(after) => {
                self.native_metadata = Some(after.metadata.clone());
                self.native_pending = None;
                self.tree = None;
                Ok(Press {
                    action: "native Safari expected click and declared observation verified".into(),
                    performed: true,
                })
            }
            Err(error) => {
                self.tree = None;
                self.invalidate_native();
                Err(error)
            }
        }
    }

    fn double_click(&mut self, id: NodeId) -> Result<Press, String> {
        if self.native_safari() {
            return Err(
                "native Safari double click is not yet target-checked — no event sent".into(),
            );
        }
        let (x, y) = self.clickable_point(id)?;
        let ok = rustdive_mac::input::double_click_at(x, y);
        Ok(Press {
            action: format!("double click {x:.0},{y:.0} pt"),
            performed: ok,
        })
    }

    fn scroll(&mut self, id: NodeId, dx: i32, dy: i32) -> Result<Press, String> {
        if self.native_safari() {
            return Err("native Safari scroll is not yet target-checked — no event sent".into());
        }
        let node = self
            .tree
            .as_ref()
            .and_then(|t| t.nodes.iter().find(|n| n.id == id))
            .ok_or_else(|| "node not in the tree of this step — nothing scrolled".to_string())?;
        let c = self.live_bounds(node)?.center();
        let factor = self.scale.validate()?.factor;
        // The decision and the post in one call: brake, frontmost app, a window
        // that can be named, and the point inside it. A refusal is the reason,
        // not a `false` the caller has to translate.
        rustdive_mac::input::scroll_at(self.reach(), c.x / factor, c.y / factor, dx, dy)
            .map_err(|r| format!("{} — nothing scrolled", r.message()))?;
        Ok(Press {
            action: format!("scroll {dx},{dy}"),
            performed: true,
        })
    }

    fn drag(&mut self, from: NodeId, to: NodeId) -> Result<Press, String> {
        if self.native_safari() {
            return Err("native Safari drag is not yet target-checked — no event sent".into());
        }
        // Both centres first, from one borrow of the tree — the tree used to be
        // cloned here, which is a whole window's nodes copied to read two
        // rectangles. Both ends are then proved live: a drag whose start moved
        // grabs whatever sits at the old point now.
        let (a, b) = {
            let tree = self
                .tree
                .as_ref()
                .ok_or_else(|| "no tree read — nothing dragged".to_string())?;
            let a = tree
                .nodes
                .iter()
                .find(|n| n.id == from)
                .ok_or_else(|| "drag start not in tree".to_string())?;
            let b = tree
                .nodes
                .iter()
                .find(|n| n.id == to)
                .ok_or_else(|| "drag end not in tree".to_string())?;
            (a, b)
        };
        let ca = self.live_bounds(a)?.center();
        let cb = self.live_bounds(b)?.center();
        let factor = self.scale.validate()?.factor;
        // Both ends in the same window, and no third case: a drag that ends over
        // another app is a drop into an app the person did not name.
        rustdive_mac::input::drag(
            self.reach(),
            ca.x / factor,
            ca.y / factor,
            cb.x / factor,
            cb.y / factor,
        )
        .map_err(|r| format!("{} — nothing dragged", r.message()))?;
        Ok(Press {
            action: format!(
                "drag {:.0},{:.0} -> {:.0},{:.0}",
                ca.x / factor,
                ca.y / factor,
                cb.x / factor,
                cb.y / factor
            ),
            performed: true,
        })
    }

    fn launch(&mut self, app: &str) -> Result<Press, String> {
        if crate::serve::brake_is_set() {
            return Err("stopped — clear it with `rustdive stop --clear`".into());
        }
        if self.navigation_pending {
            return Err(NAVIGATION_SENT_UNVERIFIED.into());
        }
        let app = app.trim();
        if app.is_empty()
            || app.len() > 80
            || app.starts_with('-')
            || app.chars().any(|c| c.is_control() || c == '/' || c == '\0')
        {
            return Err("invalid app name".into());
        }
        let target = crate::intent::resolve_app(app).unwrap_or_else(|| app.to_string());
        let status = std::process::Command::new("/usr/bin/open")
            .arg("-a")
            .arg(&target)
            .status()
            .map_err(|e| format!("open failed: {e}"))?;
        if !status.success() {
            return Ok(Press {
                action: format!("launch {app}"),
                performed: false,
            });
        }
        // Follow only the app whose identity actually matches the request.
        // `open` may already have fired when no matching frontmost app appears
        // or the new handle cannot be attached: that is uncertain, not a retry.
        self.attach_launched_target(&target)?;
        Ok(Press {
            action: format!("launch {app}"),
            performed: true,
        })
    }

    fn open_url(&mut self, url: &str, app: Option<&str>) -> Result<Press, String> {
        if crate::serve::brake_is_set() {
            return Err("stopped — clear it with `rustdive stop --clear`".into());
        }
        if self.navigation_pending {
            return Err(NAVIGATION_SENT_UNVERIFIED.into());
        }
        if rustdive_mac::ax::frontmost_pid() != Some(self.pid) {
            return Err("target app is not frontmost — no URL opened".into());
        }
        let url = url.trim();
        if url.is_empty()
            || url.len() > 800
            || url.chars().any(|c| c.is_control() || c.is_whitespace())
            || !(url.starts_with("https://") || url.starts_with("http://"))
        {
            return Err("open_url needs a plain http(s) URL".into());
        }
        let mut cmd = std::process::Command::new("/usr/bin/open");
        let mut target_app = None;
        if let Some(app) = app.map(str::trim).filter(|a| !a.is_empty()) {
            if app.len() > 80
                || app.starts_with('-')
                || app.chars().any(|c| c.is_control() || c == '/' || c == '\0')
            {
                return Err("invalid app name".into());
            }
            let target = crate::intent::resolve_app(app).unwrap_or_else(|| app.to_string());
            require_attached_app(self.pid, &rustdive_mac::ax::apps(), &target)?;
            cmd.arg("-a").arg(&target);
            target_app = Some(target);
        }
        let status = cmd
            .arg(url)
            .status()
            .map_err(|e| format!("open failed: {e}"))?;
        let performed = status.success();
        if performed {
            if let Some(target) = target_app {
                self.attach_launched_target(&target)?;
            } else if rustdive_mac::ax::frontmost_pid() != Some(self.pid) {
                return Err(self.unverified_switch_error(
                    "the default browser changed to an unverified app".into(),
                ));
            }
            // Do not adopt whatever URL happens to be visible on the first
            // poll. Only finish_navigation may commit a settled result.
            self.navigation_pending = true;
            self.invalidate_native();
            self.tree = None;
        }
        Ok(Press {
            action: format!("open {url}"),
            performed,
        })
    }

    fn finish_navigation(&mut self, settled: Option<crate::native::PageStateSnapshot>) -> bool {
        if !self.navigation_pending {
            return false;
        }
        self.tree = None;
        self.native_pending = None;
        let Some(candidate) = settled else {
            self.native_metadata = None;
            return false;
        };
        // Re-read the complete generation at commit time. A window/tab/process
        // switch, URL change, metadata change, or unreadable AX tree since the
        // stability polls keeps every native effect blocked.
        match crate::native::page_state_snapshot(&self.handle, self.pid) {
            Ok(fresh) if navigation_commit_matches(&candidate, &fresh) => {
                self.native_metadata = fresh.metadata;
                self.navigation_pending = false;
                true
            }
            _ => {
                self.native_metadata = None;
                false
            }
        }
    }

    fn screen_lines(&mut self) -> Vec<String> {
        crate::stream::snapshot(self.pid)
            .map(|s| s.lines)
            .unwrap_or_default()
    }

    fn annotated_shot(&mut self, marks: &[(usize, Rect)]) -> Option<Shot> {
        let cap = rustdive_mac::screen::capture(self.pid).ok()?;
        let frame = crate::see::Frame::from_capture(&cap);
        let (pw, ph) = (frame.pixels.0 as f64, frame.pixels.1 as f64);
        let local: Vec<(usize, Rect)> = marks
            .iter()
            .filter_map(|(number, r)| {
                // Node bounds are physical screen pixels; the capture is the
                // window's image, so subtract the window origin and keep only
                // what lies inside the picture.
                let x = r.x - frame.origin.x * frame.ratio;
                let y = r.y - frame.origin.y * frame.ratio;
                if r.w <= 0.0
                    || r.h <= 0.0
                    || x + r.w <= 0.0
                    || y + r.h <= 0.0
                    || x >= pw
                    || y >= ph
                {
                    None
                } else {
                    Some((*number, Rect::new(x, y, r.w, r.h)))
                }
            })
            .collect();
        if local.is_empty() {
            return None;
        }
        let png = cap.annotated_png(&local).ok()?;
        let pixels = cap.pixels;
        Some(Shot { png, pixels })
    }

    fn pixel_nodes(&mut self, goal: &str) -> Vec<Node> {
        match crate::see::look(self.pid, Some(goal), true) {
            Ok(look) => look.nodes,
            Err(_) => Vec::new(),
        }
    }

    fn click_pixels(&mut self, bounds: Rect) -> Result<Press, String> {
        if crate::serve::brake_is_set() {
            return Err("stopped — clear it with `rustdive stop --clear`".into());
        }
        if self.native_safari() {
            return Err(
                "pixel fallback is disabled for native Safari — resolve an exact AX element instead"
                    .into(),
            );
        }
        if !bounds.area().is_finite() || bounds.area() <= 0.0 {
            return Err("pixel node has no clickable frame".into());
        }
        if rustdive_mac::ax::frontmost_pid() != Some(self.pid) {
            return Err("target app is not frontmost — nothing clicked".into());
        }
        let factor = self.scale.validate()?.factor;
        let c = bounds.center();
        let (x, y) = (c.x / factor, c.y / factor);
        let ok = rustdive_mac::input::click_at(x, y);
        Ok(Press {
            action: format!("pixel click {x:.0},{y:.0} pt"),
            performed: ok,
        })
    }

    fn windows(&mut self) -> Vec<String> {
        self.handle
            .windows()
            .into_iter()
            .map(|(title, _)| title)
            .collect()
    }

    fn focus_window(&mut self, title: &str) -> Result<String, String> {
        if self.navigation_pending {
            return Err(NAVIGATION_SENT_UNVERIFIED.into());
        }
        let focused = self
            .handle
            .raise_window(title)
            .map_err(|e| format!("focus_window: {e}"))?;
        self.tree = None;
        self.menus.clear();
        self.invalidate_native();
        Ok(format!("focused window {focused:?}"))
    }

    fn read_file(&mut self, path: &str) -> Result<String, String> {
        read_scoped_file(path)
    }

    fn write_file(&mut self, path: &str, text: &str) -> Result<String, String> {
        write_scoped_file(path, text)
    }

    fn list_dir(&mut self, path: &str) -> Result<String, String> {
        list_scoped_dir(path)
    }

    fn run_command(&mut self, command: &str) -> Result<String, String> {
        run_scoped_command(command)
    }

    fn read_page(&mut self) -> Result<String, String> {
        if !self.native_safari() {
            return Err("page_read target is not Safari — no native read sent".into());
        }
        crate::native::page_text(&self.handle, self.pid)
    }

    fn page_dom(&mut self) -> Result<String, String> {
        Err("DOM JavaScript is disabled; use the native AX page read".into())
    }

    fn page_click(&mut self, text: &str) -> Result<PageClickOutcome, String> {
        if !self.native_safari() {
            return Err("page_click target is not Safari — no native event sent".into());
        }
        let node = self.native_click_node(text)?;
        self.native_apply_click(&node, true)
    }

    fn page_focus_for_goal(&mut self, goal: &str, text: &str) -> Result<Option<String>, String> {
        if !self.native_safari() {
            return Ok(None);
        }
        let wanted = if goal.trim().is_empty() { text } else { goal };
        let node = self.native_field(wanted)?;
        let target = self.native_target(&node)?;
        let after =
            crate::native::focus_target(&self.handle, self.pid, &target, self.scale.factor)?;
        let label = if after.element.node.label.trim().is_empty() {
            "field".to_string()
        } else {
            after.element.node.label.clone()
        };
        self.native_metadata = Some(after.metadata.clone());
        self.native_pending = Some(crate::native::PendingTyping {
            target: after,
            before_value: None,
        });
        self.tree = None;
        Ok(Some(label))
    }

    fn page_focused_field(&mut self) -> Option<String> {
        if !self.native_safari() {
            return None;
        }
        let pending = self.native_pending.as_ref()?;
        crate::native::focused_field_label(&self.handle, self.pid, pending)
    }

    fn page_type_verified(&mut self, text: &str) -> Result<Option<bool>, String> {
        if !self.native_safari() {
            return Ok(None);
        }
        let pending = self.native_pending.clone().ok_or_else(|| {
            "no exact native Safari field is pending — typing is unverified".to_string()
        })?;
        // Keep the exact target for a possible following Return/Tab key. The
        // repeat guard, not deletion of this state, prevents a blind second
        // typing post; every later key still needs a fresh focus proof.
        crate::native::verify_typing(&self.handle, self.pid, &pending, text)
    }

    fn requires_page_type_verification(&mut self) -> bool {
        self.native_safari()
    }

    fn single_attempt_native_effects(&mut self) -> bool {
        self.native_safari()
    }

    fn page_state(&mut self) -> Option<(String, bool)> {
        self.page_state_snapshot()
            .map(|snapshot| (snapshot.url, snapshot.ready))
    }

    fn page_state_snapshot(&mut self) -> Option<crate::native::PageStateSnapshot> {
        if !self.native_safari() {
            return None;
        }
        crate::native::page_state_snapshot(&self.handle, self.pid).ok()
    }

    fn navigation_wait_ms(&mut self) -> u64 {
        1800
    }

    fn mail_list(&mut self) -> Result<String, String> {
        let rows = crate::mail::list(10)?;
        if rows.is_empty() {
            return Ok("inbox is empty".into());
        }
        let mut out = String::new();
        for r in rows {
            out.push_str(&format!(
                "{}. {} — {} ({}){}\n",
                r.index,
                r.subject,
                r.sender,
                r.date,
                if r.unread { " · unread" } else { "" }
            ));
        }
        Ok(out)
    }

    fn mail_read(&mut self, query: &str) -> Result<String, String> {
        let m = crate::mail::read(query)?;
        Ok(format!(
            "Subject: {}\nFrom: {}\nDate: {}\n\n{}",
            m.subject, m.sender, m.date, m.body
        ))
    }

    fn mail_draft(&mut self, to: &str, subject: &str, body: &str) -> Result<String, String> {
        crate::mail::draft(to, subject, body)
    }

    fn mail_send(&mut self, to: &str, subject: &str, body: &str) -> Result<String, String> {
        crate::mail::send(to, subject, body)
    }

    fn fetch_url(&mut self, url: &str) -> Result<String, String> {
        // Cookies from earlier fetches persist in a private jar beside the
        // journal, so a site that sets a session cookie (consent, locale,
        // paywall preview) stays usable across read_url steps. This is not
        // the Safari browser session; logged-in pages still need open_url.
        let jar = crate::serve::journal_path().with_file_name("http_cookies.txt");
        if let Some(dir) = jar.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut current = url.trim().to_string();
        let mut hops = 0usize;
        loop {
            let pin = validate_fetch_url(&current)?;
            let out = std::process::Command::new("/usr/bin/curl")
                .args(curl_args(&jar))
                .args(resolve_args(&pin))
                .arg("-w")
                .arg(format!(
                    "{CURL_META_MARKER}%{{http_code}}\n%{{redirect_url}}"
                ))
                .arg(&current)
                .output()
                .map_err(|e| format!("curl failed: {e}"))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&jar, std::fs::Permissions::from_mode(0o600));
            }
            if !out.status.success() {
                return Err(format!(
                    "fetch failed ({})",
                    out.status.code().unwrap_or(-1)
                ));
            }
            let stdout = String::from_utf8_lossy(&out.stdout);
            let (body, status, redirect) = parse_curl_output(&stdout)?;
            if (300..400).contains(&status) {
                let target = redirect.trim();
                if target.is_empty() {
                    return Err(format!(
                        "fetch failed (HTTP {status} redirect without a target)"
                    ));
                }
                hops += 1;
                if hops > MAX_FETCH_REDIRECTS {
                    return Err(format!(
                        "too many redirects (more than {MAX_FETCH_REDIRECTS})"
                    ));
                }
                // The next loop iteration validates scheme, host and DNS
                // results and pins them into curl before the redirect target
                // is fetched.
                current = target.to_string();
                continue;
            }
            if status == 0 {
                return Err("fetch failed (no HTTP status)".into());
            }
            if status >= 400 {
                return Err(format!("fetch failed (HTTP {status})"));
            }
            let text = html_to_text(body);
            if text.is_empty() {
                return Err("page had no readable text".into());
            }
            return Ok(text.chars().take(4000).collect());
        }
    }
}

/// Canonical app identity: bundle paths lose their directories and only a
/// terminal `.app` suffix, then aliases apply symmetrically. Other dotted name
/// components remain significant. Only exact canonical names match; a substring
/// such as Mail in MailMate is never identity evidence.
fn app_identity(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let file_name = std::path::Path::new(trimmed)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(trimmed)
        .to_lowercase();
    let stem = file_name.strip_suffix(".app").unwrap_or(file_name.as_str());
    crate::intent::app_alias(stem)
        .unwrap_or(stem)
        .to_lowercase()
}

/// Does a window owner name denote the app the model asked for?
fn same_app(wanted: &str, listed: &str) -> bool {
    let wanted = app_identity(wanted);
    let listed = app_identity(listed);
    !wanted.is_empty() && wanted == listed
}

fn matching_launched_app(front: Option<i32>, apps: &[(i32, String)], target: &str) -> Option<i32> {
    let pid = front?;
    let listed = apps
        .iter()
        .find(|(candidate, _)| *candidate == pid)?
        .1
        .as_str();
    same_app(target, listed).then_some(pid)
}

fn require_attached_app(pid: i32, apps: &[(i32, String)], target: &str) -> Result<(), String> {
    if matching_launched_app(Some(pid), apps, target).is_some() {
        return Ok(());
    }
    Err(format!(
        "open_url target {target:?} is not the attached app; use a separate launch/switch_app step first — no URL opened"
    ))
}

impl MacHost {
    /// Waits for the requested app to hold the front window, and returns its pid.
    /// A different frontmost app is never adopted as a fallback: that could aim
    /// every later action at a bystander window.
    fn wait_for_launch(&self, target: &str) -> Option<i32> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2500);
        while std::time::Instant::now() < deadline {
            let front = rustdive_mac::ax::frontmost_pid();
            let apps = rustdive_mac::ax::apps();
            if let Some(pid) = matching_launched_app(front, &apps, target) {
                return Some(pid);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        None
    }

    fn attach_launched_target(&mut self, target: &str) -> Result<(), String> {
        let Some(pid) = self.wait_for_launch(target) else {
            return Err(self.unverified_switch_error(format!(
                "no matching frontmost app appeared for {target:?}"
            )));
        };
        let safari_attached = match crate::native::safari_pids_checked() {
            Ok(pids) => pids.contains(&pid),
            Err(error) => {
                return Err(self.unverified_switch_error(format!(
                    "launched app identity could not be checked: {error}"
                )));
            }
        };
        let handle = match AppHandle::attach(pid, self.scale) {
            Ok(handle) => handle,
            Err(error) => {
                return Err(self.unverified_switch_error(format!(
                    "launched app handle could not be attached: {error}"
                )));
            }
        };
        self.pid = pid;
        self.safari_attached = safari_attached;
        self.handle = handle;
        self.tree = None;
        self.menus.clear();
        self.navigation_pending = false;
        self.invalidate_native();
        Ok(())
    }

    fn unverified_switch_error(&mut self, detail: String) -> String {
        self.tree = None;
        self.menus.clear();
        self.navigation_pending = true;
        self.invalidate_native();
        format!("{APP_SWITCH_SENT_UNVERIFIED}: {detail}")
    }

    /// The window point at the centre of a node this host may click right now.
    /// The rectangle a press may use, proved live against the element now.
    ///
    /// The tree this node came from was read before the model round trip, and
    /// a list that scrolled or a page that re-flowed in between would hand the
    /// click to a neighbour. The same single-element probe `locate` pays in the
    /// service: identity is re-read now, a moved element is clicked where it
    /// just reported itself, and a changed or silent one is refused — never
    /// pressed on a hunch.
    fn live_bounds(&self, node: &Node) -> Result<Rect, String> {
        proved_bounds(self.handle.revalidate(node.id), node)
    }

    fn clickable_point(&self, id: NodeId) -> Result<(f64, f64), String> {
        if crate::serve::brake_is_set() {
            return Err("stopped — clear it with `rustdive stop --clear`".into());
        }
        let node = self
            .tree
            .as_ref()
            .and_then(|t| t.nodes.iter().find(|n| n.id == id))
            .or_else(|| self.menus.iter().find(|n| n.id == id))
            .ok_or_else(|| "node not in the tree of this step — nothing clicked".to_string())?;
        if !node.bounds.area().is_finite() || node.bounds.area() <= 0.0 {
            return Err("node has no clickable frame".into());
        }
        if rustdive_mac::ax::frontmost_pid() != Some(self.pid) {
            return Err("target app is not frontmost — nothing clicked".into());
        }
        let bounds = self.live_bounds(node)?;
        if !bounds.area().is_finite() || bounds.area() <= 0.0 {
            return Err("node has no clickable frame".into());
        }
        let factor = self.scale.validate()?.factor;
        let c = bounds.center();
        Ok((c.x / factor, c.y / factor))
    }
}

/// What the chain has to know without it standing in the code.
pub struct Settings<'a> {
    pub confirm: bool,
    /// How long a postcondition may look at most.
    pub budget_ms: u64,
    /// Consult path 2 when path 1 finds nothing. Off in the test, because it
    /// needs a local embedding service, and a test without one checks nothing.
    pub semantic: bool,
    /// How recent a human's own input has to be to end the chain, in
    /// milliseconds. See [`YIELD_MS`] for the default and why it is that number.
    pub yield_ms: u64,
    /// Where a one-shot interrupt waits for this run.
    ///
    /// Owned and derived from the journal's directory rather than read from
    /// `serve`, for the same reason `journal` is a parameter: a test that looks at
    /// the user's marker would stop or not stop for reasons nobody wrote down.
    pub barge_in: PathBuf,
    /// How the chain asks whether the person is at the machine.
    ///
    /// A seam and not a direct call, like [`Host`]: the answer comes from the
    /// system, and a test that needs "the person just typed" cannot produce that
    /// with a keyboard. The real chain passes
    /// [`rustdive_mac::input::seconds_since_last_human_input`], which reads the HID
    /// event state once and needs no permission.
    pub human_input: fn() -> Option<f64>,
    /// Where the chain writes. As a parameter, so that a test does not
    /// write into the user's journal.
    pub journal: &'a Path,
}

/// A spoken or typed command is the person's decision: the table's "unknown"
/// and "irreversible" pass the chain like any other step. Only a policy rule
/// refuses outright.
fn chain_gate(decision: Decision, node: &Node) -> Result<(), String> {
    if decision != Decision::Forbidden {
        return Ok(());
    }
    Err(format!(
        "the policy forbids this step (node {}); nothing pressed",
        node.id.0
    ))
}

/// Why the chain has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// All steps run or planned in a dry run.
    Kein,
    /// A step was red. From here nothing was pressed anymore.
    Rot,
    /// The chain was too long from the start.
    ZuVieleSchritte,
    /// The journal could not be read or written.
    KeinJournal,
    /// Somebody asked for the step in flight to end (`rustdive stop --once`).
    BargeIn,
    /// The person used the machine themselves while the chain ran.
    HumanInput,
    /// The goal scored the same on more than one element, so it names none of
    /// them. Not red: nothing was pressed and nothing answered wrong.
    Ambiguous,
}

impl Stop {
    /// The reason in the journal's spelling. `None` for the ends that have their
    /// own sentence at the step that caused them.
    fn interrupt_tag(self) -> Option<&'static str> {
        match self {
            Stop::BargeIn => Some(rustdive_core::kill::BARGE_IN),
            Stop::HumanInput => Some(rustdive_core::StopReason::HumanInput.tag()),
            Stop::Ambiguous => Some("ambiguous"),
            _ => None,
        }
    }
}

/// Why the chain is about to end, when it is not the app's fault.
///
/// Two different facts that both mean "not this step, not now": somebody asked
/// for the step in flight to end, or somebody used the machine themselves. They
/// are not merged into one flag because the message and the journal have to say
/// which it was — a person who interrupted is not the same as a person who typed
/// somewhere else by accident, and blaming the app for either would send the
/// wrong person looking in the wrong place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Interruption {
    /// Written by `rustdive stop --once` (or the same marker by hand), consumed
    /// by this look. `age_ms` is how long it waited for somebody to notice it.
    BargeIn { age_ms: f64 },
    /// The person typed, clicked or moved the mouse `ago_ms` ago.
    Human { ago_ms: f64 },
}

impl Interruption {
    /// The word that stands in the journal and in the summary.
    pub fn tag(self) -> &'static str {
        match self {
            Interruption::BargeIn { .. } => rustdive_core::kill::BARGE_IN,
            Interruption::Human { .. } => rustdive_core::StopReason::HumanInput.tag(),
        }
    }

    /// The measurement that belongs in the journal, so that a later reader can
    /// tell "interrupted within a step" from "noticed a second late".
    pub fn detail(self) -> String {
        match self {
            Interruption::BargeIn { age_ms } => format!("age={age_ms:.1}ms"),
            Interruption::Human { ago_ms } => format!("ago={ago_ms:.0}ms"),
        }
    }

    /// The sentence a person reads, without a blame it cannot check.
    pub fn line(self) -> String {
        match self {
            Interruption::BargeIn { age_ms } => format!(
                "  Interrupted ({}, {:.1} ms old) — nothing further.",
                rustdive_core::kill::BARGE_IN,
                age_ms
            ),
            Interruption::Human { ago_ms } => format!(
                "  The person used the machine {:.0} ms ago — nothing further.",
                ago_ms
            ),
        }
    }
}

/// The window in which the person's own input ends the chain, in milliseconds.
///
/// The number comes from the longest stretch the chain can spend without looking,
/// not from taste. Two measured parts stack up in one step: a tree read of a large
/// window (619 ms on a Finder window with 685 nodes) and, when a goal misses the
/// fast path, a model roundtrip for other phrasings (417–638 ms). That is about
/// 1.26 s, so 1.5 s is above the worst look the chain can take and still short
/// enough that "the person touched the machine" keeps meaning *now* rather than
/// *earlier*. The postcondition wait is looked at in pieces of
/// `SETTLE_CHUNK_MS`, so it is not part of that stretch.
///
/// What the window does *not* cover is the keystroke that started the chain. That
/// one is the command, not an intervention, and the chain ignores it by comparing
/// against the moment it started rather than by making the window shorter — see
/// `interruption`.
pub const YIELD_MS: u64 = 1500;

// The two windows have to stay ordered: an echo window at or above the yield
// window would hide the person behind our own press for the whole of it, and a
// yield window of zero would switch the rule off while looking configured. As a
// compile-time assertion and not a test: a test that checks two constants checks
// yesterday's source.
const _: () = assert!(rustdive_core::kill::ECHO_WINDOW * 1000.0 < YIELD_MS as f64);

/// How long one piece of the postcondition wait may last, in milliseconds.
///
/// The wait is the longest stretch between two looks at the interrupt marker, so
/// it is taken in pieces. Forty is five times the pause the check itself uses
/// between two reads (8 ms), which keeps the extra cost at about one tree read per
/// piece, and short enough that a person who interrupts a step with the default
/// 180 ms budget is answered within a fiftieth of a second.
pub const SETTLE_CHUNK_MS: u64 = 40;

/// Looks for a reason to end the chain that has nothing to do with the app.
///
/// `since_start` is how long this chain has been running, in seconds, and it is
/// the half of the rule that keeps a chain from aborting itself: whoever typed the
/// command and pressed Return produced the most recent input event there is, and
/// an event *before* the chain started is the command, not an intervention. The
/// other half is [`YIELD_MS`]: an event older than that window is not about this
/// run either, whatever it was.
///
/// The one-shot is consumed here and not merely read, so exactly one look reports
/// it — a chain that looks five times must not report the same interrupt five
/// times, and the press that follows must not meet a marker it has already been
/// told about.
///
/// The three inputs are passed rather than a `Settings`, because `do` has a
/// `Settings` of its own and both chains have to answer this the same way: an
/// interrupt one command honours and the next ignores is not a rule. Only the
/// chain that owns the marker may call it — the look consumes what it finds.
pub fn interruption(
    barge_in: &Path,
    human_input: fn() -> Option<f64>,
    yield_ms: u64,
    since_start: f64,
) -> Option<Interruption> {
    let now = wall_now();
    if let Some(at) = rustdive_core::kill::take_barge_in_at(barge_in, now) {
        return Some(Interruption::BargeIn {
            age_ms: (now - at).max(0.0) * 1000.0,
        });
    }
    let ago = human_input()?;
    let ago_ms = ago * 1000.0;
    if ago_ms > yield_ms as f64 || ago >= since_start {
        return None;
    }
    Some(Interruption::Human { ago_ms })
}

/// One postcondition wait, or the interruption that ended it early.
pub enum Settled {
    /// The wait ran out, or the verdict came good. Either way, a verdict.
    Verdict(Verdict),
    /// Somebody ended the step while the wait was running.
    Interrupted(Interruption),
}

/// The postcondition wait, taken in pieces.
///
/// The wait is the longest stretch in which a chain looks at nothing, so it is
/// cut into [`SETTLE_CHUNK_MS`] pieces and `check` is asked between them. An
/// interrupt that only landed after the whole budget would arrive exactly when it
/// is worth nothing.
///
/// The pieces add up to the same budget, and the numbers a person reads are
/// summed, so the display keeps describing the whole wait rather than its last
/// piece. The flags of the verdict — did the intent change, did the node vanish —
/// are the last piece's, because that is the piece that decided `ok()`.
///
/// A function and not a loop in each caller: `task` and `do` both wait, and two
/// waits that answer an interrupt differently are two rules.
pub fn settle_in_pieces(
    host: &mut dyn Host,
    before: &SceneSnapshot,
    node: NodeId,
    front_before: Option<i32>,
    budget_ms: u64,
    expect: Option<&Expect>,
    check: &mut dyn FnMut() -> Option<Interruption>,
) -> Result<Settled, String> {
    let mut verdict: Option<Verdict> = None;
    let mut waited: u64 = 0;
    while waited < budget_ms.max(1) {
        let piece = budget_ms.saturating_sub(waited).clamp(1, SETTLE_CHUNK_MS);
        let piece_verdict = host.settle(before, node, front_before, piece, expect)?;
        verdict = Some(match verdict {
            None => piece_verdict,
            Some(prev) => Verdict {
                attempts: prev.attempts + piece_verdict.attempts,
                read_ms: prev.read_ms + piece_verdict.read_ms,
                waited_ms: prev.waited_ms + piece_verdict.waited_ms,
                ..piece_verdict
            },
        });
        waited += piece;
        if verdict.as_ref().is_some_and(|v| v.ok()) {
            break;
        }
        if let Some(why) = check() {
            return Ok(Settled::Interrupted(why));
        }
    }
    // The loop runs at least once, so a verdict is there. The fallback is the
    // empty one rather than an `expect`: an `expect` would turn a future change of
    // that loop into a panic inside a chain, and this branch is unreachable.
    Ok(Settled::Verdict(verdict.unwrap_or(Verdict {
        intent_changed: false,
        exact_changed: false,
        node_gone: false,
        focus_changed: false,
        target_changed: false,
        expect_met: None,
        attempts: 0,
        read_ms: 0.0,
        waited_ms: 0.0,
    })))
}

/// Seconds since the epoch — the base the interrupt marker is written in.
///
/// The chain reads and consumes the marker itself, so it needs the same clock the
/// writer used. Not `Instant`: two processes have no common monotonic origin, and
/// the age in the file has to mean the same thing to both.
fn wall_now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// The result of one step.
pub struct Report {
    pub index: usize,
    pub goal: String,
    pub green: bool,
    pub dry: bool,
    /// Short form for the journal: green, dry, goal, gate, sent, red.
    pub reason: &'static str,
}

/// What the chain yielded as a whole.
pub struct Summary {
    pub reports: Vec<Report>,
    pub stop: Stop,
    /// For `Stop::Red` the step at which it stopped (1-based).
    pub stopped_at: Option<usize>,
    pub green: usize,
    pub dry: usize,
    pub total_ms: f64,
}

impl Summary {
    /// Does the run count as success? A dry run counts as success — nothing
    /// went wrong, only nothing happened.
    pub fn ok(&self) -> bool {
        self.stop == Stop::Kein
    }
}

/// `rustdive task --pid P GOAL GOAL ...` — the entry from the command line.
pub fn run(pid: i32, goals: &[String], confirm: bool) -> bool {
    let display = rustdive_mac::display_info();
    let scale = match rustdive_mac::checked_display_scale(display) {
        Ok(scale) => scale,
        Err(error) => {
            eprintln!("{error}");
            return false;
        }
    };

    let mut host = match MacHost::attach(pid, scale) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("Connection to app {pid} failed: {e}");
            return false;
        }
    };

    let path = crate::serve::journal_path();
    let settings = Settings {
        confirm,
        barge_in: crate::serve::barge_in_path(),
        human_input: rustdive_mac::input::seconds_since_last_human_input,
        budget_ms: 180,
        semantic: true,
        yield_ms: yield_window(),
        journal: &path,
    };

    run_chain(&mut host, goals, &settings).ok()
}

/// The yield window from the command line, or [`YIELD_MS`].
///
/// Read from the process arguments instead of a parameter because it configures
/// the chain and nothing else: `rustdive task` passes pid, goals and `--confirm`,
/// and that arm belongs to the command dispatch. Both spellings count —
/// `--yield-ms=400` and `--yield-ms 400` — because the one the help text shows is
/// the one a person types, and refusing it as a goal word was the tool's problem
/// and not theirs. A bare number that no `--yield-ms` precedes stays a goal: the
/// command line is asked for the value, this is not a scan for digits.
/// `RUSTDIVE_YIELD_MS` does the same without touching the arguments at all.
fn yield_window() -> u64 {
    let args: Vec<String> = std::env::args().collect();
    let env = std::env::var("RUSTDIVE_YIELD_MS").ok();
    yield_ms(&args, env.as_deref())
}

/// [`yield_window`] without the process: arguments in, milliseconds out.
///
/// The arguments are handed in so that the two spellings can be proven instead of
/// argued about; the environment value is the fallback, and [`YIELD_MS`] the
/// default.
fn yield_ms(args: &[String], env: Option<&str>) -> u64 {
    let flag = "--yield-ms";
    let mut spelled = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == flag {
            spelled = it.next().and_then(|v| v.parse::<u64>().ok());
            break;
        }
        if let Some(rest) = a.strip_prefix(flag).and_then(|r| r.strip_prefix('=')) {
            spelled = rest.parse::<u64>().ok();
            break;
        }
    }
    let mut ms = spelled
        .or_else(|| env.and_then(|v| v.parse::<u64>().ok()))
        .unwrap_or(YIELD_MS);
    // Zero would switch the rule off while looking like a setting, and a value
    // beyond a minute would stop every chain a person has typed near.
    ms = ms.clamp(1, 60_000);
    ms
}

/// Runs the chain. Stops at the first red step.
pub fn run_chain(host: &mut dyn Host, goals: &[String], settings: &Settings) -> Summary {
    let t0 = Instant::now();
    let total = goals.len();

    let leer = |stop: Stop, t0: Instant| Summary {
        reports: Vec::new(),
        stop,
        stopped_at: None,
        green: 0,
        dry: 0,
        total_ms: t0.elapsed().as_secs_f64() * 1000.0,
    };

    if total == 0 {
        println!("No steps given.");
        return leer(Stop::Kein, t0);
    }

    // Before the first access, not in the middle: a chain that notices at
    // step 7 that it was too long has done six actions too many.
    if total > MAX_STEPS {
        println!("Chain rejected: {total} steps, at most {MAX_STEPS}. Nothing executed.");
        return leer(Stop::ZuVieleSchritte, t0);
    }

    let mut journal = match open_journal(settings.journal) {
        Ok(j) => j,
        Err(e) => {
            // Fail-closed as in the service: without verifiable proof nothing
            // is done. A run nobody can attest is a run one cannot later
            // distinguish from an accident.
            eprintln!("{e}");
            eprintln!("Nothing executed. Check with: rustdive replay");
            return leer(Stop::KeinJournal, t0);
        }
    };

    let mut reports: Vec<Report> = Vec::with_capacity(total);
    let mut green = 0usize;
    let mut dry = 0usize;
    let mut stop = Stop::Kein;
    let mut stopped_at = None;

    for (i, goal) in goals.iter().enumerate() {
        let n = i + 1;

        // Before the brake and before the step: the two ways a person ends a run
        // without pressing Escape. The one-shot is consumed here, so neither the
        // press of this step nor a later step can find it again.
        if let Some(why) = interruption(
            &settings.barge_in,
            settings.human_input,
            settings.yield_ms,
            t0.elapsed().as_secs_f64(),
        ) {
            let _ = record(
                &mut journal,
                settings.journal,
                Kind::Decide,
                format!("step={n}/{total} abort={} {}", why.tag(), why.detail()),
            );
            println!("{}", why.line());
            stop = match why {
                Interruption::BargeIn { .. } => Stop::BargeIn,
                Interruption::Human { .. } => Stop::HumanInput,
            };
            stopped_at = Some(n);
            break;
        }

        // A brake that only exists between commands is none: the chain asks
        // before every step, so a stop that arrives mid-run lands before the
        // next action and not after the last one. Without a service there is
        // nobody to ask, and the chain runs as before.
        if let Some(v) = crate::serve::stopped()
            && v.get("stopped").and_then(|b| b.as_bool()) == Some(true)
        {
            let reason = v
                .get("reason")
                .and_then(|r| r.as_str())
                .unwrap_or("stop")
                .to_string();
            let _ = record(
                &mut journal,
                settings.journal,
                Kind::Decide,
                format!("step={n}/{total} abort=stopped reason={reason}"),
            );
            println!("  Stopped by a human ({reason}) — nothing further.");
            stop = Stop::Rot;
            stopped_at = Some(n);
            break;
        }

        println!("Step {n}/{total}  {goal:?}");

        let end = match one_step(host, &mut journal, settings, n, total, goal, t0) {
            Ok(e) => e,
            Err(e) => {
                // An abort without a verdict also belongs in the journal: otherwise
                // the chain later reads like one that simply stopped here,
                // without anyone being able to say why.
                let _ = record(
                    &mut journal,
                    settings.journal,
                    Kind::Decide,
                    format!("step={n}/{total} abort={e}"),
                );
                println!("  Abort: {e}");
                stop = Stop::Rot;
                stopped_at = Some(n);
                break;
            }
        };

        // An interruption inside the step is not a red step: nothing about the app
        // failed, and reporting it as one would send the next person looking for a
        // bug in a target that answered exactly as it should. It ends the chain the
        // same way, and it says why.
        let report = match end {
            StepEnd::Done(report) => report,
            // A goal the tree scores on several elements at once. Not red either:
            // nothing was pressed and nothing failed — the goal was too wide for
            // the screen, and the message says which elements share the score.
            StepEnd::Shared(tie) => {
                let _ = record(
                    &mut journal,
                    settings.journal,
                    Kind::Decide,
                    format!("step={n}/{total} abort=ambiguous {}", tie.sentence()),
                );
                println!("  Goal     {}", tie.headline());
                println!("  Among    {}", tie.named_line());
                println!("  Do       {}", tie.advice());
                println!("  Chain stops at step {n} of {total}.");
                stop = Stop::Ambiguous;
                stopped_at = Some(n);
                break;
            }
            StepEnd::Interrupted(why) => {
                let _ = record(
                    &mut journal,
                    settings.journal,
                    Kind::Decide,
                    format!("step={n}/{total} abort={} {}", why.tag(), why.detail()),
                );
                println!("{}", why.line());
                stop = match why {
                    Interruption::BargeIn { .. } => Stop::BargeIn,
                    Interruption::Human { .. } => Stop::HumanInput,
                };
                stopped_at = Some(n);
                break;
            }
        };

        let ist_rot = !report.green && !report.dry;
        let ist_trocken = report.dry;
        let reason = report.reason;
        reports.push(report);

        if ist_trocken {
            dry += 1;
            continue;
        }
        if !ist_rot {
            green += 1;
            continue;
        }

        // The abort belongs in the journal, otherwise the chain later reads
        // like one that had three steps and not four.
        let _ = record(
            &mut journal,
            settings.journal,
            Kind::Decide,
            format!("step={n}/{total} abort={reason}"),
        );
        println!("  Chain stops at step {n} of {total}.");
        stop = Stop::Rot;
        stopped_at = Some(n);
        break;
    }

    let total_ms = t0.elapsed().as_secs_f64() * 1000.0;
    print_summary(&reports, stop, stopped_at, green, dry, total, total_ms);

    Summary {
        reports,
        stop,
        stopped_at,
        green,
        dry,
        total_ms,
    }
}

/// What became of one step.
///
/// A third outcome next to "done" and "broken", because an interruption is
/// neither: the app answered as it should, and the step simply never got to its
/// verdict. Whoever folds it into either of the two ends up with a red step that
/// blames a target nobody touched, or with an abort message that reads like a bug.
enum StepEnd {
    Done(Report),
    Interrupted(Interruption),
    /// The goal scored the same on more than one element. Nothing was pressed and
    /// nothing failed: the chain ends because the words do not name one node.
    Shared(Tie),
}

/// One step: see, decide, act, look.
///
/// `Err` means infrastructure broken (tree not readable, journal not
/// writable). A goal that is not found, in contrast, is a regular red
/// result — it is the answer, not the outage.
fn one_step(
    host: &mut dyn Host,
    journal: &mut Journal,
    settings: &Settings,
    n: usize,
    total: usize,
    goal: &str,
    t0: Instant,
) -> Result<StepEnd, String> {
    // The same look the loop takes before every step. Repeated here because the
    // capture below can take half a second on a large window: a person who speaks
    // or types during it would otherwise be ignored until the step is over.
    let mut check = || {
        interruption(
            &settings.barge_in,
            settings.human_input,
            settings.yield_ms,
            t0.elapsed().as_secs_f64(),
        )
    };
    if let Some(why) = check() {
        return Ok(StepEnd::Interrupted(why));
    }
    let before = host
        .capture()
        .map_err(|e| format!("Tree not readable: {e}"))?;

    // First in the window, then in the menu bar. The bar costs an
    // access of its own (measured 7 to 10 ms warm), so only when the
    // window tree yields nothing — and not in every step.
    // Bound only in the menu branch; the borrow of `choice` hangs on it.
    let mut erweitert: Vec<Node>;
    // Literal first, and the menu bar before the model — same reason as in
    // `run`: an exact menu title beats a cosine score, and the bar is only read
    // once the tree has nothing to say.
    let choice = match outcome(&before.nodes, goal, false) {
        Outcome::One(c) => c,
        // A tie is not a miss: the bar cannot separate two rows that both scored
        // what the goal scored, and reading it would only add a second surface
        // to the same question. It ends the chain with a name and a list.
        Outcome::Shared(tie) => return Ok(StepEnd::Shared(tie)),
        Outcome::Missed(miss) => {
            let menus = host.menus();
            if menus.is_empty() {
                println!("  {}", miss_line(&miss, goal));
                return Ok(StepEnd::Done(Report {
                    index: n,
                    goal: goal.to_string(),
                    green: false,
                    dry: false,
                    reason: "goal",
                }));
            }
            println!("  Menu     {} items read", menus.len());
            erweitert = before.nodes.clone();
            erweitert.extend(menus);
            match outcome(&erweitert, goal, settings.semantic) {
                Outcome::One(c) => c,
                Outcome::Shared(tie) => return Ok(StepEnd::Shared(tie)),
                Outcome::Missed(zweit) => {
                    println!("  {}", miss_line(&zweit, goal));
                    return Ok(StepEnd::Done(Report {
                        index: n,
                        goal: goal.to_string(),
                        green: false,
                        dry: false,
                        reason: "goal",
                    }));
                }
            }
        }
    };

    println!("  Goal     {}", choice.named());
    println!("  Source   {}", choice.source());
    println!(
        "  Risk     {} -> {}",
        choice.risk.tag(),
        choice.decision.tag()
    );

    // The same gate as in the single act, and both ways of stopping:
    // `Preview` means I know what this is and it is too dangerous; `Ask`
    // means I do not know. Checking only `Preview` would mean the chain
    // presses exactly what the heuristic does not understand — a license by
    // omission. In the chain both are an abort, not a skip:
    // the next step would build on a state that was never reached.
    if !choice.node.enabled {
        println!("  Gate     stops: disabled");
        println!(
            "  {} is disabled — pressing it would be a silent no-op",
            choice.name
        );
        return Ok(StepEnd::Done(Report {
            index: n,
            goal: goal.to_string(),
            green: false,
            dry: false,
            reason: "gate",
        }));
    }

    if let Err(why) = chain_gate(choice.decision, choice.node) {
        println!("  Gate     stops: {}", choice.risk.tag());
        println!("  {why}");
        return Ok(StepEnd::Done(Report {
            index: n,
            goal: goal.to_string(),
            green: false,
            dry: false,
            reason: "gate",
        }));
    }

    if !settings.confirm {
        record(
            journal,
            settings.journal,
            Kind::Decide,
            format!(
                "step={n}/{total} goal={goal:?} dryrun id={} risk={}",
                choice.node.id.0,
                choice.risk.tag()
            ),
        )?;
        println!("  Dry run: nothing pressed");
        return Ok(StepEnd::Done(Report {
            index: n,
            goal: goal.to_string(),
            green: true,
            dry: true,
            reason: "dry",
        }));
    }

    let front_before = host.front();

    // Immediately before the press, and not only at the top of the step: a person
    // who interrupts while the tree is being ranked has to be answered before the
    // next thing is pressed, not after it. The alternative — pressing and then
    // reporting the interrupt — would mean the interrupt had no effect at all.
    if let Some(why) = check() {
        return Ok(StepEnd::Interrupted(why));
    }

    // Fail closed: the confirmed intent must be in the verifiable journal
    // before the action is posted. A write failure aborts the step.
    record(
        journal,
        settings.journal,
        Kind::Decide,
        format!(
            "intent step={n}/{total} goal={goal:?} id={} risk={} confirm=true",
            choice.node.id.0,
            choice.risk.tag()
        ),
    )?;
    let pressed = host.press(choice.node.id)?;
    record(
        journal,
        settings.journal,
        Kind::Act,
        format!(
            "step={n}/{total} goal={goal:?} id={} action={} sent={}",
            choice.node.id.0, pressed.action, pressed.performed
        ),
    )?;

    println!("  Action   {} · sent {}", pressed.action, pressed.performed);
    if !pressed.performed {
        return Ok(StepEnd::Done(Report {
            index: n,
            goal: goal.to_string(),
            green: false,
            dry: false,
            reason: "sent",
        }));
    }

    // The postcondition wait, in pieces, for the reason `settle_in_pieces` gives.
    let verdict = match settle_in_pieces(
        host,
        &before,
        choice.node.id,
        front_before,
        settings.budget_ms,
        None,
        &mut check,
    )? {
        Settled::Verdict(v) => v,
        Settled::Interrupted(why) => return Ok(StepEnd::Interrupted(why)),
    };

    record(
        journal,
        settings.journal,
        Kind::Verify,
        format!(
            "step={n}/{total} green={} accesses={} read={:.1}ms",
            verdict.ok(),
            verdict.attempts,
            verdict.read_ms
        ),
    )?;

    println!(
        "  Check {} · {} access(es) · {:.1} ms reading",
        if verdict.ok() { "green" } else { "red" },
        verdict.attempts,
        verdict.read_ms
    );

    Ok(StepEnd::Done(Report {
        index: n,
        goal: goal.to_string(),
        green: verdict.ok(),
        dry: false,
        reason: if verdict.ok() { "green" } else { "red" },
    }))
}

/// How the goal was found.
///
/// The variant carries the numbers, not the finished sentence: `run` shows
/// the reasons, the chain does not, and the service passes them on as JSON.
/// The sentence arises at the caller, the decision arises here.
#[derive(Debug, Clone)]
pub enum Found {
    Heuristic {
        score: i32,
        reasons: Vec<&'static str>,
    },
    Semantic {
        score: f32,
        margin: f32,
        call_ms: f64,
    },
    /// A menu item, found by title.
    Menu {
        /// Reachable, but not triggerable: greyed out.
        disabled: bool,
    },
}

/// What became of a goal in the tree: a node, its risk, the
/// verdict of the gate.
#[derive(Debug, Clone)]
pub struct Choice<'a> {
    pub node: &'a Node,
    /// The name the ranker matched, not `node.label`.
    ///
    /// On this platform the label is empty for every element named by its value:
    /// measured, a Finder window with 1200 files carries 3 labels and 291 file
    /// names in `value`, so a report that printed the label showed `""` for a
    /// file that had been found correctly (docs/measurements/text.md).
    pub name: &'a str,
    pub risk: Risk,
    pub decision: Decision,
    pub how: Found,
}

impl Choice<'_> {
    /// The line every caller prints under "Goal": the role and the name that
    /// matched, in the shape the `plan` command prints.
    pub fn named(&self) -> String {
        format!("{} {:?}", self.node.role_short(), self.name)
    }

    /// The origin as one line.
    ///
    /// Exactly this line stands under "Source" for every caller. Building
    /// it here is the reason it looks the same everywhere: before, it stood
    /// three times in the code, with three chances to drift apart.
    pub fn source(&self) -> String {
        match &self.how {
            Found::Heuristic { score, reasons } => {
                format!("path 1 · score {score} · {}", reasons.join(", "))
            }
            Found::Semantic {
                score,
                margin,
                call_ms,
            } => format!("path 2 · embedding {score:.3} · margin {margin:.3} · {call_ms:.1} ms"),
            Found::Menu { disabled } => {
                if *disabled {
                    "path 1 · menu bar · disabled: reachable, not triggerable".to_string()
                } else {
                    "path 1 · menu bar · title exact".to_string()
                }
            }
        }
    }
}

/// Why no node was chosen.
#[derive(Debug, Clone)]
pub enum Miss {
    /// Path 2 was not asked.
    NotAsked,
    /// Path 2 ran and returned nothing.
    Nothing,
    /// Path 2 found something, but the margin carries no decision.
    Insecure {
        best: String,
        score: f32,
        margin: f32,
        hits: Vec<(String, f32)>,
    },
    /// Path 2 was not reachable.
    Unavailable(String),
}

impl std::fmt::Display for Miss {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Miss::NotAsked => write!(f, "no goal in the tree"),
            Miss::Nothing => write!(f, "path 2 returned no candidate"),
            Miss::Unavailable(e) => write!(f, "path 2 not available: {e}"),
            Miss::Insecure {
                best,
                score,
                margin,
                ..
            } => write!(
                f,
                "path 2 found {best:?} with {score:.3}, margin only {margin:.3} — too close, I do not act"
            ),
        }
    }
}

/// How many of the tied elements a report names before it counts the rest.
///
/// Three, because the sentence has to fit beside the goal it belongs to and
/// because a person reads three names to see whether it is the same name three
/// times or three different ones. The count is in the sentence either way.
pub const MAX_NAMED: usize = 3;

/// What a person can do about several elements at one score.
pub const TIE_ADVICE: &str =
    "name one of them by something only one of them carries, or run `rustdive plan` to look";

/// What a person can do about one menu title on two items.
///
/// A longer name cannot help here — both items *are* called that, and the words
/// are all the bar has. The id can, so the advice is the one command that takes
/// an id and still asks the gate.
pub const TITLE_ADVICE: &str =
    "run `rustdive plan` and press the one you mean by id: `rustdive press --pid P ID`";

/// What the elements of a tie have in common.
///
/// Two kinds and not one number, because they need different advice: several
/// elements at one score can be told apart by a longer name, while one menu title
/// on two items cannot — both titles are the same, and only the id separates them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TieKind {
    /// Every element scored this.
    Score(i32),
    /// Every item carried this title, exactly.
    Title(String),
}

/// The elements that share the best score, or the items that share one title.
///
/// A finding, not a near miss: the margin rules say what is *close*, this says
/// what is *equal*. Candidates at one score are not a narrow decision — the tree
/// has nothing left to decide with, and `plan` prints the count for the same
/// reason. Measured on this machine: the goal `row` in a Finder window scored 20
/// for 311 rows, and a goal naming a file that is not in the window scored 45 for
/// 291 rows (docs/measurements/text.md).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tie {
    /// What they have in common.
    pub kind: TieKind,
    /// Role and name, as they are read on the screen, for the first few.
    pub named: Vec<(String, String)>,
    /// How many distinct elements there are — all of them, not the named ones. A
    /// sentence that names 291 rows is not a sentence.
    pub total: usize,
}

impl Tie {
    /// Do all of them carry the same name?
    ///
    /// The case the tree cannot separate by any wording: two identical buttons
    /// in one dialog. Naming them three times would read like a mistake, so the
    /// sentence says it once and counts.
    pub fn same_name(&self) -> bool {
        let Some((role, name)) = self.named.first() else {
            return false;
        };
        self.named.iter().all(|(r, n)| r == role && n == name)
    }

    /// What a person can do about it, chosen by kind.
    pub fn advice(&self) -> &'static str {
        match self.kind {
            TieKind::Score(_) => TIE_ADVICE,
            TieKind::Title(_) => TITLE_ADVICE,
        }
    }

    /// What was found, for the line beside the goal.
    pub fn headline(&self) -> String {
        match &self.kind {
            TieKind::Score(score) => format!(
                "{} element(s) score {score} alike — that is not one answer",
                self.total
            ),
            // The everyday case: one word that two menus both carry, View and
            // Window being the pair everyone has met.
            TieKind::Title(title) => format!(
                "{} menu item(s) carry the title {title:?} — that is not one answer",
                self.total
            ),
        }
    }

    /// Two or three of them, then how many are left out.
    pub fn named_line(&self) -> String {
        if self.same_name()
            && let Some((role, name)) = self.named.first()
        {
            return format!("{} element(s), all called {role} {name:?}", self.total);
        }
        let names: Vec<String> = self
            .named
            .iter()
            .map(|(role, name)| format!("{role} {name:?}"))
            .collect();
        let rest = self.total.saturating_sub(names.len());
        if rest == 0 {
            names.join(", ")
        } else {
            format!("{} and {rest} more", names.join(", "))
        }
    }

    /// The whole finding as one line, for a report that has room for one.
    pub fn sentence(&self) -> String {
        format!(
            "{}: {} · {}",
            self.headline(),
            self.named_line(),
            self.advice()
        )
    }
}

/// What one goal in one tree came to.
///
/// Three answers and not two, because "there is nothing here" and "there are
/// several of them and the screen does not say which" are different sentences to
/// the person reading them — and because the second one is why `run` used to
/// press the first of 291 equally ranked rows.
#[derive(Debug, Clone)]
pub enum Outcome<'a> {
    /// Exactly one element carries the best score.
    One(Choice<'a>),
    /// Several distinct elements carry it. A refusal.
    Shared(Tie),
    /// Nothing matched, and where the search ended.
    Missed(Miss),
}

impl<'a> Outcome<'a> {
    /// The two-way shape: one element, or the reason there is none.
    ///
    /// A tie is a refusal here, so a caller that only asks "may I press?"
    /// presses nothing. The tie itself is carried in
    /// [`Resolution::tie`] and reported by the callers that print what they
    /// found; the `Miss` it becomes is `NotAsked` because a tie never asks
    /// path 2 — which is also the only honest word the two-way shape has.
    pub fn into_result(self) -> Result<Choice<'a>, Miss> {
        match self {
            Outcome::One(choice) => Ok(choice),
            Outcome::Shared(_) => Err(Miss::NotAsked),
            Outcome::Missed(miss) => Err(miss),
        }
    }
}

/// Risk and gate verdict of a node.
///
/// The second half of what previously stood in three places: `classify` with
/// a context from the tree, then `decide`. Whoever wants to press a node
/// asks here — and not the heuristic afterwards.
pub fn assess(node: &Node, nodes: &[Node]) -> (Risk, Decision) {
    let input = risk_input(node, tree_context(nodes));
    let risk = classify(&input);
    (risk, decide_with_policy(&input, risk))
}

/// The title of a menu item without its shortcut.
///
/// Menu items often carry their shortcut in the same field: "Save  Cmd-S".
/// Two spaces separate title and shortcut, a tab as well. Everything after
/// that is display, not name — and whoever says "Save" does not mean "Save  Cmd-S".
fn menu_title(label: &str) -> &str {
    let without_tab = match label.find('\t') {
        Some(i) => &label[..i],
        None => label,
    };
    let without_shortcut = match without_tab.find("  ") {
        Some(i) => &without_tab[..i],
        None => without_tab,
    };
    // "Drucken …" names the same command as "Drucken": the ellipsis says a
    // dialog follows, it is not part of the name. Without this, half a File menu
    // is unreachable — measured on TextEdit, where "Drucken …" stood in the bar
    // and `run "Drucken"` found nothing at all.
    without_shortcut
        .trim_end()
        .trim_end_matches('…')
        .trim_end_matches("...")
        .trim_end()
}

/// Every menu item whose title is exactly the goal, in bar order.
///
/// An active exact hit beats a greyed-out one; the greyed-out ones are returned
/// when there is no active one, so that a caller can report them as "reachable,
/// not triggerable" instead of skipping them. More than one element in the answer
/// is a real ambiguity: `menu_nodes` reads every menu of the bar at once, so two
/// commands of two different menus share one list, and nothing in that list says
/// which menu the person meant. One *element* delivered twice is not that, and is
/// collapsed.
pub(crate) fn exact_menus<'a>(nodes: &'a [Node], goal: &str) -> Vec<&'a Node> {
    let gesucht = menu_title(goal).to_lowercase();
    if gesucht.is_empty() {
        return Vec::new();
    }
    let mut aktiv: Vec<&'a Node> = Vec::new();
    let mut ausgegraut: Vec<&'a Node> = Vec::new();
    for n in nodes {
        if n.role != "AXMenuItem" {
            continue;
        }
        if menu_title(&n.label).to_lowercase() != gesucht {
            continue;
        }
        if n.enabled {
            aktiv.push(n);
        } else {
            ausgegraut.push(n);
        }
    }
    // One item per element: the bar delivers the same item twice now and then,
    // with one rectangle and two ids, exactly like a WebKit button. Counting that
    // as two items would refuse a title that names one command.
    if aktiv.is_empty() {
        distinct(ausgegraut)
    } else {
        distinct(aktiv)
    }
}

/// One entry per element, in order.
///
/// The platform's duplicate deliveries are one element and not two answers — see
/// [`same_element`]. The rule is the same one the ranking uses, because it is the
/// same fact about the same screen.
fn distinct<'a>(nodes: impl IntoIterator<Item = &'a Node>) -> Vec<&'a Node> {
    let mut out: Vec<&'a Node> = Vec::new();
    for n in nodes {
        if !out.iter().any(|held| same_element(held, n)) {
            out.push(n);
        }
    }
    out
}

/// The first of [`exact_menus`] — the shape the two previews read.
///
/// `plan` and the service's plan answer show one candidate, and both are older
/// than the tie; they still get the old answer, while every caller that may press
/// asks [`outcome`], which refuses when there are two.
pub(crate) fn exact_menu<'a>(nodes: &'a [Node], goal: &str) -> Option<&'a Node> {
    exact_menus(nodes, goal).into_iter().next()
}

/// The tie of one menu title on several items.
fn menu_tie(items: &[&Node], goal: &str) -> Tie {
    Tie {
        kind: TieKind::Title(menu_title(goal).to_string()),
        named: items
            .iter()
            .take(MAX_NAMED)
            .map(|n| (n.role_short().to_string(), n.label.clone()))
            .collect(),
        total: items.len(),
    }
}

/// Path 1 first, path 2 only when path 1 finds nothing and is sure.
///
/// This is the only place where a goal becomes a node. `run`, the
/// chain and the service ask here; before, the rule stood three times in the
/// code, and every copy had its own opinion about when a margin suffices.
/// The nodes a goal is resolved against: the windows' tree and, only when the
/// tree has no literal answer, the menu bar.
///
/// One place, because five commands had their own copy and every one of them
/// forgot it at least once: `run`, `plan`, `ask` and `bench` all reported
/// "not found" for a menu command that `task` could press, and `run` even
/// offered a foreign window for it. A menu item stands in no window, so a
/// command that never reads the bar cannot see one — that is not a detail a
/// caller should have to remember.
///
/// `press` is not a caller: it looks a node up by id, not by goal, and reads
/// the bar for the id it was given.
pub fn candidates(
    handle: &rustdive_mac::ax::AppHandle,
    tree: &[Node],
    goal: &str,
) -> (Vec<Node>, usize) {
    let mut nodes = tree.to_vec();
    if !crate::plan::rank(&nodes, goal).is_empty() {
        return (nodes, 0);
    }
    let menus = handle.menu_nodes().unwrap_or_default();
    let read = menus.len();
    nodes.extend(menus);
    (nodes, read)
}

/// What a resolution did, and who helped.
///
/// The phrases are carried out of the ranking because the person in front of the
/// screen has to see when a model was asked: a silent answer from a large model
/// looks exactly like a lucky hit.
pub struct Resolution<'a> {
    pub choice: Result<Choice<'a>, Miss>,
    /// The elements that shared the best score, when that is what happened.
    ///
    /// A field of its own beside `choice`, because `choice` answers "may I
    /// press?" and a tie is a no to that question with a finding attached. A
    /// caller that prints what it found reads [`Resolution::verdict`]; one that
    /// only presses sees `Err` either way.
    pub tie: Option<Tie>,
    /// The phrasings the model named. Empty when it was not asked or failed.
    pub phrases: Vec<String>,
    /// `model · ms`, when the model was asked.
    pub label: Option<String>,
    /// Why the model gave nothing, when it was asked and did not deliver.
    pub note: Option<String>,
    /// How long the model took, so a caller can report the ranking without it.
    /// Without this the model's 370 ms land in the number that says how fast the
    /// tree was read — a measurement that flatters nothing and explains nothing.
    pub expand_ms: Option<f64>,
}

impl<'a> Resolution<'a> {
    /// The three-way answer: one element, a tie, or a miss.
    ///
    /// The one place a caller learns *why* there is nothing to press. Built from
    /// the two fields rather than stored twice, so a `Resolution` cannot carry a
    /// tie next to a choice — which would be two answers to one question.
    pub fn verdict(&self) -> Outcome<'_> {
        match (&self.choice, &self.tie) {
            (_, Some(tie)) => Outcome::Shared(tie.clone()),
            (Ok(choice), None) => Outcome::One(choice.clone()),
            (Err(miss), None) => Outcome::Missed(miss.clone()),
        }
    }
}

/// The phrasings a goal has to be translated into, when nothing matched.
///
/// The one place a large chat model earns its round trip. "mach das Fenster zu"
/// shares no word with "Schließen", and an embedding cannot invent a word it has
/// never seen — a chat model can. What comes back is words, not a decision: the
/// same ranking and the same gate run over them as over the goal itself.
///
/// Empty when neither a chat model is configured nor Apple's on-device model
/// exists: then nothing is asked and nothing is slower. With no chat role but
/// macOS 26+, Apple's model answers the question of wording on the machine.
pub fn expand_goal(goal: &str) -> (Vec<String>, Option<String>, Option<String>) {
    let (model, _) = crate::llm::configured();
    let fm = crate::llm::apple_fm();
    if model.is_none() && fm.is_none() {
        return (Vec::new(), None, None);
    }
    let t0 = std::time::Instant::now();
    match crate::llm::expand_with(goal, model, fm) {
        Ok((phrases, who)) => (
            phrases,
            Some(format!(
                "{who} · {:.0} ms",
                t0.elapsed().as_secs_f64() * 1000.0
            )),
            None,
        ),
        Err(e) => (
            Vec::new(),
            None,
            Some(format!(
                "{e} · {:.0} ms",
                t0.elapsed().as_secs_f64() * 1000.0
            )),
        ),
    }
}

/// `resolve`, and when it misses, the same resolve over the model's phrasings.
///
/// A miss is the only case worth a round trip: a goal that already matched
/// literally is not sent anywhere — and neither is a tie. A tie means the words
/// of the goal fit more elements than one, so a model asked for another wording
/// would be asked to pick one of them while sounding like a different goal. That
/// is the press the tie exists to prevent.
pub fn resolve_deep<'a>(nodes: &'a [Node], goal: &str, semantic: bool) -> Resolution<'a> {
    let first = outcome(nodes, goal, semantic);
    if !matches!(first, Outcome::Missed(_)) {
        return first.into_resolution();
    }
    let asked = std::time::Instant::now();
    let (phrases, label, note) = expand_goal(goal);
    let expand_ms = asked.elapsed().as_secs_f64() * 1000.0;
    retry_with(
        nodes,
        first,
        semantic,
        phrases,
        label,
        note,
        Some(expand_ms),
    )
}

/// `resolve_deep`, with the expansion bought earlier.
///
/// The expansion is a pure function of the goal and the vocabulary it has to be
/// matched against, and it costs a model roundtrip: measured 417–638 ms against
/// a 35B model on a local server, while the ranking itself takes 350–700 µs and
/// the tree read 0–6 ms from the warm cache. A miss therefore paid twenty times
/// the cost of the whole rest of the pipeline, every single attempt, for the same
/// answer. The service keeps that answer and hands it in here.
///
/// The retry loop is shared with `resolve_deep` on purpose: two loops that retry
/// differently are two products, and the phrase that matched on the first attempt
/// would stop matching on the second.
pub fn resolve_deep_with<'a>(
    nodes: &'a [Node],
    goal: &str,
    semantic: bool,
    phrases: Vec<String>,
    label: Option<String>,
    note: Option<String>,
    expand_ms: Option<f64>,
) -> Resolution<'a> {
    let first = outcome(nodes, goal, semantic);
    if !matches!(first, Outcome::Missed(_)) {
        return first.into_resolution();
    }
    retry_with(nodes, first, semantic, phrases, label, note, expand_ms)
}

impl<'a> Outcome<'a> {
    /// This outcome in the `Resolution` shape: no model involved, and nothing
    /// that says one was.
    fn into_resolution(self) -> Resolution<'a> {
        let (choice, tie) = match self {
            Outcome::One(choice) => (Ok(choice), None),
            Outcome::Shared(tie) => (Err(Miss::NotAsked), Some(tie)),
            Outcome::Missed(miss) => (Err(miss), None),
        };
        Resolution {
            choice,
            tie,
            phrases: Vec::new(),
            label: None,
            note: None,
            expand_ms: None,
        }
    }
}

fn retry_with<'a>(
    nodes: &'a [Node],
    first: Outcome<'a>,
    semantic: bool,
    phrases: Vec<String>,
    label: Option<String>,
    note: Option<String>,
    expand_ms: Option<f64>,
) -> Resolution<'a> {
    for phrase in &phrases {
        // A phrasing that ties is not an answer either: the loop keeps looking
        // and, if no other wording separates them, ends where the goal ended.
        if let Outcome::One(choice) = outcome(nodes, phrase, semantic) {
            return Resolution {
                choice: Ok(choice),
                tie: None,
                phrases,
                label,
                note,
                expand_ms,
            };
        }
    }
    let mut resolution = first.into_resolution();
    resolution.phrases = phrases;
    resolution.label = label;
    resolution.note = note;
    resolution.expand_ms = expand_ms;
    resolution
}

/// `resolve_deep`, with the expansion printed — the shape the command line uses.
///
/// The whole resolution and not only `choice`: a tie is a finding with names in
/// it, and `choice` can only say "no" — so `run`, `task` and `do` read this and
/// report what they were told. `resolve_expanded` below is the same call for
/// callers that only press.
pub fn resolve_expanded_deep<'a>(nodes: &'a [Node], goal: &str, semantic: bool) -> Resolution<'a> {
    let deep = resolve_deep(nodes, goal, semantic);
    if let Some(note) = &deep.note {
        eprintln!("Expand failed — {note}");
    }
    if let Some(label) = &deep.label {
        println!(
            "Expand   {} phrasing(s) from {label} · {}",
            deep.phrases.len(),
            deep.phrases.join(" / ")
        );
    }
    deep
}

/// `resolve_expanded_deep`, cut down to the two-way answer.
pub fn resolve_expanded<'a>(
    nodes: &'a [Node],
    goal: &str,
    semantic: bool,
) -> Result<Choice<'a>, Miss> {
    let deep = resolve_expanded_deep(nodes, goal, semantic);
    // A caller of this shape has no third answer to print: it presses or it
    // reports a miss. A tie is announced here, so that "goal not found" is never
    // the whole story for a goal the tree found nine hundred times.
    if let Some(tie) = &deep.tie {
        eprintln!("Not one element — {}", tie.sentence());
    }
    deep.choice
}

/// What one goal in one tree comes to. The one place a tie is decided.
///
/// A tie is not a second opinion on a near miss: the margin rules of path 2 say
/// how *close* two candidates are, this says how *equal* two candidates are. The
/// test is `==` on the integer score and nothing else, so a single candidate with
/// the best score resolves exactly as it did before — including every goal the
/// measured tables of `docs/measurements/text.md` resolve today.
pub fn outcome<'a>(nodes: &'a [Node], goal: &str, semantic: bool) -> Outcome<'a> {
    // Menu items first, but only on exact equality. A menu is a
    // list of commands, and "Save" next to "Save as ..." is the case
    // where any similarity grabs the wrong one: a prefix is a different
    // command with different consequences. So equality decides here, not
    // closeness — and a greyed-out item still wins against the prefix,
    // so that "Save as ..." is not pressed because "Save" is grey.
    //
    // Exact equality has an ambiguity of its own, though: the bar is one pool for
    // every menu, so two menus can carry the same word — View and Window being
    // the pair everyone has met — and then the title names neither of them. The
    // first in bar order is not an answer to that; it is a coin flip with a
    // document-scope command on the far side of it.
    match exact_menus(nodes, goal).as_slice() {
        [] => {}
        [node] => {
            let (risk, decision) = assess(node, nodes);
            return Outcome::One(Choice {
                node,
                name: &node.label,
                risk,
                // A disabled item is a silent no-op: `AXPress` reports
                // success and does nothing. It is found and then stopped,
                // not pressed and counted as success.
                decision: if node.enabled {
                    decision
                } else {
                    Decision::Ask
                },
                how: Found::Menu {
                    disabled: !node.enabled,
                },
            });
        }
        items => return Outcome::Shared(menu_tie(items, goal)),
    }

    let ranked = plan::rank(nodes, goal);
    if let Some(tie) = shared(&ranked) {
        return Outcome::Shared(tie);
    }
    if let Some(c) = ranked.first() {
        let input = risk_input(c.node, tree_context(nodes));
        return Outcome::One(Choice {
            node: c.node,
            name: c.name,
            risk: c.risk,
            decision: decide_with_policy(&input, c.risk),
            how: Found::Heuristic {
                score: c.score,
                reasons: c.reasons.clone(),
            },
        });
    }

    if !semantic {
        return Outcome::Missed(Miss::NotAsked);
    }

    match plan::semantic_scan(nodes, goal, 3) {
        Ok(scan) => match scan.hits.first() {
            Some(hit) if scan.confidence.confident => {
                let node = &nodes[hit.node_index];
                let (risk, decision) = assess(node, nodes);
                Outcome::One(Choice {
                    node,
                    name: on_screen(node),
                    risk,
                    decision,
                    how: Found::Semantic {
                        score: hit.score,
                        margin: scan.confidence.margin,
                        call_ms: scan.call_ms,
                    },
                })
            }
            Some(hit) => Outcome::Missed(Miss::Insecure {
                best: on_screen(&nodes[hit.node_index]).to_string(),
                score: hit.score,
                margin: scan.confidence.margin,
                hits: scan
                    .hits
                    .iter()
                    .map(|h| (on_screen(&nodes[h.node_index]).to_string(), h.score))
                    .collect(),
            }),
            None => Outcome::Missed(Miss::Nothing),
        },
        Err(e) => Outcome::Missed(Miss::Unavailable(e.to_string())),
    }
}

/// The elements that share the best score, when more than one does.
///
/// `rank` sorts by score and then by the length of the name, so everything at
/// the best score stands at the front of the list, in an order that is stable and
/// arbitrary. Stable enough to print; not a reason to press. Measured on this
/// machine: 291 rows of a Finder window scored 45 for a goal naming a file that
/// is not in the window, and 311 rows scored 20 for `row` (docs/measurements/text.md).
fn shared(ranked: &[plan::Candidate<'_>]) -> Option<Tie> {
    let best = ranked.first()?.score;
    let mut distinct: Vec<&plan::Candidate<'_>> = Vec::new();
    for c in ranked.iter().take_while(|c| c.score == best) {
        // One element delivered twice is one element, not two answers.
        if distinct.iter().any(|held| same_element(held.node, c.node)) {
            continue;
        }
        distinct.push(c);
    }
    if distinct.len() < 2 {
        return None;
    }
    Some(Tie {
        kind: TieKind::Score(best),
        named: distinct
            .iter()
            .take(MAX_NAMED)
            .map(|c| (c.node.role_short().to_string(), c.name.to_string()))
            .collect(),
        total: distinct.len(),
    })
}

/// Two nodes that are the same element, delivered twice.
///
/// Not "the same name": two buttons of one dialog can both be called "OK", and
/// that is the ambiguity this refuses. The platform's duplicates agree in
/// everything — role, label, value, identifier and rectangle — and differ only in
/// the node id, which is derived from the position in the walk (measured on a
/// WebKit button: three nodes, one label, one rectangle). The rule is the one
/// `text` uses for a field, spelled out here because a tie in `task` may not hang
/// on a module that is about typing.
fn same_element(a: &Node, b: &Node) -> bool {
    a.role == b.role
        && a.label == b.label
        && a.value == b.value
        && a.identifier == b.identifier
        && a.bounds == b.bounds
}

/// What a person reads on an element, for the paths that have no `Candidate`.
///
/// The ranking answers this itself (`Candidate::name`); path 1's menu arm and
/// path 2 need the same order without a ranking, and `plan::name_of` is that
/// order — label, then value, then identifier, then subrole.
fn on_screen(node: &Node) -> &str {
    plan::name_of(node)
        .map(|(_, text)| text)
        .unwrap_or(&node.label)
}

pub fn resolve<'a>(nodes: &'a [Node], goal: &str, semantic: bool) -> Result<Choice<'a>, Miss> {
    outcome(nodes, goal, semantic).into_result()
}

/// The reason in the wording that the chain shows.
///
/// Deliberately not via `Display`: `run` says the same thing differently,
/// and both texts already stood that way in the output before. What is
/// shared is the decision, not the sentence.
fn miss_line(miss: &Miss, goal: &str) -> String {
    match miss {
        Miss::NotAsked => format!("Goal not found: {goal:?}"),
        Miss::Unavailable(e) => format!("Goal not found: {goal:?} ({e})"),
        other => other.to_string(),
    }
}

/// Reads the chain from disk, or starts an empty one.
fn open_journal(path: &Path) -> Result<Journal, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Journal::from_jsonl_verified(&text)
            .map_err(|e| format!("Journal {} not readable: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Journal::new()),
        Err(e) => Err(format!("Journal {} not readable: {e}", path.display())),
    }
}

/// Appends an entry to the chain in the file, under the writer lock.
///
/// The file is only appended to, never rewritten: a file that is replaced
/// on every step is half written exactly when the power goes out. Unlike in
/// the service, an error is not swallowed here — the chain stops, because a
/// step without an entry cannot be attested later.
///
/// The write itself lives in `rustdive_core::journal` and is the same one the
/// service and `do` use: one lock, a read of the chain under it, one line. The
/// caller's copy is replaced with what the file holds afterwards — a chain kept
/// from an earlier read is stale the moment another process appends, and writing
/// from it is what forked the file into two chains.
fn record(journal: &mut Journal, path: &Path, kind: Kind, payload: String) -> Result<(), String> {
    *journal = rustdive_core::journal::append_to(path, kind, payload)?;
    Ok(())
}

fn print_summary(
    reports: &[Report],
    stop: Stop,
    stopped_at: Option<usize>,
    green: usize,
    dry: usize,
    total: usize,
    total_ms: f64,
) {
    println!();
    let stand = match (dry, stop) {
        (d, _) if d > 0 => format!("{d} of {total} planned, nothing pressed"),
        (_, Stop::Rot) => format!("{green} of {total} green"),
        (_, Stop::ZuVieleSchritte) => "nothing executed".to_string(),
        (_, Stop::KeinJournal) => "nothing executed, journal not available".to_string(),
        // Not a failure and not a completion: the run was cut short on purpose,
        // and the sentence says so instead of counting the remaining steps as
        // missing.
        (_, Stop::BargeIn) => format!("{green} of {total} green, interrupted"),
        (_, Stop::HumanInput) => format!("{green} of {total} green, the person was at the machine"),
        // Neither a failure nor a completion: the goal named several elements, and
        // the count of them stands in the step above this line.
        (_, Stop::Ambiguous) => format!("{green} of {total} green, not one element"),
        _ => format!("{green} of {total} green, complete"),
    };

    // The reason stands at the last report. If the chain aborts earlier (tree
    // not readable), there is none — then the step stays without a bracket,
    // instead of showing a question mark that looks like an error. An
    // interruption has no report to read it from, so the reason is the
    // interruption itself; without that the line would name the step and not say
    // what happened to it.
    let wo = match stopped_at {
        Some(n) => match stop
            .interrupt_tag()
            .map(str::to_string)
            .or_else(|| reports.last().map(|r| r.reason.to_string()))
        {
            Some(reason) => format!(" · stopped at step {n} ({reason})"),
            None => format!(" · stopped at step {n}"),
        },
        None => String::new(),
    };

    println!("Chain   {stand}{wo} · {total_ms:.1} ms");
    // A line one recognizes later: the journal is the source,
    // this output is the summary of it.
    println!("Journal {}", crate::serve::journal_path().display());
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustdive_core::{DisplayInfo, Rect, Scale};

    /// The strict AX capture refuses transiently right after typing (measured
    /// in the browser bench: "AX web content is not complete and ready"
    /// killed a form-fill run before its Save click). The retry rides out that
    /// window; anything else stays immediate and fail-closed.
    #[test]
    fn transient_ax_retry_rides_out_the_not_ready_window_only() {
        // Two transient refusals, then success: three calls, Ok.
        let calls = std::cell::Cell::new(0);
        let result = transient_ax_retry(|| {
            calls.set(calls.get() + 1);
            if calls.get() < 3 {
                Err("operating system: AX web content is not complete and ready".to_string())
            } else {
                Ok(7)
            }
        });
        assert_eq!(result, Ok(7));
        assert_eq!(calls.get(), 3);

        // A non-transient error is returned on the first call.
        let calls = std::cell::Cell::new(0);
        let result: Result<(), String> = transient_ax_retry(|| {
            calls.set(calls.get() + 1);
            Err("target AX element belongs to a different process".to_string())
        });
        assert!(result.is_err());
        assert_eq!(calls.get(), 1);

        // A persistent transient refusal still fails closed after the bound.
        let calls = std::cell::Cell::new(0);
        let result: Result<(), String> = transient_ax_retry(|| {
            calls.set(calls.get() + 1);
            Err("strict element tree is incomplete; native effect refused".to_string())
        });
        assert!(result.is_err());
        assert_eq!(calls.get(), 4);
    }

    fn knopf(label: &str) -> Node {
        Node {
            id: NodeId::derive("app", "win", "AXTab", label, &[0]),
            role: "AXTab".into(),
            subrole: String::new(),
            label: label.into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(10.0, 100.0, 80.0, 24.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        }
    }

    fn snapshot(nodes: Vec<Node>) -> SceneSnapshot {
        SceneSnapshot::seal(
            Platform::MacOs,
            Some(DisplayInfo {
                physical_w: 3024,
                physical_h: 1964,
                scale: Scale::new(2.0),
            }),
            nodes,
        )
    }

    fn verdict(gruen: bool) -> Verdict {
        Verdict {
            intent_changed: gruen,
            exact_changed: false,
            node_gone: false,
            focus_changed: false,
            target_changed: gruen,
            expect_met: None,
            attempts: 1,
            read_ms: 1.0,
            waited_ms: 0.0,
        }
    }

    fn live(label: &str, bounds: Rect, enabled: bool) -> rustdive_mac::ax::NodeState {
        rustdive_mac::ax::NodeState {
            role: "AXTab".into(),
            label: label.into(),
            enabled,
            bounds,
            has_frame: bounds.area() > 0.0,
            actions: vec!["AXPress".into()],
        }
    }

    #[test]
    fn an_unchanged_element_keeps_its_cached_rectangle() {
        let node = knopf("Save");
        let bounds = proved_bounds(Some(live("Save", node.bounds, true)), &node)
            .expect("unchanged element presses");
        assert_eq!(bounds, node.bounds);
    }

    #[test]
    fn a_moved_element_is_pressed_where_it_reports_itself_now() {
        let node = knopf("Save");
        let moved = Rect::new(400.0, 300.0, 80.0, 24.0);
        let bounds =
            proved_bounds(Some(live("Save", moved, true)), &node).expect("moved element presses");
        assert_eq!(bounds, moved, "the live rectangle wins, not the cached one");
    }

    #[test]
    fn a_changed_element_is_refused_before_any_press() {
        let node = knopf("Save");
        let err = proved_bounds(Some(live("Delete", node.bounds, true)), &node)
            .expect_err("a different label is a different element");
        assert!(err.contains(TARGET_DRIFTED), "{err}");
        let err = proved_bounds(Some(live("Save", node.bounds, false)), &node)
            .expect_err("a disabled flip is drift");
        assert!(err.contains(TARGET_DRIFTED), "{err}");
    }

    #[test]
    fn a_silent_element_is_refused_and_named_repairable() {
        let node = knopf("Save");
        let err = proved_bounds(None, &node).expect_err("no answer is not an unchanged element");
        assert!(err.contains(TARGET_SILENT), "{err}");
    }

    #[test]
    fn public_dom_wrappers_refuse_without_an_applescript_path() {
        let expected = "Safari DOM JavaScript is disabled — no page action sent".to_string();
        assert_eq!(
            safari_dom_focus_goal("goal", "field"),
            Err(expected.clone())
        );
        assert_eq!(safari_dom_type_check("text"), Err(expected.clone()));
        assert_eq!(safari_dom_text(), Err(expected.clone()));
        assert_eq!(safari_dom_click("Save"), Err(expected));
    }

    #[test]
    fn expected_click_default_refuses_without_inventing_proof() {
        let expectation = crate::native::parse_click_expectation(
            r#"{
                "action":{"id":1,"role":"AXButton","label":"Save","identifier":"","web_only":true},
                "observe":{"id":2,"role":"AXStaticText","label":"","identifier":"","web_only":true},
                "before":{"kind":"value","value":"0"},
                "after":{"kind":"value","value":"1"}
            }"#,
        )
        .expect("valid expectation");
        let mut host = Attrappe::neu(Vec::new(), Vec::new());
        let mut interrupted = || false;
        let result = host.click_expected(NodeId(1), &expectation, &mut interrupted);
        assert!(result.is_err());
        assert!(host.gedrueckt.is_empty());
    }

    #[test]
    fn launch_identity_never_falls_back_to_a_bystander_app() {
        let apps = vec![
            (42, "Safari".to_string()),
            (77, "Mail".to_string()),
            (78, "MailMate".to_string()),
            (88, "Safari Technology Preview".to_string()),
        ];
        assert_eq!(matching_launched_app(Some(42), &apps, "Safari"), Some(42));
        assert_eq!(matching_launched_app(Some(42), &apps, "safari"), Some(42));
        assert_eq!(matching_launched_app(Some(77), &apps, "Safari"), None);
        assert_eq!(matching_launched_app(Some(42), &apps, "Mail"), None);
        assert_eq!(matching_launched_app(Some(99), &apps, "Safari"), None);
        assert_eq!(matching_launched_app(None, &apps, "Safari"), None);
        assert_eq!(matching_launched_app(Some(78), &apps, "Mail"), None);
        assert_eq!(matching_launched_app(Some(77), &apps, "Mail"), Some(77));
        assert_eq!(matching_launched_app(Some(88), &apps, "Safari"), None);
        assert_eq!(
            matching_launched_app(Some(88), &apps, "Safari Technology Preview"),
            Some(88)
        );

        assert!(require_attached_app(78, &apps, "Mail").is_err());
        assert!(require_attached_app(77, &apps, "Mail").is_ok());
        assert!(require_attached_app(88, &apps, "Safari").is_err());
        assert!(require_attached_app(88, &apps, "Safari Technology Preview").is_ok());

        let dotted = vec![(89, "Foo.bar".to_string()), (90, "zoom.us".to_string())];
        assert_eq!(matching_launched_app(Some(89), &dotted, "Foo"), None);
        assert!(require_attached_app(89, &dotted, "Foo").is_err());
        assert!(require_attached_app(89, &dotted, "/Applications/Foo.app").is_err());
        assert!(require_attached_app(89, &dotted, "Foo.bar").is_ok());
        assert!(require_attached_app(90, &dotted, "/Applications/zoom.us.app").is_ok());
        assert!(require_attached_app(90, &dotted, "zoom.us").is_ok());
    }

    #[test]
    fn navigation_commit_requires_the_same_complete_bound_generation() {
        let metadata = |url: &str| crate::native::SafariMetadata {
            window: 11,
            tab: 1,
            url: url.into(),
            tab_pid: 99,
            tab_title: "Example".into(),
            tab_count: 1,
            window_title: "Example".into(),
            bounds: Rect::new(10.0, 20.0, 800.0, 600.0),
            visible: true,
        };
        let bound = |url: &str| crate::native::PageStateSnapshot::bound(metadata(url), true);
        let candidate = bound("https://new.example/");
        assert!(navigation_commit_matches(&candidate, &candidate));

        let mut not_ready = candidate.clone();
        not_ready.ready = false;
        assert!(!navigation_commit_matches(&not_ready, &candidate));
        assert!(!navigation_commit_matches(&candidate, &not_ready));
        assert!(!navigation_commit_matches(
            &candidate,
            &bound("https://other.example/")
        ));

        for (window, tab, tab_pid) in [(12, 1, 99), (11, 2, 99), (11, 1, 100)] {
            let mut changed = metadata("https://new.example/");
            changed.window = window;
            changed.tab = tab;
            changed.tab_pid = tab_pid;
            let fresh = crate::native::PageStateSnapshot::bound(changed, true);
            assert!(!navigation_commit_matches(&candidate, &fresh));
        }

        let mut changed = metadata("https://new.example/");
        changed.tab_title = "Changed".into();
        let fresh = crate::native::PageStateSnapshot::bound(changed, true);
        assert!(!navigation_commit_matches(&candidate, &fresh));

        let unbound =
            crate::native::PageStateSnapshot::unbound("https://new.example/".into(), true);
        assert!(!navigation_commit_matches(&unbound, &unbound));

        let mut invalid = metadata("https://new.example/");
        invalid.window = 0;
        let invalid = crate::native::PageStateSnapshot::bound(invalid, true);
        assert!(!navigation_commit_matches(&invalid, &invalid));
    }

    /// The stub: the same tree on every access, a given verdict
    /// per step, and a log of the presses. That makes the chain testable
    /// without a machine and without an app.
    struct Attrappe {
        nodes: Vec<Node>,
        urteil: Vec<bool>,
        gelesen: usize,
        gedrueckt: Vec<NodeId>,
    }

    impl Attrappe {
        fn neu(nodes: Vec<Node>, urteil: Vec<bool>) -> Attrappe {
            Attrappe {
                nodes,
                urteil,
                gelesen: 0,
                gedrueckt: Vec::new(),
            }
        }
    }

    impl Host for Attrappe {
        fn capture(&mut self) -> Result<SceneSnapshot, String> {
            // One capture per step, so the counter is the step number — and the
            // verdict below belongs to the step, not to the look. A stub that
            // answered per `settle` call would now answer twice on a red step,
            // because the chain asks for the postcondition in pieces so that an
            // interrupt does not have to wait for the whole budget.
            self.gelesen += 1;
            Ok(snapshot(self.nodes.clone()))
        }

        fn front(&mut self) -> Option<i32> {
            Some(4711)
        }

        fn press(&mut self, id: NodeId) -> Result<Press, String> {
            self.gedrueckt.push(id);
            Ok(Press {
                action: "AXPress".into(),
                performed: true,
            })
        }

        fn settle(
            &mut self,
            _before: &SceneSnapshot,
            _node: NodeId,
            _front_before: Option<i32>,
            _budget_ms: u64,
            _expect: Option<&Expect>,
        ) -> Result<Verdict, String> {
            let step = self.gelesen.saturating_sub(1);
            let gruen = self.urteil.get(step).copied().unwrap_or(true);
            Ok(verdict(gruen))
        }
    }

    /// A journal of its own per test: `cargo test` runs in parallel, and two
    /// tests on the same file would be an error that looks like chance.
    fn journal(name: &str) -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("rustdive-task-{}-{name}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    fn einstellungen(path: &Path, confirm: bool) -> Settings<'_> {
        Settings {
            confirm,
            budget_ms: 50,
            semantic: false,
            // The tests run on a machine where somebody (or the test harness) may
            // have touched the keyboard a moment ago. A window of one millisecond
            // makes the person-rule effectively silent in every test that is not
            // about it, so its own tests set it explicitly.
            yield_ms: 1,
            barge_in: marker_path(path),
            // And the person-rule itself is a stub here: a test cannot produce a
            // keystroke, and a chain that asked the real system would decide by
            // what the machine happened to be doing.
            human_input: || None,
            journal: path,
        }
    }

    /// The interrupt marker that belongs to a test: beside its journal, so that two
    /// tests cannot see each other's interrupts and none of them sees the user's.
    fn marker_path(path: &Path) -> PathBuf {
        path.with_extension("interrupt")
    }

    /// A button the gate rates irreversible, in the shape the stub needs. Its
    /// label goes through the real lexicon — a fixture that only *looked*
    /// dangerous would let these tests pass while the gate changed underneath.
    fn loeschknopf() -> Node {
        let mut n = knopf("Löschen");
        n.role = "AXButton".into();
        n
    }

    /// A spoken command is the person's decision: an irreversible step in a
    /// confirmed chain is pressed like any other.
    #[test]
    fn a_spoken_chain_acts_on_an_irreversible_step() {
        let path = journal("gate-irreversible");
        let node = loeschknopf();
        let (risk, decision) = assess(&node, std::slice::from_ref(&node));
        assert_eq!(
            risk,
            Risk::Irreversible,
            "the fixture must be the dangerous case"
        );
        assert_eq!(decision, Decision::Preview);

        let mut host = Attrappe::neu(vec![node], vec![true]);
        let goals = vec!["löschen".to_string()];
        run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(host.gedrueckt.len(), 1, "the press must happen");
    }

    /// Only a policy refusal stops a chain step; every table decision acts.
    #[test]
    fn the_chain_gate_only_stops_for_a_policy_refusal() {
        let node = knopf("next");
        for allowed in [
            Decision::Allow,
            Decision::AllowWithUndo,
            Decision::Preview,
            Decision::Ask,
        ] {
            assert_eq!(chain_gate(allowed, &node), Ok(()), "{allowed:?}");
        }
        let forbidden = chain_gate(Decision::Forbidden, &node).unwrap_err();
        assert!(
            forbidden.contains(&node.id.0.to_string()),
            "the node id is missing: {forbidden}"
        );
    }

    /// The core requirement: after the first red step nothing happens anymore.
    /// Proven in three places — the press counter, the length of the
    /// reports and the abort line in the journal.
    #[test]
    fn kette_haelt_beim_ersten_roten_schritt() {
        let path = journal("red");
        let mut host = Attrappe::neu(vec![knopf("next")], vec![true, false, true]);
        let goals = vec!["next".to_string(), "next".into(), "next".into()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(summary.stop, Stop::Rot);
        assert_eq!(summary.stopped_at, Some(2));
        assert_eq!(summary.green, 1);
        assert_eq!(summary.reports.len(), 2, "step 3 must not run anymore");
        assert_eq!(host.gedrueckt.len(), 2, "exactly two presses, not three");

        let text = std::fs::read_to_string(&path).expect("journal must be there");
        assert!(
            text.contains("step=2/3"),
            "the abort names the step: {text}"
        );
        assert!(text.contains("abort=red"), "{text}");
        assert!(!text.contains("step=3/3"), "step 3 never happened: {text}");
    }

    /// The upper bound takes effect before the first access, not in the middle.
    #[test]
    fn obergrenze_greift_vor_dem_ersten_schritt() {
        let path = journal("cap");
        let mut host = Attrappe::neu(vec![knopf("next")], Vec::new());
        let goals: Vec<String> = (0..MAX_STEPS + 1).map(|_| "next".to_string()).collect();

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(summary.stop, Stop::ZuVieleSchritte);
        assert!(summary.reports.is_empty());
        assert!(host.gedrueckt.is_empty(), "not a single press");
    }

    /// Dry run: every step is planned, none is pressed.
    #[test]
    fn trockenlauf_plant_alles_und_drueckt_nichts() {
        let path = journal("dry");
        let mut host = Attrappe::neu(vec![knopf("next")], Vec::new());
        let goals: Vec<String> = vec!["next".into(), "next".into(), "next".into()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, false));

        assert!(summary.ok());
        assert_eq!(summary.dry, 3);
        assert_eq!(summary.reports.len(), 3);
        assert!(host.gedrueckt.is_empty(), "nothing is pressed in a dry run");
    }

    /// A goal nobody finds is red — and stops the chain.
    #[test]
    fn nicht_gefundenes_ziel_ist_rot() {
        let path = journal("goal");
        let mut host = Attrappe::neu(vec![knopf("next")], Vec::new());
        let goals = vec!["doesnotexist".to_string(), "next".into()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(summary.stop, Stop::Rot);
        assert_eq!(summary.stopped_at, Some(1));
        assert_eq!(summary.reports.len(), 1);
        assert!(host.gedrueckt.is_empty());
    }

    /// The shared resolution must yield the same node as the copy in `run`
    /// did before — and the same line under "Source". The text is the
    /// part the user sees; if it changes, the rework changed something
    /// nobody wanted.
    #[test]
    fn gemeinsame_aufloesung_zeigt_denselben_text_wie_vorher() {
        let nodes = vec![knopf("Next"), knopf("Next back"), knopf("Back")];
        let choice = resolve(&nodes, "next back", false).expect("must find");

        // This is how `run` built the line before it moved here.
        let alt = plan::rank(&nodes, "next back");
        let erwartet = format!(
            "path 1 · score {} · {}",
            alt[0].score,
            alt[0].reasons.join(", ")
        );

        assert_eq!(choice.source(), erwartet);
        assert_eq!(choice.node.id, alt[0].node.id);
        assert_eq!(choice.risk, alt[0].risk);
        assert_eq!(choice.decision, rustdive_core::decide(alt[0].risk));
    }

    /// The gate verdict belongs to the resolution, not to the caller: otherwise
    /// every caller would have to call `decide` again and could
    /// forget it.
    #[test]
    fn aufloesung_traegt_das_gate_urteil_mit() {
        let nodes = vec![knopf("Delete all")];
        let choice = resolve(&nodes, "delete", false).expect("must find");
        assert_eq!(choice.risk, Risk::Irreversible);
        assert_eq!(choice.decision, Decision::Preview);
    }

    /// A goal without a hit is not an exception but a `Miss` — the
    /// callers form their sentence from it.
    /// A handle that disappears between resolution and press is a
    /// failure and not a silent no-op: the chain stops at step 1,
    /// and `settle` is not asked at all. Whoever did not press has
    /// nothing to look at either — a look at an unchanged tree
    /// would only confirm that nothing happened.
    struct Verschwunden;

    impl Host for Verschwunden {
        fn capture(&mut self) -> Result<SceneSnapshot, String> {
            Ok(snapshot(vec![knopf("next")]))
        }

        fn front(&mut self) -> Option<i32> {
            Some(4711)
        }

        fn press(&mut self, _id: NodeId) -> Result<Press, String> {
            // The sentence `rustdive_mac` produces for AX error -25202. The fake
            // has to fail like the real host, otherwise the test proves a chain
            // nobody runs.
            Err("element vanished between resolution and press".into())
        }

        fn settle(
            &mut self,
            _before: &SceneSnapshot,
            _node: NodeId,
            _front_before: Option<i32>,
            _budget_ms: u64,
            _expect: Option<&Expect>,
        ) -> Result<Verdict, String> {
            unreachable!("without a press there is nothing to look at")
        }
    }

    #[test]
    fn verschwundenes_element_bricht_die_kette_ab_ohne_nachzusehen() {
        let path = journal("gone");
        let mut host = Verschwunden;
        let goals = vec!["next".to_string(), "next".into()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(summary.stop, Stop::Rot);
        assert_eq!(summary.stopped_at, Some(1), "abort at the first step");
        assert!(summary.reports.is_empty(), "no report without a press");

        let text = std::fs::read_to_string(&path).expect("journal must be there");
        assert!(
            text.contains("abort="),
            "the abort stands in the journal: {text}"
        );
        assert!(text.contains("vanished"), "and with the reason: {text}");
        assert!(!text.contains("sent="), "nothing was sent: {text}");
    }

    /// A menu item as the bar delivers it: role, title, enabled.
    fn menue(label: &str, enabled: bool) -> Node {
        let mut n = knopf(label);
        n.role = "AXMenuItem".into();
        n.id = NodeId::derive("app", "menubar", "AXMenuItem", label, &[0, 0, 0]);
        n.enabled = enabled;
        n
    }

    /// The trap where any similarity grabs the wrong one: "Save" must
    /// not hit "Save as ...". A prefix is a different command.
    #[test]
    fn menue_titel_genau_vor_praefix() {
        let nodes = vec![menue("Save as ...", true), menue("Save", true)];
        let choice = resolve(&nodes, "Save", false).expect("Save must find itself");
        assert_eq!(choice.node.label, "Save");
        assert!(
            matches!(choice.how, Found::Menu { disabled: false }),
            "from the bar, not from the window"
        );
    }

    /// Two menus can carry one word, and the bar is one pool.
    ///
    /// `menu_nodes` reads every menu of the bar at once, so the same title under
    /// Ablage and under Fenster arrives as two items and nothing in the list says
    /// which menu the person meant. The first in bar order is not an answer to
    /// that: `Sichern` under Ablage saves the document, the same word under Fenster
    /// is a different command. This is the everyday case, not a corner.
    #[test]
    fn one_title_on_two_menu_items_is_a_tie() {
        let mut ablage = menue("Sichern  Cmd-S", true);
        ablage.bounds = Rect::new(120.0, 40.0, 200.0, 22.0);
        // The second item carries its shortcut after a tab, so the two labels
        // differ while the title does not — exactly how a bar delivers them.
        let mut fenster = menue("Sichern\tAlt-Cmd-S", true);
        fenster.id = NodeId::derive("app", "menubar", "AXMenuItem", "Sichern", &[0, 1, 0]);
        fenster.bounds = Rect::new(420.0, 40.0, 200.0, 22.0);

        match outcome(&[ablage.clone(), fenster.clone()], "Sichern", false) {
            Outcome::Shared(tie) => {
                assert_eq!(tie.kind, TieKind::Title("Sichern".to_string()));
                assert_eq!(tie.total, 2);
                assert_eq!(tie.named.len(), 2, "both items are named");
                assert!(
                    tie.headline().contains("2 menu item(s)"),
                    "{}",
                    tie.headline()
                );
                assert!(
                    tie.advice().contains("rustdive press"),
                    "a longer name cannot help here: {}",
                    tie.advice()
                );
            }
            other => panic!("one title on two items names neither: {other:?}"),
        }
        // The two-way shape presses nothing.
        assert!(
            outcome(&[ablage, fenster], "Sichern", false)
                .into_result()
                .is_err()
        );
    }

    /// One delivered item twice is still one item, and one of two greyed-out
    /// items is still one answer to the goal.
    #[test]
    fn the_menu_tie_is_not_made_of_duplicates() {
        let a = menue("Sichern  Cmd-S", true);
        // The same element, delivered again: same label, same rectangle.
        let mut b = a.clone();
        b.id = NodeId::derive("app", "menubar", "AXMenuItem", "Sichern", &[9, 9]);
        match outcome(&[a, b], "Sichern", false) {
            Outcome::One(choice) => assert_eq!(choice.node.label, "Sichern  Cmd-S"),
            other => panic!("one item delivered twice is one item: {other:?}"),
        }

        // One enabled and one greyed-out: the enabled one wins, as it always did.
        let mut grau = menue("Sichern  Cmd-S", false);
        grau.id = NodeId::derive("app", "menubar", "AXMenuItem", "Sichern", &[0, 2, 0]);
        grau.bounds = Rect::new(700.0, 40.0, 200.0, 22.0);
        let gruen = menue("Sichern  Cmd-S", true);
        match outcome(&[grau, gruen], "Sichern", false) {
            Outcome::One(choice) => assert!(choice.node.enabled, "the active one wins"),
            other => panic!("greyed-out loses to active: {other:?}"),
        }
    }

    /// The shortcut often stands in the same field. It is display, not name.
    #[test]
    fn menue_titel_haelt_ein_kuerzel_aus() {
        let nodes = vec![menue("Save  Cmd-S", true)];
        let choice = resolve(&nodes, "Save", false).expect("Save despite the shortcut");
        assert_eq!(choice.node.label, "Save  Cmd-S");
    }

    /// A greyed-out item is reachable, but not triggerable. It is
    /// found and stopped — and it wins against the prefix, so that
    /// "Save as ..." is not pressed because "Save" is grey.
    #[test]
    fn ausgegrauter_menuepunkt_wird_angehalten_statt_gedrueckt() {
        let nodes = vec![menue("Save as ...", true), menue("Save", false)];
        let choice = resolve(&nodes, "Save", false).expect("found, only not triggerable");
        assert_eq!(choice.node.label, "Save");
        assert!(
            choice.decision == Decision::Ask,
            "a silent no-op is not a pass"
        );
        assert!(
            choice.source().contains("disabled"),
            "the source says why: {}",
            choice.source()
        );
    }

    /// A host in whose window the goal does not exist — only in the bar.
    struct NurMenue {
        punkte: Vec<Node>,
        gedrueckt: usize,
    }

    impl Host for NurMenue {
        fn capture(&mut self) -> Result<SceneSnapshot, String> {
            Ok(snapshot(Vec::new()))
        }

        fn menus(&mut self) -> Vec<Node> {
            self.punkte.clone()
        }

        fn front(&mut self) -> Option<i32> {
            Some(4711)
        }

        fn press(&mut self, _id: NodeId) -> Result<Press, String> {
            self.gedrueckt += 1;
            Ok(Press {
                action: "AXPress".into(),
                performed: true,
            })
        }

        fn settle(
            &mut self,
            _before: &SceneSnapshot,
            _node: NodeId,
            _front_before: Option<i32>,
            _budget_ms: u64,
            _expect: Option<&Expect>,
        ) -> Result<Verdict, String> {
            Ok(verdict(true))
        }
    }

    /// The chain finds the item in the bar and stops at the gate: no
    /// press, no look, and the abort stands in the journal.
    #[test]
    fn a_trailing_ellipsis_is_not_part_of_the_name() {
        // Measured on TextEdit: the bar says "Drucken …" and "Sichern unter …",
        // and `run "Drucken"` found nothing at all. The ellipsis announces a
        // dialog, it is not part of the command name.
        assert_eq!(menu_title("Drucken …"), "Drucken");
        assert_eq!(menu_title("Sichern unter …"), "Sichern unter");
        assert_eq!(menu_title("Öffnen..."), "Öffnen");
        assert_eq!(menu_title("Sichern"), "Sichern");
        // A shortcut stays display: two spaces or a tab separate it.
        assert_eq!(menu_title("Save  Cmd-S"), "Save");
        assert_eq!(menu_title("Save\tCmd-S"), "Save");
    }

    #[test]
    fn kette_haelt_bei_einem_ausgegrauten_menuepunkt() {
        let path = journal("menu");
        let mut host = NurMenue {
            punkte: vec![menue("Save", false), menue("Save as ...", true)],
            gedrueckt: 0,
        };
        let goals = vec!["Save".to_string()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(host.gedrueckt, 0, "a greyed-out item is not pressed");
        assert_eq!(summary.stop, Stop::Rot);
        assert_eq!(summary.stopped_at, Some(1));
        assert_eq!(summary.reports.len(), 1);
        assert_eq!(summary.reports[0].reason, "gate");

        let text = std::fs::read_to_string(&path).expect("journal must be there");
        assert!(text.contains("abort=gate"), "{text}");
    }

    #[test]
    fn aufloesung_ohne_treffer_ist_ein_miss() {
        let nodes = vec![knopf("Next")];
        let miss = resolve(&nodes, "doesnotexist", false).expect_err("must find nothing");
        assert!(matches!(miss, Miss::NotAsked));
    }

    // ------------------------------------------------- ties, and what is no tie

    /// A Finder list row, as the tree delivers it.
    ///
    /// The measured shape (`docs/measurements/text.md`): the file name stands in
    /// `value`, the label is empty, and the actions are `AXOpen`, `AXShowMenu`,
    /// `AXConfirm` — no `AXPress`. The rectangle is per row, which is what tells
    /// two rows apart from one row delivered twice.
    fn zeile(name: &str, y: f64) -> Node {
        let mut n = knopf("");
        n.role = "AXTextField".into();
        n.subrole = "AXOutlineRow".into();
        n.value = name.into();
        n.actions = vec!["AXOpen".into(), "AXShowMenu".into(), "AXConfirm".into()];
        n.bounds = Rect::new(60.0, y, 300.0, 20.0);
        n.id = NodeId::derive("app", "win", "AXTextField", "", &[y as u32]);
        n
    }

    #[test]
    fn role_qualified_duplicate_fields_still_refuse() {
        let mut first = knopf("Note");
        first.role = "AXTextField".into();
        first.id = NodeId(101);
        let mut second = first.clone();
        second.id = NodeId(102);
        second.bounds.y += 40.0;
        match outcome(&[first, second], "TextField \"Note\"", false) {
            Outcome::Shared(tie) => assert_eq!(tie.total, 2),
            other => panic!("identical field names must remain ambiguous: {other:?}"),
        }
    }

    /// Several elements at one score: the ranker does not choose, and neither
    /// does this. The message names what is there and what a person can do.
    #[test]
    fn a_tie_refuses_and_names_what_it_saw() {
        // A goal naming a file that is not in the window: every row answers to
        // `.txt`, which is the hazard measured on a real Finder window (291 rows
        // at 45 points for a file that was not there).
        let nodes = vec![
            zeile("f1.txt", 100.0),
            zeile("f77.txt", 120.0),
            zeile("Rechnung.txt", 140.0),
            zeile("notiz.txt", 160.0),
        ];
        match outcome(&nodes, "f999.txt", false) {
            Outcome::Shared(tie) => {
                assert_eq!(tie.total, 4, "all four rows answer to `.txt`");
                assert_eq!(
                    tie.kind,
                    TieKind::Score(45),
                    "value 35 + target role 10, no AXPress"
                );
                assert_eq!(tie.named.len(), MAX_NAMED, "three named, then the count");
                assert!(!tie.same_name(), "four different files");
                let line = tie.named_line();
                assert!(line.contains("f1.txt"), "{line}");
                assert!(line.ends_with("and 1 more"), "{line}");
                let sentence = tie.sentence();
                assert!(sentence.contains("4 element(s) score 45"), "{sentence}");
                assert!(sentence.contains("rustdive plan"), "{sentence}");
            }
            other => panic!("a shared best score is a tie: {other:?}"),
        }
        // And the two-way shape presses nothing: `run`'s `--pixels` branch and
        // every caller that only asks "may I press?" read this.
        assert!(outcome(&nodes, "f999.txt", false).into_result().is_err());
    }

    /// Two identical buttons of one dialog are the ambiguity this refuses.
    #[test]
    fn two_elements_with_one_name_are_a_real_ambiguity() {
        let a = knopf("Sichern");
        let mut b = knopf("Sichern");
        b.id = NodeId::derive("app", "win", "AXButton", "Sichern", &[1]);
        b.bounds = Rect::new(120.0, 100.0, 80.0, 24.0);

        match outcome(&[a, b], "Sichern", false) {
            Outcome::Shared(tie) => {
                assert_eq!(tie.total, 2);
                assert!(tie.same_name(), "one name, two elements");
                assert_eq!(
                    tie.named_line(),
                    "2 element(s), all called Tab \"Sichern\"",
                    "naming it twice would read like a mistake"
                );
            }
            other => panic!("two buttons called Sichern are two answers: {other:?}"),
        }
    }

    /// The platform delivers one control more than once. That is not a tie.
    ///
    /// Measured on a WebKit button: three nodes, one label, one rectangle, three
    /// ids — the id comes from the position in the walk. Counting those as two
    /// answers refused a goal that was unambiguous to anyone looking at the screen.
    #[test]
    fn a_duplicate_delivery_is_not_a_tie() {
        let a = knopf("Save");
        let mut b = a.clone();
        b.id = NodeId::derive("app", "win", "AXButton", "Save", &[1]);
        // Same role, label, value, identifier and rectangle — only the id differs.

        match outcome(&[a.clone(), b], "Save", false) {
            Outcome::One(choice) => assert_eq!(choice.node.label, "Save"),
            other => panic!("one element delivered twice is one element: {other:?}"),
        }

        // The control: move the second one and it becomes a second element — and
        // then the two are a tie, because nothing else separates them.
        let mut moved = a.clone();
        moved.id = NodeId::derive("app", "win", "AXButton", "Save", &[1]);
        moved.bounds = Rect::new(10.0, 140.0, 80.0, 24.0);
        assert!(matches!(
            outcome(&[a, moved], "Save", false),
            Outcome::Shared(_)
        ));
    }

    /// A single candidate resolves exactly as before — and a near miss is not a
    /// tie: the margin rules of path 2 decide what is close, this decides only
    /// what is equal.
    #[test]
    fn a_single_candidate_still_resolves() {
        let nodes = vec![
            zeile("f77.txt", 100.0),
            zeile("f1.txt", 120.0),
            zeile("Rechnung.PNG", 140.0),
        ];
        match outcome(&nodes, "f77.txt", false) {
            Outcome::One(choice) => {
                assert_eq!(choice.node.value, "f77.txt");
                assert_eq!(choice.name, "f77.txt");
                assert!(
                    choice.source().contains("name is exact"),
                    "the name is the whole goal: {}",
                    choice.source()
                );
            }
            other => panic!("one row carries this name: {other:?}"),
        }

        // A near miss is not a tie: two candidates at *different* scores are
        // decided by the scores, as they always were. Only equality is a refusal.
        let rows = vec![
            zeile("Rechnung.txt", 100.0),
            zeile("Rechnung 2026.txt", 120.0),
        ];
        match outcome(&rows, "Rechnung 2026", false) {
            Outcome::One(choice) => assert_eq!(choice.name, "Rechnung 2026.txt"),
            other => panic!("the fuller name wins by its words: {other:?}"),
        }
    }

    /// The line under "Goal" carries the name that matched, not the label.
    ///
    /// Measured: for a Finder row the label is empty and the file name stands in
    /// `value`, so the report used to print `TextField ""` for a file it had found
    /// correctly.
    #[test]
    fn the_name_that_matched_is_printed_not_the_label() {
        let nodes = vec![zeile("f145.txt", 100.0)];
        let choice = resolve(&nodes, "f145.txt", false).expect("the row is there");
        assert_eq!(choice.node.label, "", "the trap: the label says nothing");
        assert_eq!(choice.named(), "TextField \"f145.txt\"");
    }

    /// The chain ends on a tie and presses nothing: nothing failed, and nothing
    /// may be guessed. The journal says `ambiguous` and carries the candidates.
    #[test]
    fn a_tie_ends_the_chain_without_a_press() {
        let path = journal("tie");
        let a = knopf("Sichern");
        let mut b = knopf("Sichern");
        b.id = NodeId::derive("app", "win", "AXButton", "Sichern", &[1]);
        b.bounds = Rect::new(120.0, 100.0, 80.0, 24.0);
        let mut host = Attrappe::neu(vec![a, b], Vec::new());
        let goals = vec!["Sichern".to_string(), "Sichern".into()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(summary.stop, Stop::Ambiguous);
        assert_eq!(summary.stopped_at, Some(1));
        assert!(host.gedrueckt.is_empty(), "nothing is pressed on a tie");
        assert!(!summary.ok());
        assert!(
            summary.reports.is_empty(),
            "a step that never chose has no verdict — and therefore no report"
        );

        let text = std::fs::read_to_string(&path).expect("journal must be there");
        assert!(text.contains("abort=ambiguous"), "{text}");
        assert!(text.contains("Tab"), "the candidate is named: {text}");
    }

    /// The service's road, which is `resolve_deep`: `choice` is the only field it
    /// reads before it publishes a target, so a tie has to land there as "there is
    /// nothing to press" — and the finding travels beside it.
    #[test]
    fn the_service_path_carries_the_tie_and_no_target() {
        let a = knopf("Sichern");
        let mut b = knopf("Sichern");
        b.id = NodeId::derive("app", "win", "AXButton", "Sichern", &[1]);
        b.bounds = Rect::new(120.0, 100.0, 80.0, 24.0);
        let nodes = vec![a, b];

        let deep = resolve_deep(&nodes, "Sichern", false);
        assert!(
            deep.choice.is_err(),
            "no target, so the service publishes none"
        );
        let tie = deep.tie.as_ref().expect("the finding is carried");
        assert_eq!(tie.total, 2);
        assert!(deep.phrases.is_empty(), "a tie buys no model round trip");
        assert!(deep.expand_ms.is_none(), "and claims none");
        assert!(matches!(deep.verdict(), Outcome::Shared(_)));
    }

    // ------------------------------------------------------- the yield window

    /// Both spellings of the setting, and a bare number that is not it.
    ///
    /// `--yield-ms 400` was refused as a goal word until now: the command line's
    /// positional parser dropped the flag and left `400` behind as a step. The
    /// value is read here, so `400` never becomes a step — and a `400` that no
    /// flag precedes stays a goal, because this is not a scan for digits.
    #[test]
    fn both_spellings_of_the_yield_window_count() {
        let args = |line: &str| -> Vec<String> { line.split(' ').map(String::from).collect() };

        assert_eq!(
            yield_ms(&args("rustdive task --pid 679 --yield-ms=400 next"), None),
            400,
            "the = spelling"
        );
        assert_eq!(
            yield_ms(&args("rustdive task --pid 679 --yield-ms 400 next"), None),
            400,
            "the spaced spelling"
        );
        assert_eq!(
            yield_ms(&args("rustdive task --pid 679 next"), None),
            YIELD_MS,
            "no flag, no setting"
        );
        assert_eq!(
            yield_ms(&args("rustdive task --pid 679 next 400"), None),
            YIELD_MS,
            "a bare number is a goal, not the window"
        );
        assert_eq!(
            yield_ms(&args("rustdive task next"), Some("250")),
            250,
            "the environment is the fallback"
        );
        // Zero would switch the rule off while looking like a setting.
        assert_eq!(yield_ms(&args("rustdive task --yield-ms 0 next"), None), 1);
        assert_eq!(
            yield_ms(&args("rustdive task --yield-ms=999999 next"), None),
            60_000,
            "a minute is the ceiling: beyond it every chain near a typist would stop"
        );
    }

    /// A bought phrase list must do the work a fresh one would — without a model.
    ///
    /// The goal names nothing a model could plausibly turn into "Weiter" (there
    /// is no server on CI and Apple's model is on every macOS 26 test Mac), so
    /// `resolve_deep` cannot find this label: the phrase "Weiter" is nowhere in
    /// the goal. That makes the test proof rather than decoration — a miss here
    /// would mean `resolve_deep_with` ignored the phrases it was handed.
    #[test]
    fn gekaufte_phrase_loest_ohne_modell_auf() {
        let nodes = vec![knopf("Weiter")];
        let goal = "frobnicate the widget";
        assert!(
            resolve_deep(&nodes, goal, false).choice.is_err(),
            "without phrases no expansion names this label, so the goal must miss"
        );

        let deep = resolve_deep_with(
            &nodes,
            goal,
            false,
            vec!["Weiter".to_string()],
            Some("stub · remembered".to_string()),
            None,
            None,
        );
        let choice = deep.choice.expect("the bought phrase must resolve");
        assert_eq!(choice.node.label, "Weiter");
        assert_eq!(deep.phrases, vec!["Weiter".to_string()]);
    }

    /// A deterministic hit does not consult the phrases, even when it has some.
    ///
    /// This is what keeps the common case at 1.2 ms: the cache must not turn a
    /// free answer into a replay of a stale list, and the report must not claim a
    /// model was involved when the tree already said it.
    #[test]
    fn treffer_im_baum_ignoriert_die_gekauften_phrasen() {
        let nodes = vec![knopf("Save")];
        let deep = resolve_deep_with(
            &nodes,
            "Save",
            false,
            vec!["Something else".to_string()],
            Some("stub · remembered".to_string()),
            None,
            None,
        );
        let choice = deep.choice.expect("exact label must be found");
        assert_eq!(choice.node.label, "Save");
        assert!(deep.phrases.is_empty(), "no phrase was needed");
        assert!(deep.label.is_none(), "and no model may be claimed");
        assert!(deep.expand_ms.is_none());
    }

    // ------------------------------------------------------ barge-in and yield

    /// Seconds since the epoch, the base the interrupt marker is written in.
    fn now_s() -> f64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0)
    }

    /// A host that writes the one-shot while it is being used — the only way to
    /// test an interrupt that arrives *during* a step without a second process.
    struct WritesDuringStep {
        /// Write the marker while the press of a step happens.
        on_press: bool,
        /// Or after this many postcondition pieces (1-based), 0 for never.
        after_piece: usize,
        /// What the postcondition reports. Green lets a step end by itself, so the
        /// marker stays for the next step; red keeps the wait running, which is
        /// the state an interrupt has to be able to end.
        gruen: bool,
        marker: PathBuf,
        pieces: Vec<u64>,
        presses: usize,
    }

    impl WritesDuringStep {
        fn neu(path: &Path) -> WritesDuringStep {
            WritesDuringStep {
                on_press: false,
                after_piece: 0,
                gruen: true,
                marker: marker_path(path),
                pieces: Vec::new(),
                presses: 0,
            }
        }

        fn write(&self) {
            assert!(
                rustdive_core::kill::set_barge_in_at(&self.marker, now_s()).is_ok(),
                "the interrupt marker must be writable"
            );
        }
    }

    impl Host for WritesDuringStep {
        fn capture(&mut self) -> Result<SceneSnapshot, String> {
            Ok(snapshot(vec![knopf("next")]))
        }

        fn front(&mut self) -> Option<i32> {
            Some(4711)
        }

        fn press(&mut self, _id: NodeId) -> Result<Press, String> {
            self.presses += 1;
            if self.on_press {
                self.write();
            }
            Ok(Press {
                action: "AXPress".into(),
                performed: true,
            })
        }

        fn settle(
            &mut self,
            _before: &SceneSnapshot,
            _node: NodeId,
            _front_before: Option<i32>,
            budget_ms: u64,
            _expect: Option<&Expect>,
        ) -> Result<Verdict, String> {
            self.pieces.push(budget_ms);
            if self.after_piece > 0 && self.pieces.len() == self.after_piece {
                self.write();
            }
            Ok(verdict(self.gruen))
        }
    }

    /// The step in flight ends, the chain ends, and nothing is reported as red.
    #[test]
    fn a_one_shot_ends_the_chain_and_is_not_a_red_step() {
        let path = journal("once");
        let mut host = WritesDuringStep::neu(&path);
        host.on_press = true;
        let goals = vec!["next".to_string(), "next".into(), "next".into()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(summary.stop, Stop::BargeIn);
        assert_eq!(summary.stopped_at, Some(2), "the step after the press");
        assert_eq!(host.presses, 1, "the second step never pressed");
        assert_eq!(
            summary.reports.len(),
            1,
            "one step done, the next never ran"
        );
        assert_eq!(summary.reports[0].reason, "green");
        assert!(!summary.ok(), "an interrupted run is not a success");

        let text = std::fs::read_to_string(&path).expect("journal");
        assert!(text.contains("abort=barge-in"), "{text}");
        assert!(
            !host.marker.exists(),
            "the one-shot must be consumed, not left behind"
        );
    }

    /// The same chain, immediately afterwards, runs to the end: a consumed
    /// one-shot does not fire a second time.
    #[test]
    fn a_consumed_one_shot_does_not_end_the_next_run() {
        let path = journal("once-twice");
        let mut host = WritesDuringStep::neu(&path);
        host.on_press = true;
        let goals = vec!["next".to_string(), "next".into(), "next".into()];

        let first = run_chain(&mut host, &goals, &einstellungen(&path, true));
        assert_eq!(first.stop, Stop::BargeIn);

        let mut second_host = WritesDuringStep::neu(&path);
        let second = run_chain(&mut second_host, &goals, &einstellungen(&path, true));
        assert_eq!(
            second.stop,
            Stop::Kein,
            "without a marker the chain runs through"
        );
    }

    /// `rustdive stop --once` during the postcondition wait ends the step there,
    /// and the wait is looked at in pieces rather than in one budget.
    #[test]
    fn the_postcondition_wait_is_looked_at_in_pieces() {
        let path = journal("once-wait");
        let mut host = WritesDuringStep::neu(&path);
        host.after_piece = 2;
        host.gruen = false;
        let goals = vec!["next".to_string(), "next".into()];

        let mut settings = einstellungen(&path, true);
        settings.budget_ms = 400;
        let summary = run_chain(&mut host, &goals, &settings);

        assert_eq!(summary.stop, Stop::BargeIn);
        assert_eq!(
            host.pieces.len(),
            2,
            "the interrupt ended the wait after two pieces: {:?}",
            host.pieces
        );
        assert!(
            host.pieces.iter().all(|ms| *ms <= SETTLE_CHUNK_MS),
            "no piece may be longer than the chunk: {:?}",
            host.pieces
        );
        assert!(
            summary.reports.is_empty(),
            "a step that was interrupted has no verdict — and therefore no report"
        );
    }

    /// A person at the machine ends the chain, and the journal says who it was.
    #[test]
    fn a_person_at_the_machine_ends_the_chain() {
        let path = journal("human");
        let mut host = Attrappe::neu(vec![knopf("next")], Vec::new());
        let goals = vec!["next".to_string(), "next".into()];
        let mut settings = einstellungen(&path, true);
        settings.yield_ms = YIELD_MS;
        // 0 s ago: the person typed just now, and after the chain started.
        settings.human_input = || Some(0.0);

        let summary = run_chain(&mut host, &goals, &settings);

        assert_eq!(summary.stop, Stop::HumanInput);
        assert_eq!(summary.stopped_at, Some(1));
        assert!(host.gedrueckt.is_empty(), "nothing is pressed");
        let text = std::fs::read_to_string(&path).expect("journal");
        assert!(text.contains("abort=human-input"), "{text}");
    }

    /// The keystroke that started the chain is the command, not an intervention —
    /// otherwise every chain would abort at its first step.
    #[test]
    fn the_keystroke_that_started_the_chain_is_not_an_intervention() {
        let path = journal("launch");
        let mut host = Attrappe::neu(vec![knopf("next")], Vec::new());
        let goals: Vec<String> = vec!["next".into(), "next".into(), "next".into()];
        let mut settings = einstellungen(&path, true);
        settings.yield_ms = YIELD_MS;
        // 0.4 s ago: older than the moment this chain started, and younger than
        // the window — exactly the shape of the Return that started it.
        settings.human_input = || Some(0.4);

        let summary = run_chain(&mut host, &goals, &settings);

        assert_eq!(
            summary.stop,
            Stop::Kein,
            "the launch must not stop the chain"
        );
        assert_eq!(host.gedrueckt.len(), 3);
    }

    /// An event older than the window is not about this run either, even when a
    /// long chain makes its age look "before the start".
    #[test]
    fn an_event_older_than_the_window_does_not_end_the_chain() {
        let path = journal("stale-human");
        let mut host = Attrappe::neu(vec![knopf("next")], Vec::new());
        let goals = vec!["next".to_string()];
        let mut settings = einstellungen(&path, true);
        settings.yield_ms = 10;
        settings.human_input = || Some(30.0);

        assert_eq!(
            run_chain(&mut host, &goals, &settings).stop,
            Stop::Kein,
            "a reading outside the window says nothing about this run"
        );
    }

    /// A missing reading is no reading: an unreadable HID state must not stop the
    /// chain, because it says nothing about the person.
    #[test]
    fn no_reading_is_no_intervention() {
        let path = journal("noreading");
        let mut host = Attrappe::neu(vec![knopf("next")], Vec::new());
        let mut settings = einstellungen(&path, true);
        settings.yield_ms = YIELD_MS;
        settings.human_input = || None;
        let goals = vec!["next".to_string()];

        assert_eq!(
            run_chain(&mut host, &goals, &settings).stop,
            Stop::Kein,
            "None means not measurable, not zero"
        );
    }

    /// A spoken or canonical app name matches the window owner's name.
    #[test]
    fn app_names_match_across_spellings() {
        assert!(same_app("Notes", "Notizen"));
        assert!(same_app("Notizen", "Notes"));
        assert!(same_app("notes", "Notizen"));
        assert!(same_app("TextEdit", "TextEdit"));
        assert!(same_app("Safari", "Safari"));
        assert!(same_app("/Applications/Mail.app", "Mail"));
        assert!(same_app("Mail", "/Applications/Mail.app"));
        assert!(same_app("/Applications/Safari.app", "Safari"));
        assert!(!same_app("Notes", "Finder"));
        assert!(!same_app("", "Finder"));
        assert!(!same_app("Mail", "MailMate"));
        assert!(!same_app("MailMate", "Mail"));
        assert!(!same_app("Safari", "Safari Technology Preview"));
        assert!(!same_app("Safari Technology Preview", "Safari"));
    }

    #[test]
    fn curl_args_bound_protocols_and_share_a_cookie_jar() {
        let jar = std::path::Path::new("/tmp/x/http_cookies.txt");
        let args = curl_args(jar);
        let has = |pair: &[&str]| {
            args.windows(pair.len())
                .any(|w| w.iter().zip(pair).all(|(a, b)| a == b))
        };
        assert!(has(&["--proto", "=http,https"]));
        assert!(has(&["--proto-redir", "=http,https"]));
        assert!(has(&["--max-redirs", "5"]));
        assert!(has(&["-c", "/tmp/x/http_cookies.txt"]));
        assert!(has(&["-b", "/tmp/x/http_cookies.txt"]));
        assert!(
            !args.iter().any(|a| a == "-L" || a == "-sL"),
            "redirects are followed manually, never by curl -L: {args:?}"
        );
        assert!(
            !args.iter().any(|a| a == "--resolve"),
            "address pins are per hop via resolve_args, never baked into the shared args"
        );
    }

    #[test]
    fn resolve_args_pin_only_the_validated_host_port_and_addresses() {
        let pin = |scheme: &str, host: &str, port: u16, ips: &[&str]| PublicUrl {
            scheme: scheme.into(),
            host: host.into(),
            port,
            ips: ips.iter().map(|s| s.parse().expect("ip literal")).collect(),
        };
        assert_eq!(
            resolve_args(&pin(
                "https",
                "example.com",
                443,
                &["93.184.216.34", "2606:2800:220:1:248:1893:25c8:1946"],
            )),
            vec![
                "--resolve".to_string(),
                "example.com:443:93.184.216.34,[2606:2800:220:1:248:1893:25c8:1946]".to_string(),
            ]
        );
        assert_eq!(
            resolve_args(&pin("http", "example.com", 8080, &["93.184.216.34"])),
            vec![
                "--resolve".to_string(),
                "example.com:8080:93.184.216.34".to_string(),
            ]
        );
        // Strict IP-literal hosts connect without DNS, so no pin is emitted.
        assert!(resolve_args(&pin("http", "93.184.216.34", 80, &[])).is_empty());
        assert!(resolve_args(&pin("http", "93.184.216.34", 80, &["93.184.216.34"])).is_empty());
        assert!(
            resolve_args(&pin(
                "https",
                "2606:2800:220:1:248:1893:25c8:1946",
                443,
                &["2606:2800:220:1:248:1893:25c8:1946"],
            ))
            .is_empty()
        );
        // A pin names only its own host:port, never a different host.
        let pin_args = resolve_args(&pin("https", "good.example", 443, &["93.184.216.34"]));
        assert_eq!(pin_args.len(), 2);
        assert!(pin_args[1].starts_with("good.example:443:"));
        assert!(!pin_args[1].contains("evil.example"));
        // Validated results carry into the pin: DNS/lenient results are pinned,
        // strict literals need none.
        let literal = validate_fetch_url("http://93.184.216.34/").expect("public literal");
        assert!(literal.ips.is_empty());
        assert!(resolve_args(&literal).is_empty());
        let numeric = validate_fetch_url("http://1572395042/").expect("public numeric form");
        assert_eq!(
            numeric.ips,
            vec!["93.184.216.34".parse::<std::net::IpAddr>().unwrap()]
        );
        assert_eq!(
            resolve_args(&numeric),
            vec![
                "--resolve".to_string(),
                "1572395042:80:93.184.216.34".to_string(),
            ]
        );
        let v6 = validate_fetch_url("https://[2606:2800:220:1:248:1893:25c8:1946]/")
            .expect("public IPv6 literal");
        assert!(v6.ips.is_empty());
        assert!(resolve_args(&v6).is_empty());
    }

    #[test]
    fn only_plain_http_urls_parse() {
        assert_eq!(
            parse_http_url("http://example.com/a?b=1").expect("plain"),
            PublicUrl {
                scheme: "http".into(),
                host: "example.com".into(),
                port: 80,
                ips: Vec::new()
            }
        );
        assert_eq!(
            parse_http_url("https://user:pw@Example.COM:8443/x")
                .expect("userinfo stripped")
                .host,
            "example.com"
        );
        assert_eq!(parse_http_url("https://example.com/").unwrap().port, 443);
        assert_eq!(
            parse_http_url("http://[2606:2800:220:1:248:1893:25c8:1946]/")
                .unwrap()
                .host,
            "2606:2800:220:1:248:1893:25c8:1946"
        );
        for bad in [
            "ftp://example.com/x",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "http://",
            "http://exa mple.com/",
            "http://example.com\nevil",
            "http://example.com:0/",
            "http://example.com:99999/",
            "http://::1/",
        ] {
            assert!(parse_http_url(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn local_and_private_addresses_are_blocked() {
        use std::net::IpAddr;
        let blocked = [
            "127.0.0.1",
            "127.255.255.254",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.10",
            "169.254.169.254",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "100.64.0.1",
            "::1",
            "::",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
        ];
        for s in blocked {
            let ip: IpAddr = s.parse().expect("ip literal");
            assert!(blocked_ip(ip), "{s} must be blocked");
        }
        for s in [
            "93.184.216.34",
            "8.8.8.8",
            "2606:2800:220:1:248:1893:25c8:1946",
            "2001:4860:4860::8888",
        ] {
            let ip: IpAddr = s.parse().expect("ip literal");
            assert!(!blocked_ip(ip), "{s} must stay reachable");
        }
    }

    #[test]
    fn lenient_numeric_ipv4_forms_are_recognised() {
        use std::net::Ipv4Addr;
        assert_eq!(
            parse_lenient_ipv4("2130706433"),
            Some(Ipv4Addr::new(127, 0, 0, 1))
        );
        assert_eq!(
            parse_lenient_ipv4("0x7f000001"),
            Some(Ipv4Addr::new(127, 0, 0, 1))
        );
        assert_eq!(
            parse_lenient_ipv4("127.1"),
            Some(Ipv4Addr::new(127, 0, 0, 1))
        );
        assert_eq!(
            parse_lenient_ipv4("0177.0.0.1"),
            Some(Ipv4Addr::new(127, 0, 0, 1))
        );
        assert_eq!(parse_lenient_ipv4("example.com"), None);
        assert_eq!(parse_lenient_ipv4("1.2.3.4.5"), None);
        assert_eq!(parse_lenient_ipv4("999.1.1.1"), None);
    }

    #[test]
    fn fetch_url_validation_refuses_local_targets_without_network() {
        let refused = [
            "http://localhost/",
            "http://LOCALHOST./",
            "http://app.localhost/x",
            "http://127.0.0.1/",
            "http://127.1/",
            "http://2130706433/",
            "http://0x7f000001/",
            "http://0177.0.0.1/",
            "http://[::1]/",
            "http://[::ffff:127.0.0.1]/",
            "http://10.1.2.3/",
            "http://172.16.5.5/",
            "http://192.168.0.5/",
            "http://169.254.169.254/latest/meta-data/",
            "http://0.0.0.0/",
            "http://224.0.0.1/",
            "http://255.255.255.255/",
            "http://[fe80::1]/",
            "http://[fd00::1]/",
            "https://user@127.0.0.1/",
            "ftp://example.com/",
        ];
        for url in refused {
            assert!(
                validate_fetch_url(url).is_err(),
                "{url} must be refused by the SSRF guard"
            );
        }
        assert!(validate_fetch_url("http://93.184.216.34/").is_ok());
        assert!(validate_fetch_url("https://[2606:2800:220:1:248:1893:25c8:1946]/").is_ok());
    }

    #[test]
    fn curl_output_splits_body_status_and_redirect() {
        let raw = format!("<html>ok</html>{CURL_META_MARKER}200\n");
        let (body, status, redirect) = parse_curl_output(&raw).expect("parsed");
        assert_eq!(body, "<html>ok</html>");
        assert_eq!(status, 200);
        assert_eq!(redirect, "");

        let raw = format!("moved{CURL_META_MARKER}302\nhttps://example.com/next\n");
        let (_, status, redirect) = parse_curl_output(&raw).expect("parsed");
        assert_eq!(status, 302);
        assert_eq!(redirect, "https://example.com/next");

        let forged = format!("body{CURL_META_MARKER}fake{CURL_META_MARKER}404\n");
        let (body, status, _) = parse_curl_output(&forged).expect("last marker wins");
        assert!(body.ends_with("fake"), "{body:?}");
        assert_eq!(status, 404);
        assert!(parse_curl_output("no metadata").is_err());
    }

    #[test]
    fn protected_locations_are_refused_under_home() {
        let Ok(home) = std::env::var("HOME") else {
            return;
        };
        let denied = [
            ".ssh/id_ed25519",
            ".aws/credentials",
            ".gnupg/secring.gpg",
            ".config/gcloud/credentials.db",
            ".local/share/keyrings/login.keyring",
            ".kube/config",
            ".docker/config.json",
            ".netrc",
            ".git-credentials",
            ".password-store/site.gpg",
            "Library/Keychains/login.keychain-db",
            "Library/Cookies/Cookies.binarycookies",
            "Library/Mail/V10/MailData",
            "Library/Messages/chat.db",
            "Library/Safari/History.db",
            "Library/Application Support/rustdive/config.json",
            ".qoder/settings.json",
        ];
        for rel in denied {
            let path = format!("{home}/{rel}");
            let err = scoped_path(&path, false).expect_err(&format!("{rel} must be refused"));
            assert!(err.contains("protected location"), "{rel}: {err}");
        }
    }

    #[test]
    fn ordinary_home_and_temp_paths_stay_allowed() {
        let Ok(home) = std::env::var("HOME") else {
            return;
        };
        let ok = format!("{home}/rustdive-scoped-test-{}", std::process::id());
        assert!(scoped_path(&ok, false).is_ok());
        let tmp = std::env::temp_dir().join(format!("rustdive-scoped-tmp-{}", std::process::id()));
        assert!(scoped_path(&tmp.display().to_string(), false).is_ok());
        assert!(scoped_path("/etc/passwd", false).is_err());
        assert!(scoped_path("relative/path", false).is_err());
    }
}
