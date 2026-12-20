//! `rustdive text` — what a window says, and typing into a field found by name.
//!
//! Two questions, one verb, because they are the two halves of the same job. An
//! agent that fills in a form first has to read what is on screen — the static
//! texts, the contents of the fields, the names of the buttons and rows — and
//! then has to get a name right: "type into the field that says Search". Both
//! answers are text; neither is a coordinate.
//!
//! `dump` answers neither well. It prints every node, including the ones with no
//! word on them, and it never says which node holds the keyboard focus. This
//! module reads the same tree and keeps only the nodes a person can read.
//!
//! The rule that shapes the whole file: a name is resolved, never ranked by
//! luck. Two fields that answer to the same name are both printed and neither is
//! typed into. A coin flip on a name writes into the wrong form, and a keystroke
//! has no undo — the same reason typing needs `--pid` at all.
//!
//! Reading has no consequences and happens in this process. Typing does not:
//! the keystroke carries the permission of the program that posts it and the app
//! has to be in front, so it goes through the service. What proves that it
//! arrived is a second, fresh tree — the same read the first question uses.

use rustdive_core::{DisplayInfo, Node};
use rustdive_mac::ax::native::FocusProof;
use rustdive_mac::ax::{AppHandle, AxTree, Cf};

/// Roles that can hold typed text.
///
/// Search fields are usually an `AXTextField` with the subrole `AXSearchField`,
/// so the subrole alone would already cover most of them; a few readers report
/// `AXSearchField` as the role itself, which is why it stands here as well.
const TEXT_ROLES: [&str; 4] = ["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"];

/// How much of a text the one-line form shows. The JSON line always carries all
/// of it: a truncated value is a lie as soon as someone compares it.
const HUMAN_CHARS: usize = 72;

/// How many fields a refusal lists before it says "and n more".
const LISTED_FIELDS: usize = 8;

// ------------------------------------------------------------------ reading

/// `rustdive text` — one line per piece of visible text, plus a summary.
///
/// Without `--pid` the frontmost app is read, like `dump`: reading is harmless,
/// so the convenience costs nothing. Typing always needs a pid.
pub fn run(pid: Option<i32>, focus_only: bool, json: bool, limit: Option<usize>) -> bool {
    let display = rustdive_mac::display_info();
    let scale = match rustdive_mac::checked_display_scale(display) {
        Ok(scale) => scale,
        Err(error) => {
            eprintln!("{error}");
            return false;
        }
    };

    let started = std::time::Instant::now();
    let captured = match pid {
        Some(p) => AppHandle::attach(p, scale).and_then(|h| h.capture()),
        None => rustdive_mac::ax::capture_tree(scale),
    };
    let tree = match captured {
        Ok(t) => t,
        Err(e) => {
            eprintln!("AX tree not readable: {e}");
            eprintln!("Help: `rustdive doctor` shows which permission is missing.");
            return false;
        }
    };
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;

    let items: Vec<&Node> = if focus_only {
        match focused_of(&tree.nodes) {
            Some(n) => vec![n],
            None => {
                print_summary(&tree, display, &[], None, elapsed);
                eprintln!("Focus    nothing in this window has the keyboard focus");
                return false;
            }
        }
    } else {
        extract(&tree.nodes)
    };

    let printed = shown(items.len(), limit);
    for node in items.iter().take(printed) {
        if json {
            println!("{}", to_json(node));
        } else {
            println!("{}", human(node));
        }
    }

    let cut = cut_line(items.len(), limit);
    print_summary(&tree, display, &items, cut.as_deref(), elapsed);
    true
}

/// Every node that puts a word on the screen.
///
/// No list of roles, deliberately: a static text, a field's content, a button's
/// name, a row's label and a window's title are all text a person reads, and any
/// list of "text roles" would have to be kept in step with every app on the
/// machine. What is filtered is the other way round — nodes without a single
/// character (`AXGroup`, a separator, a field with no name and no content) and
/// nodes without an area, which are drawn nowhere and are therefore not visible.
fn extract(nodes: &[Node]) -> Vec<&Node> {
    nodes
        .iter()
        .filter(|n| n.bounds.area() > 0.0 && has_text(n))
        .collect()
}

fn has_text(node: &Node) -> bool {
    !node.label.trim().is_empty() || !node.value.trim().is_empty() || node.is_secure()
}

/// The element that takes the next keystroke.
///
/// Several nodes can carry `AXFocused` at the same time — a focused cell inside
/// a focused table, an editor inside a focused field, and measured in the Finder,
/// one focused cell per row. "What am I writing in" means the innermost one that
/// can take text, so a text input wins over anything else and, among equals, the
/// smaller area wins because that is the inner one.
fn focused_of(nodes: &[Node]) -> Option<&Node> {
    let mut best: Option<&Node> = None;
    for node in nodes.iter().filter(|n| n.focused) {
        best = Some(match best {
            None => node,
            Some(held) => match (is_text_input(node), is_text_input(held)) {
                (true, false) => node,
                (false, true) => held,
                _ if node.bounds.area() < held.bounds.area() => node,
                _ => held,
            },
        });
    }
    best
}

/// The value of a node, when it reports one at all.
///
/// A text field with nothing in it reports the empty string, and that is a
/// readable value — it is the case `--verify` exists for. A group or a cell with
/// no text reports nothing, and a read-back of "nothing" would compare equal to
/// "nothing" and call itself a pass.
fn readable_value(node: &Node) -> Option<&str> {
    if node.is_secure() {
        return None;
    }
    if is_text_input(node) || !node.value.is_empty() {
        Some(node.value.as_str())
    } else {
        None
    }
}

/// One JSON object per line, with the five things a caller needs to act.
fn to_json(node: &Node) -> String {
    serde_json::json!({
        "role": node.role,
        "label": node.label,
        "value": node.public_value(),
        "identifier": node.identifier,
        "rect": {
            "x": node.bounds.x,
            "y": node.bounds.y,
            "w": node.bounds.w,
            "h": node.bounds.h,
        },
        "focused": node.focused,
    })
    .to_string()
}

/// The same information for a person, on one line.
///
/// The text is quoted through `{:?}`, so a line break inside a value stays
/// inside the quotes instead of splitting the line — a static text with a return
/// in it would otherwise break the one-line-per-item contract.
fn human(node: &Node) -> String {
    let mut out = format!("{:<12}", node.role_short());
    if !node.label.trim().is_empty() {
        out.push(' ');
        out.push_str(&quoted(&node.label, HUMAN_CHARS));
    }
    let value = node.public_value();
    if !value.trim().is_empty() {
        out.push_str(" = ");
        out.push_str(&quoted(value, HUMAN_CHARS));
    } else if node.is_secure() {
        out.push_str(" = •••• (secure, hidden)");
    }
    out.push_str(&format!(
        " · {:.0},{:.0} {:.0}x{:.0}",
        node.bounds.x, node.bounds.y, node.bounds.w, node.bounds.h
    ));
    if node.focused {
        out.push_str(" · focused");
    }
    out
}

fn quoted(text: &str, max: usize) -> String {
    format!("{:?}", truncate(text, max))
}

fn truncate(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out
}

/// How many of the found items go out.
fn shown(total: usize, limit: Option<usize>) -> usize {
    match limit {
        Some(n) => total.min(n),
        None => total,
    }
}

/// The line that says the output was cut, or `None` when it was not.
///
/// It exists because the alternative is worse than a missing line: printing
/// `--limit` items while the count line speaks of all of them reads like a
/// complete list that happens to be short. Two numbers, both true — what was
/// found, and what was printed.
fn cut_line(total: usize, limit: Option<usize>) -> Option<String> {
    let printed = shown(total, limit);
    let wanted = limit?;
    (printed < total).then(|| format!("Shown    {printed} of {total} (--limit {wanted})"))
}

fn print_summary(
    tree: &AxTree,
    display: Option<DisplayInfo>,
    items: &[&Node],
    cut: Option<&str>,
    ms: f64,
) {
    if let Some(d) = display {
        eprintln!(
            "Display  {:.0}x{:.0} pt / {}x{} px · {:.2}x",
            d.logical_w(),
            d.logical_h(),
            d.physical_w,
            d.physical_h,
            d.scale.factor
        );
    }
    eprintln!("App      {} (pid {})", tree.app_id, tree.pid);
    let labelled = items.iter().filter(|n| !n.label.trim().is_empty()).count();
    let valued = items.iter().filter(|n| !n.value.trim().is_empty()).count();
    let focused = items.iter().filter(|n| n.focused).count();
    eprintln!(
        "Text     {} items · {} with a label · {} with a value · {} focused · {} of {} windows",
        items.len(),
        labelled,
        valued,
        focused,
        tree.windows_read,
        tree.windows
    );
    if tree.degraded || tree.truncated {
        eprintln!("WARNING  tree incomplete — text may be missing");
    }
    eprintln!("Time     {ms:.2} ms");
    eprintln!(
        "  of it  frontmost {:.1} · create {:.1} · windows {:.1} · walk {:.1}",
        tree.timings.frontmost_ms,
        tree.timings.create_ms,
        tree.timings.windows_ms,
        tree.timings.walk_ms
    );
    if let Some(line) = cut {
        eprintln!("{line}");
    }
}

// ------------------------------------------------------------- field by name

/// The five strings of a field that a name can match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `AXTitle`, `AXDescription` — or the prompt, once the field has content.
    Label,
    /// The same attribute on a field that is still empty: what it shows is the
    /// prompt, not a name.
    Placeholder,
    /// `AXIdentifier`.
    Identifier,
    /// `AXValue` — what is in the field.
    Value,
    /// `AXSubrole` — what kind of control it is, e.g. `AXSearchField`.
    Subrole,
}

impl Source {
    /// Which kind of signal this source is. A prompt and a name are one signal:
    /// they are the same attribute, and which of the two it is depends only on
    /// whether the field has content yet.
    fn kind(self) -> Kind {
        match self {
            Source::Label | Source::Placeholder => Kind::Label,
            Source::Identifier => Kind::Identifier,
            Source::Value => Kind::Value,
            Source::Subrole => Kind::Subrole,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Source::Label => "label",
            Source::Placeholder => "prompt",
            Source::Identifier => "identifier",
            Source::Value => "value",
            Source::Subrole => "subrole",
        }
    }
}

/// How completely a string matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Strength {
    /// The name stands inside the string.
    Contains,
    /// The name is the whole string.
    Exact,
}

/// Which kind of signal answered. Ordered weakest first.
///
/// Label above identifier above value, the same order `plan` uses when it ranks
/// a label hit above an identifier hit: a field that says on its face that it is
/// the search field is a better answer than one whose internal name happens to
/// be `search`. The subrole is last, exactly as in `plan`: it names the kind of
/// control, not the one the person meant, and it is the source that has to stand
/// in when the platform publishes nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Subrole,
    Value,
    Identifier,
    Label,
}

/// One string of a field that answered to the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    pub strength: Strength,
    pub source: Source,
}

impl Hit {
    /// Exactness first, then the kind of signal.
    ///
    /// The other order would let a field whose label merely contains the name
    /// beat a field whose identifier *is* the name, and that is the wrong way
    /// round: how completely the name matches is the first question, where it
    /// matched is the second.
    fn rank(self) -> (Strength, Kind) {
        (self.strength, self.source.kind())
    }

    fn describe(self) -> String {
        let strength = match self.strength {
            Strength::Exact => "exact",
            Strength::Contains => "contains",
        };
        format!("{} {strength}", self.source.name())
    }
}

/// Can this node take typed text?
pub(crate) fn is_text_input(node: &Node) -> bool {
    // Secure role-form fields must resolve as fields so the caller reaches the
    // explicit secure refusal instead of treating them as generic controls.
    node.is_secure()
        || TEXT_ROLES.contains(&node.role.as_str())
        // `AXSearchField` as a subrole on some other role is a search field on
        // most systems — but not on all: measured in the Finder toolbar, the
        // button that *opens* the search field carries exactly this subrole, and
        // pressing it is not typing into it.
        || (node.subrole == "AXSearchField" && node.role != "AXButton")
}

/// Case, whitespace and the punctuation a prompt carries.
///
/// "Search", "search" and "Search:" are one name on screen. Deliberately no
/// diacritic folding and no fuzzy distance: both would turn a refusal into a
/// guess, and a guess is what this file is here to prevent.
fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut space = false;
    for c in text.trim().to_lowercase().chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
    }
    while out.ends_with(':') || out.ends_with('…') {
        out.pop();
    }
    if out.ends_with("...") {
        out.truncate(out.len() - 3);
    }
    out.trim_end().to_string()
}

/// The five strings of a field, normalised.
///
/// The prompt arrives in `label`: the tree reader folds `AXPlaceholderValue` into
/// the label when the element has no title and no description (see `label_of` in
/// ax.rs for why it is folded instead of carried beside it). What separates a
/// prompt from a name here is the value — an empty field shows its prompt, a
/// filled one shows its content — so the same string is reported as the source it
/// really is: `prompt` while there is nothing, `label` once the field has text.
///
/// The subrole is the last source because it is the one the platform publishes
/// when it publishes no name at all: the Finder search field has an empty title,
/// an empty value, an opaque identifier and no `AXPlaceholderValue` (measured;
/// see docs/measurements/text.md), and `AXSearchField` is the only word it says
/// about itself. It is stripped of the platform prefix, as in `plan::name_of`, so
/// the same control is called the same thing by both paths.
fn sources(node: &Node) -> [(Source, String); 5] {
    let label = normalize(&node.label);
    let (name, prompt) = if node.public_value().trim().is_empty() {
        (String::new(), label)
    } else {
        (label, String::new())
    };
    [
        (Source::Label, name),
        (Source::Placeholder, prompt),
        (Source::Identifier, normalize(&node.identifier)),
        (Source::Value, normalize(node.public_value())),
        (
            Source::Subrole,
            normalize(node.subrole.strip_prefix("AX").unwrap_or(&node.subrole)),
        ),
    ]
}

/// Exact, or contained — and never "contained" for a single character.
///
/// One letter stands inside almost every label on the screen. Matching it as
/// contained would make every field a candidate and every answer ambiguous.
fn strength_of(haystack: &str, wanted: &str) -> Option<Strength> {
    if haystack.is_empty() {
        return None;
    }
    if haystack == wanted {
        return Some(Strength::Exact);
    }
    if wanted.chars().count() >= 2 && haystack.contains(wanted) {
        return Some(Strength::Contains);
    }
    None
}

fn best_hit(node: &Node, wanted: &str) -> Option<Hit> {
    let mut best: Option<Hit> = None;
    for (source, text) in sources(node) {
        let Some(strength) = strength_of(&text, wanted) else {
            continue;
        };
        let hit = Hit { strength, source };
        if best.is_none_or(|held| hit.rank() > held.rank()) {
            best = Some(hit);
        }
    }
    best
}

/// A field that answers to the name, and how well.
#[derive(Debug, Clone, Copy)]
pub struct FieldMatch<'a> {
    pub node: &'a Node,
    pub hit: Hit,
}

impl FieldMatch<'_> {
    /// One line, for a refusal that has to name what it means.
    pub fn describe(&self) -> String {
        format!(
            "{} {:?} · {} · {:.0},{:.0} {:.0}x{:.0} · id {}",
            self.node.role_short(),
            truncate(&self.node.label, 48),
            self.hit.describe(),
            self.node.bounds.x,
            self.node.bounds.y,
            self.node.bounds.w,
            self.node.bounds.h,
            self.node.id.0
        )
    }
}

/// What a name resolves to among the fields of one window.
pub struct Resolution<'a> {
    /// Every field at the strongest level reached, in tree order. Empty when no
    /// field answers to the name at all.
    pub best: Vec<FieldMatch<'a>>,
    /// All text inputs of the window, so a refusal can say what does exist.
    pub fields: Vec<&'a Node>,
}

impl<'a> Resolution<'a> {
    /// The one answer — and only when there is exactly one, and it can be typed
    /// into. Ambiguity is not a coin flip.
    pub fn single(&self) -> Option<&FieldMatch<'a>> {
        match self.best.as_slice() {
            [only] if only.node.enabled => Some(only),
            _ => None,
        }
    }

    pub fn is_ambiguous(&self) -> bool {
        self.best.len() > 1
    }

    /// The single best match, when it exists but cannot be typed into.
    pub fn only_disabled(&self) -> Option<&FieldMatch<'a>> {
        match self.best.as_slice() {
            [only] if !only.node.enabled => Some(only),
            _ => None,
        }
    }
}

/// Two nodes that are the same element count once.
///
/// WebKit and Chromium hand out the same control two or three times with the
/// same role, the same text and the same rectangle — measured in this project on
/// a button, three nodes with one label. Counting those as two answers would
/// turn an unambiguous field into an ambiguity and refuse to type into a field
/// the user sees exactly once.
fn same_element(a: &Node, b: &Node) -> bool {
    a.role == b.role
        && a.label == b.label
        && a.value == b.value
        && a.identifier == b.identifier
        && a.bounds == b.bounds
}

/// Finds the field a name means, or says why there is no single answer.
pub fn resolve<'a>(nodes: &'a [Node], name: &str) -> Resolution<'a> {
    let wanted = normalize(name);
    let mut resolution = Resolution {
        best: Vec::new(),
        fields: Vec::new(),
    };
    if wanted.is_empty() {
        return resolution;
    }

    let mut strongest: Option<(Strength, Kind)> = None;
    for node in nodes
        .iter()
        .filter(|n| is_text_input(n) && n.bounds.area() > 0.0)
    {
        if resolution
            .fields
            .iter()
            .any(|held| same_element(held, node))
        {
            // The same element, delivered again: it takes no second place in
            // the list and cannot become a second answer.
            continue;
        }
        resolution.fields.push(node);

        let Some(hit) = best_hit(node, &wanted) else {
            continue;
        };
        let rank = hit.rank();
        match strongest {
            Some(held) if rank < held => {}
            Some(held) if rank == held => resolution.best.push(FieldMatch { node, hit }),
            _ => {
                strongest = Some(rank);
                resolution.best.clear();
                resolution.best.push(FieldMatch { node, hit });
            }
        }
    }
    resolution
}

// ------------------------------------------------------------------- typing

/// What reading the field back says about the text that was typed.
#[derive(Debug, PartialEq, Eq)]
pub enum Verified {
    /// The value is the old value, followed by the typed text.
    Appended,
    /// The text is in the value, but not at its end: the caret sat in the
    /// middle, or a selection was replaced.
    Inserted,
    /// The value did not change.
    Unchanged,
    /// The value changed, and the typed text is not in it.
    Missing,
    /// Nothing could be read back. Not a pass: a verification that reads nothing
    /// proves nothing, and calling that green is the one thing this must not do.
    Unreadable(String),
}

impl Verified {
    pub fn passed(&self) -> bool {
        matches!(self, Verified::Appended | Verified::Inserted)
    }

    /// The word a script greps for: `true`, `false`, or — a third state, and the
    /// reason it exists — `unverified`.
    pub fn tag(&self) -> &'static str {
        match self {
            Verified::Appended | Verified::Inserted => "true",
            Verified::Unchanged | Verified::Missing => "false",
            Verified::Unreadable(_) => "unverified",
        }
    }

    fn why(&self) -> String {
        match self {
            Verified::Appended => "the text is appended to the old value".to_string(),
            Verified::Inserted => "the text is in the value, but not at its end".to_string(),
            Verified::Unchanged => "the value did not change".to_string(),
            Verified::Missing => "the value changed, and the text is not in it".to_string(),
            Verified::Unreadable(reason) => reason.clone(),
        }
    }
}

/// Compares a value before and after typing.
///
/// Appending is the common case but not the only one: a field that focuses with
/// its content selected replaces it, and a caret in the middle inserts. Both
/// prove that the text arrived, which is the only claim made here — where it
/// landed is reported, not judged.
fn compare(before: &str, after: &str, text: &str) -> Verified {
    if after == before {
        return Verified::Unchanged;
    }
    if after.len() >= before.len() && after.starts_with(before) && after.ends_with(text) {
        return Verified::Appended;
    }
    if after.contains(text) {
        return Verified::Inserted;
    }
    Verified::Missing
}

/// `compare`, with the case where one of the two sides could not be read.
fn verify(before: Option<&str>, after: Option<&str>, text: &str) -> Verified {
    let (Some(before), Some(after)) = (before, after) else {
        let reason = if before.is_none() {
            "the value before typing could not be read"
        } else {
            "the value after typing could not be read"
        };
        return Verified::Unreadable(reason.to_string());
    };
    compare(before, after, text)
}

/// Tri-state verification for native typing: unreadable stays `None`, a real
/// negative comparison is `Some(false)`, and only proof is `Some(true)`.
pub(crate) fn verification_outcome(
    before: Option<&str>,
    after: Option<&str>,
    text: &str,
) -> Option<bool> {
    match verify(before, after, text) {
        Verified::Unreadable(_) => None,
        result => Some(result.passed()),
    }
}

/// Prints the comparison and says whether it passed.
fn report(before: Option<&str>, after: Option<&str>, text: &str) -> bool {
    println!(
        "Value    before {} → after {}",
        value_or_reason(before),
        value_or_reason(after)
    );
    let result = verify(before, after, text);
    println!("verified: {} ({})", result.tag(), result.why());
    result.passed()
}

/// A value for the one-line report: quoted, or the word for "nobody read it".
fn value_or_reason(value: Option<&str>) -> String {
    match value {
        Some(v) => quoted(v, HUMAN_CHARS),
        None => "(unreadable)".to_string(),
    }
}

/// What one way of giving a field the focus produced.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// The app acknowledged the attempt. Not the same as "it worked" — that is
    /// what the check afterwards is for.
    Done,
    /// It answered and refused, with the reason it gave.
    Refused(String),
    /// There was nothing to try: the element does not offer this way in.
    Unavailable,
}

impl Step {
    /// The word for the report, or `None` when there was nothing to try.
    fn word(&self, what: &str) -> Option<String> {
        match self {
            Step::Done => Some(what.to_string()),
            Step::Refused(why) => Some(format!("{what} refused: {why}")),
            Step::Unavailable => None,
        }
    }
}

/// The three ways a field can be given the keyboard focus, in the order in which
/// they are tried.
#[derive(Debug, Clone, Copy)]
enum Way {
    /// `AXFocused = true` on the element.
    Write,
    /// `AXPress`, when the element offers it.
    Press,
    /// A click at the centre.
    Click,
}

impl Way {
    fn word(self) -> &'static str {
        match self {
            Way::Write => "AXFocused write",
            Way::Press => "AXPress",
            Way::Click => "click",
        }
    }

    fn take(self, seat: &dyn Seat, node: &Node) -> Step {
        match self {
            Way::Write => seat.write(node),
            Way::Press => seat.press(node),
            Way::Click => seat.click(node),
        }
    }
}

/// Why a focus attempt is believed to have worked.
struct FocusAttempt {
    /// What was tried, in order, with the reason for every refusal.
    how: String,
    proof: FocusProof,
    /// The sequence ended because the tool is stopped — not because a way in
    /// failed. The caller has a different sentence for that.
    stopped: bool,
    /// Whether any write, press, or click may already have fired. This decides
    /// between a repairable refusal and a sent-but-unverified outcome.
    effect_attempted: bool,
}

/// The three ways in, as one interface.
///
/// A trait and not three inline calls because the order is the whole design, and
/// the cases it has to survive — a refused write, a press the system
/// acknowledges and drops, a click that lands on the wrong element — are exactly
/// the ones a live window does not produce on demand. The tests drive the order
/// with a seat that answers on cue.
trait Seat {
    fn write(&self, node: &Node) -> Step;
    fn press(&self, node: &Node) -> Step;
    fn click(&self, node: &Node) -> Step;
    /// Does this exact element hold the keyboard focus now? Unknown is not
    /// false: it stops the sequence instead of authorizing another event.
    fn proof(&self, node: &Node) -> FocusProof;
    /// Is the tool stopped? Asked before every way in, because each of them
    /// changes something on the person's screen.
    fn stopped(&self) -> bool;
}

/// Focuses a field the least invasive way that works, and then looks.
///
/// The write comes first: it addresses the element itself, and it is the only
/// step that can do nothing but move the keyboard focus. It is also the step that
/// decides the Finder case — a list row offers `AXOpen`, `AXShowMenu` and
/// `AXConfirm` and no `AXPress`, and a click selects the row instead of entering
/// its filename field (measured; see docs/measurements/text.md). What the write
/// is worth differs by app: it works on a WebKit field and a Finder row
/// acknowledges it in 0.05 ms and ignores it, which is why the check afterwards
/// exists and why the click is still kept as the last way in.
///
/// A press is second and its reach is deliberately narrow — only `AXPress`,
/// never `AXOpen` or `AXConfirm`, because in the Finder a filename field offers
/// exactly those and one opens a file while the other commits a form. The click
/// is last: it is the only way that cannot be aimed by identity.
///
/// Whatever is tried, the answer is the same question afterwards — does this node
/// carry the focus *now* — because a write the system acknowledges and drops, an
/// action on an element that is gone and a click that missed all look alike from
/// the return value. A focus that cannot be confirmed is not typed into.
fn focus_with(seat: &dyn Seat, node: &Node) -> FocusAttempt {
    // The application must name this exact element. A tree flag, a role, or a
    // label is not a focus proof. Unknown stops before another way in; a known
    // Different element may be followed by a fresh, guarded way in.
    let initial = seat.proof(node);
    if initial == FocusProof::Confirmed {
        return FocusAttempt {
            how: "already focused".to_string(),
            proof: initial,
            stopped: false,
            effect_attempted: false,
        };
    }
    if initial == FocusProof::Unknown {
        return FocusAttempt {
            how: "focus unknown".to_string(),
            proof: initial,
            stopped: false,
            effect_attempted: false,
        };
    }

    let mut tried: Vec<String> = Vec::new();
    let mut effect_attempted = false;
    for way in [Way::Write, Way::Press, Way::Click] {
        if seat.stopped() {
            let mut how = tried.clone();
            how.push(format!("{} refused — the brake is set", way.word()));
            return FocusAttempt {
                how: how.join(", then "),
                proof: FocusProof::Different,
                stopped: true,
                effect_attempted,
            };
        }
        let step = way.take(seat, node);
        if !matches!(step, Step::Unavailable) {
            effect_attempted = true;
        }
        let Some(word) = step.word(way.word()) else {
            continue;
        };
        tried.push(word);
        let proof = seat.proof(node);
        if proof == FocusProof::Confirmed {
            return FocusAttempt {
                how: tried.join(", then "),
                proof,
                stopped: false,
                effect_attempted,
            };
        }
        if proof == FocusProof::Unknown {
            tried.push("focus unknown — no further event".to_string());
            return FocusAttempt {
                how: tried.join(", then "),
                proof,
                stopped: false,
                effect_attempted,
            };
        }
    }
    FocusAttempt {
        how: if tried.is_empty() {
            "none".to_string()
        } else {
            tried.join(", then ")
        },
        proof: FocusProof::Different,
        stopped: false,
        effect_attempted,
    }
}

/// The live seat: the element from the last walk, the accessibility action, the
/// pointer.
struct Live<'a> {
    handle: &'a AppHandle,
    /// Pixels to points, for the click.
    scale: f64,
}

impl Live<'_> {
    /// The element for a node of the last walk.
    ///
    /// `element` answers for the nodes that carry an action, because that is the
    /// map the walk fills. A text field without an action is not in it — the
    /// common case for an empty field — so the second call reads the tree for
    /// this one node.
    fn element(&self, node: &Node) -> Option<Cf> {
        self.handle
            .element(node.id)
            .or_else(|| self.handle.element_for(node.id))
    }
}

impl Seat for Live<'_> {
    fn write(&self, node: &Node) -> Step {
        let Some(element) = self.element(node) else {
            return Step::Refused("there is no handle for the element".to_string());
        };
        match self.handle.focus(&element) {
            Ok(()) => Step::Done,
            Err(e) => Step::Refused(e.to_string()),
        }
    }

    fn press(&self, node: &Node) -> Step {
        let Some(element) = self.element(node) else {
            return Step::Unavailable;
        };
        // Only `AXPress`. The other trigger actions mean something else: in the
        // Finder a filename field offers `AXOpen` and `AXConfirm`, and one opens
        // the file while the other would commit the row.
        if self.handle.usable_action(&element, &["AXPress"]).is_none() {
            return Step::Unavailable;
        }
        if self.handle.perform(&element, "AXPress") {
            Step::Done
        } else {
            Step::Refused("the app did not perform it".to_string())
        }
    }

    fn click(&self, node: &Node) -> Step {
        // Points, not pixels: the rectangle is physical, the pointer coordinates
        // are not. The app is in front — checked before anything happened — so
        // the click lands in the window it names.
        let ok = rustdive_mac::input::click_at(
            (node.bounds.x + node.bounds.w / 2.0) / self.scale,
            (node.bounds.y + node.bounds.h / 2.0) / self.scale,
        );
        if ok {
            Step::Done
        } else {
            Step::Refused("the pointer event was not posted".to_string())
        }
    }

    /// The brake is a file, and it is read here — not cached — so a stop that
    /// arrives while this command is walking the tree is seen by the next step
    /// rather than by nobody.
    fn stopped(&self) -> bool {
        crate::serve::brake_is_set()
    }

    fn proof(&self, node: &Node) -> FocusProof {
        let Some(element) = self.element(node) else {
            return FocusProof::Unknown;
        };
        let identity = match self.handle.focused_handle() {
            Ok(Some(focused)) if focused.owner_pid() == Some(self.handle.pid()) => {
                Some(focused.same_object(&element))
            }
            Ok(Some(_)) | Ok(None) | Err(_) => None,
        };
        FocusProof::from_identity(identity)
    }
}

/// `rustdive type --pid P --field NAME --text … [--verify]`.
pub fn type_into_field(pid: i32, name: &str, text: &str, verify_text: bool) -> bool {
    if name.trim().is_empty() {
        eprintln!("--field is empty: there is no name to resolve.");
        return false;
    }
    if text.is_empty() {
        eprintln!("--text is empty: nothing to type.");
        return false;
    }

    let display = rustdive_mac::display_info();
    let scale = match rustdive_mac::checked_display_scale(display) {
        Ok(scale) => scale,
        Err(error) => {
            eprintln!("{error}");
            return false;
        }
    };

    // Before anything is touched. Typing only lands in the app in front — the
    // service refuses otherwise — and focusing a field in a background window
    // is a visible change for a keystroke that would then be refused.
    let front = rustdive_mac::ax::frontmost_pid();
    if front != Some(pid) {
        eprintln!(
            "The app in front is {}, not {pid} — nothing typed.",
            match front {
                Some(p) => format!("pid {p}"),
                None => "no app".to_string(),
            }
        );
        return false;
    }

    let Ok(handle) = AppHandle::attach(pid, scale) else {
        eprintln!("Connection to app {pid} failed");
        return false;
    };
    let tree = match handle.capture() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Tree not readable: {e}");
            return false;
        }
    };

    let resolution = resolve(&tree.nodes, name);
    if resolution.is_ambiguous() {
        eprintln!(
            "{} fields answer to {name:?} equally well — nothing typed, and neither is a guess:",
            resolution.best.len()
        );
        for found in &resolution.best {
            eprintln!("  {}", found.describe());
        }
        eprintln!("Name it by something only one of them carries, or type by hand.");
        return false;
    }
    if let Some(found) = resolution.only_disabled() {
        eprintln!(
            "{} is the only field that answers to {name:?}, and it is disabled — nothing typed.",
            found.describe()
        );
        return false;
    }
    let Some(found) = resolution.single().copied() else {
        eprintln!("No field answers to {name:?} in this window.");
        if resolution.fields.is_empty() {
            eprintln!("  This window has no text field at all.");
        } else {
            eprintln!("  The {} field(s) here are:", resolution.fields.len());
            for field in resolution.fields.iter().take(LISTED_FIELDS) {
                eprintln!(
                    "  {} {:?} · value {:?}",
                    field.role_short(),
                    truncate(&field.label, 48),
                    truncate(field.public_value(), 48)
                );
            }
            if resolution.fields.len() > LISTED_FIELDS {
                eprintln!("  and {} more", resolution.fields.len() - LISTED_FIELDS);
            }
        }
        return false;
    };

    let node = found.node;
    if node.is_secure() {
        eprintln!(
            "{} is a secure field (password) — nothing typed. Type into it by hand, \
             or focus it and use `rustdive type --pid {pid} --text …`.",
            found.describe()
        );
        return false;
    }
    println!("Field    {}", found.describe());
    let before = readable_value(node).map(str::to_string);

    let seat = Live {
        handle: &handle,
        scale: scale.factor,
    };
    let focus = focus_with(&seat, node);
    println!(
        "Focus    {} · confirmed {}",
        focus.how,
        focus.proof == FocusProof::Confirmed
    );
    if focus.stopped {
        if focus.effect_attempted {
            eprintln!(
                "Stopped after a focus effect may have fired — outcome unverified; re-observe before any retry."
            );
        } else {
            eprintln!("Stopped — nothing typed. Clear it with `rustdive stop --clear`.");
        }
        return false;
    }
    if focus.proof != FocusProof::Confirmed {
        if focus.effect_attempted {
            eprintln!(
                "The focus effect was sent but not confirmed — no typing and no blind retry; re-observe first."
            );
        } else {
            eprintln!("The field did not take the focus — nothing typed: the keystroke");
            eprintln!("would go to whatever holds it now.");
            eprintln!("Focus it by hand and use: rustdive type --pid {pid} --text … --verify");
        }
        return false;
    }

    if !type_through_service(pid, text) {
        return false;
    }

    if !verify_text {
        println!("unverified: --verify not given — nobody read the value back");
        return true;
    }
    let after = re_read(&handle, node, name, before.as_deref());
    let before_text = before.as_deref();
    match &after {
        Ok(value) => report(before_text, Some(value), text),
        Err(reason) => {
            println!(
                "Value    before {} → after (unreadable)",
                value_or_reason(before_text)
            );
            println!("verified: unverified ({reason})");
            false
        }
    }
}

/// Types through the service, and reports why nothing happened when nothing did.
fn type_through_service(pid: i32, text: &str) -> bool {
    let reply = match crate::serve::type_text(text, pid) {
        Ok(v) => v,
        Err(e) => {
            // An answer was lost. The text may already be in the window, and
            // typing it again is the one mistake this path must not make.
            eprintln!("Nothing typed twice: {e}.");
            eprintln!("The service may have typed already — nothing is repeated.");
            return false;
        }
    };
    let Some(reply) = reply else {
        eprintln!("No service is running — nothing typed.");
        eprintln!("Typing needs it: the keystroke carries the permission of the bundle.");
        eprintln!("    open -a RustDive.app");
        return false;
    };
    if reply.get("ok").and_then(|v| v.as_bool()) == Some(true) {
        let ms = reply.get("ms").and_then(|v| v.as_f64()).unwrap_or(0.0);
        println!("Typed    {} characters in {ms:.1} ms", text.chars().count());
        return true;
    }
    if reply.get("stopped").and_then(|v| v.as_bool()) == Some(true) {
        eprintln!("Stopped — nothing typed. Clear it with `rustdive stop --clear`.");
        return false;
    }
    eprintln!(
        "The service could not type: {}",
        reply
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("no reason given")
    );
    false
}

/// How long a read-back waits for an app that publishes after the keystroke.
///
/// Posting is not delivering: the service returns from `CGEventPost` in about a
/// millisecond, and the app has not finished with the key by then. A single read
/// taken at that moment saw the old value and called a text that had arrived
/// "unchanged" (measured on a WebKit text area, see docs/measurements/text.md).
/// The wait is bounded, and every read goes to the app: the answer is the last
/// thing the app said, so a keystroke that never arrives still reads as unchanged.
const SETTLE_STEP_MS: u64 = 10;
const SETTLE_TRIES: usize = 20;

/// The field's value after typing.
///
/// The cheap way first: the element from the last walk answers `AXValue` in one
/// round trip, which is what makes the wait above affordable — a tree per attempt
/// would be a walk per attempt (9 ms on a small window, 2.4 to 5.6 s on a Finder
/// list of 1200 rows). When that handle is gone the tree answers, and its
/// id-first rule is unchanged: the id is stable across a tree that only changed
/// in content, and when it is gone the tree changed shape (an empty field now
/// has content) so the name is asked again — with the same rule, so a name that
/// is no longer unique is an unreadable value, not a guess.
fn re_read(
    handle: &AppHandle,
    node: &Node,
    name: &str,
    before: Option<&str>,
) -> Result<String, String> {
    if node.is_secure() {
        return Err("a secure field does not report a readable value".to_string());
    }
    let mut last: Option<String> = None;
    for attempt in 0..SETTLE_TRIES {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(SETTLE_STEP_MS));
        }
        let Some(value) = handle.value(node.id) else {
            // No handle for this element: the tree has to answer, once.
            break;
        };
        let changed = before != Some(value.as_str());
        last = Some(value);
        if changed {
            break;
        }
    }
    if let Some(value) = last {
        return Ok(value);
    }

    let tree = handle.capture().map_err(|e| e.to_string())?;
    if let Some(same) = tree.nodes.iter().find(|n| n.id == node.id) {
        return readable_value(same)
            .map(str::to_string)
            .ok_or_else(|| "the field reports no value".to_string());
    }
    let resolution = resolve(&tree.nodes, name);
    if resolution.is_ambiguous() {
        return Err("the field is no longer unique in the tree".to_string());
    }
    let Some(found) = resolution.single() else {
        return Err("the field is no longer in the tree".to_string());
    };
    readable_value(found.node)
        .map(str::to_string)
        .ok_or_else(|| "the field reports no value".to_string())
}

// -------------------------------------------------- verification without a name

/// What held the focus before a keystroke, read in this process.
///
/// Read before anything is typed: afterwards there is nothing to compare with,
/// and a "before" that was never taken would turn every comparison into a guess.
pub struct FocusBefore {
    /// One line naming what had the focus, for the report.
    pub what: String,
    /// The value, when it was readable.
    pub value: Option<String>,
}

/// Reads the focused element's value. Used by the plain `type --verify`.
pub fn read_focus(pid: i32) -> FocusBefore {
    let scale = match rustdive_mac::display_scale_checked() {
        Ok(scale) => scale,
        Err(error) => {
            return FocusBefore {
                what: error,
                value: None,
            };
        }
    };
    let Ok(handle) = AppHandle::attach(pid, scale) else {
        return FocusBefore {
            what: "no connection".to_string(),
            value: None,
        };
    };
    let Ok(tree) = handle.capture() else {
        return FocusBefore {
            what: "tree not readable".to_string(),
            value: None,
        };
    };
    match focused_of(&tree.nodes) {
        Some(node) => FocusBefore {
            what: format!(
                "{} {:?} · {:.0},{:.0} {:.0}x{:.0}",
                node.role_short(),
                truncate(&node.label, 48),
                node.bounds.x,
                node.bounds.y,
                node.bounds.w,
                node.bounds.h
            ),
            value: readable_value(node).map(str::to_string),
        },
        None => FocusBefore {
            what: "nothing has the focus".to_string(),
            value: None,
        },
    }
}

/// Prints the before/after comparison for a keystroke that was not aimed by
/// name, and says whether the text can be shown to have arrived.
pub fn report_focus(pid: i32, before: &FocusBefore, text: &str) -> bool {
    println!("Focus    {}", before.what);
    let after = read_focus(pid);
    match before.value.as_deref() {
        Some(before_value) if after.value.is_some() => {
            report(Some(before_value), after.value.as_deref(), text)
        }
        Some(before_value) => {
            println!(
                "Value    before {} → after (unreadable)",
                value_or_reason(Some(before_value))
            );
            println!("verified: unverified ({})", after.what);
            false
        }
        None => {
            println!(
                "Value    before (unreadable) → after {}",
                value_or_reason(after.value.as_deref())
            );
            println!(
                "verified: unverified (the value before typing could not be read: {})",
                before.what
            );
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustdive_core::{NodeId, Rect};

    fn field(role: &str, label: &str, value: &str, identifier: &str) -> Node {
        Node {
            id: NodeId::derive("app", "win", role, label, &[0]),
            role: role.into(),
            subrole: String::new(),
            label: label.into(),
            value: value.into(),
            identifier: identifier.into(),
            bounds: Rect::new(10.0, 10.0, 200.0, 24.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        }
    }

    fn at(mut node: Node, y: f64) -> Node {
        node.bounds.y = y;
        node
    }

    // ---- what counts as visible text

    #[test]
    fn what_a_person_reads_survives_the_walk() {
        let button = field("AXButton", "Speichern", "", "");
        let static_text = field("AXStaticText", "", "Vorgestern, 22:12", "");
        let value_only = field("AXTextField", "", "package.json", "");
        let nodes = vec![button, static_text, value_only];
        let items = extract(&nodes);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].label, "Speichern");
        assert_eq!(items[1].value, "Vorgestern, 22:12");
        assert_eq!(items[2].value, "package.json");
    }

    #[test]
    fn a_node_without_a_single_character_is_not_text() {
        // A group, a separator and an image without alt text are all nodes the
        // tree holds and none of them says anything.
        let nodes = vec![
            field("AXGroup", "", "", ""),
            field("AXSeparator", "   ", "", ""),
            field("AXImage", "", "", ""),
        ];
        assert!(extract(&nodes).is_empty());
    }

    #[test]
    fn text_that_is_drawn_nowhere_is_not_visible_text() {
        let mut hidden = field("AXStaticText", "Unsichtbar", "", "");
        hidden.bounds = Rect::new(0.0, 0.0, 0.0, 0.0);
        assert!(extract(&[hidden]).is_empty());
    }

    #[test]
    fn an_empty_field_keeps_its_name() {
        // The empty value is the case the verification exists for, so the field
        // has to be in the list even though it holds nothing.
        let nodes = [field("AXTextField", "Suche", "", "")];
        let items = extract(&nodes);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "Suche");
        assert_eq!(items[0].value, "");
    }

    #[test]
    fn a_secure_field_hides_its_value_in_every_output() {
        let mut secure = field("AXTextField", "Password", "••••••••", "");
        secure.subrole = "AXSecureTextField".into();
        assert!(secure.is_secure());
        assert_eq!(secure.public_value(), "");
        assert_eq!(readable_value(&secure), None);
        let mut unnamed = secure.clone();
        unnamed.label.clear();
        assert!(
            has_text(&unnamed),
            "a secure field stays listed without a name"
        );
        let json = to_json(&secure);
        assert!(!json.contains('•'), "{json}");
        assert!(json.contains("\"value\":\"\""), "{json}");
        let line = human(&secure);
        assert!(
            !line.contains('•') || line.contains("secure, hidden"),
            "{line}"
        );
        assert!(line.contains("Password"), "{line}");
        assert_eq!(secure.redacted().value, "");
        assert_eq!(
            field("AXTextField", "Name", "Ada", "").public_value(),
            "Ada"
        );
    }

    #[test]
    fn a_long_label_arrives_whole_and_is_shortened_only_for_people() {
        let long = "Protokoll ".repeat(40);
        let nodes = [field("AXStaticText", &long, "", "")];
        let items = extract(&nodes);
        assert_eq!(items[0].label, long, "the JSON line must not be shortened");
        let line = human(items[0]);
        assert!(line.contains('…'));
        assert!(line.chars().count() < long.chars().count());
        assert!(to_json(items[0]).contains(&long));
    }

    #[test]
    fn a_line_break_in_a_value_stays_inside_its_quotes() {
        let node = field("AXStaticText", "", "erste Zeile\nzweite Zeile", "");
        let line = human(&node);
        assert!(!line.contains('\n'), "one item, one line: {line}");
        assert!(line.contains("\\n"));
    }

    // ---- the count that must not lie

    #[test]
    fn the_limit_cuts_the_output_and_says_so() {
        assert_eq!(shown(137, Some(20)), 20);
        assert_eq!(shown(137, None), 137);
        assert_eq!(
            shown(2, Some(20)),
            2,
            "a limit above the count cuts nothing"
        );

        let line = cut_line(137, Some(20)).expect("a cut has to be reported");
        assert!(line.contains("20 of 137"), "{line}");
        assert!(line.contains("--limit 20"), "{line}");
    }

    #[test]
    fn without_a_cut_there_is_no_line() {
        // Without a limit there is nothing to confess, and with a limit above
        // the count there is nothing that was cut.
        assert!(cut_line(137, None).is_none());
        assert!(cut_line(2, Some(20)).is_none());
    }

    // ---- which node takes text

    #[test]
    fn the_four_roles_that_take_text() {
        for role in TEXT_ROLES {
            assert!(
                is_text_input(&field(role, "x", "", "")),
                "{role} has to be a target"
            );
        }
    }

    #[test]
    fn secure_role_form_resolves_as_a_field_for_the_explicit_refusal() {
        let mut secure = field("AXSecureTextField", "Password", "secret", "");
        secure.subrole.clear();
        assert!(is_text_input(&secure));
        assert!(secure.is_secure());
        assert_eq!(secure.public_value(), "");
    }

    #[test]
    fn a_button_is_not_a_field_even_when_it_says_search_field() {
        // Measured in the Finder toolbar: the button that opens the search field
        // carries the subrole AXSearchField. Pressing it opens a field; it does
        // not take the text.
        let button = field("AXButton", "Suchen", "", "");
        let mut search_button = button.clone();
        search_button.subrole = "AXSearchField".into();
        assert!(!is_text_input(&search_button));

        let mut real_field = field("AXTextField", "", "", "");
        real_field.subrole = "AXSearchField".into();
        assert!(is_text_input(&real_field));
    }

    // ---- the name, and where it is read from

    #[test]
    fn a_name_can_come_from_the_label() {
        let node = field("AXTextField", "Search", "already here", "");
        let hit = best_hit(&node, &normalize("search")).expect("the label says so");
        assert_eq!(hit.strength, Strength::Exact);
        assert_eq!(hit.source, Source::Label);
    }

    #[test]
    fn a_name_can_come_from_the_prompt_of_an_empty_field() {
        // An empty field shows its prompt; the reader folds AXTitle and
        // AXDescription into `label`, so that is where it arrives.
        let node = field("AXTextField", "Search", "", "");
        let hit = best_hit(&node, &normalize("search")).expect("the prompt says so");
        assert_eq!(hit.strength, Strength::Exact);
        assert_eq!(hit.source, Source::Placeholder);
        assert_eq!(hit.describe(), "prompt exact");
    }

    #[test]
    fn a_name_can_come_from_the_identifier() {
        let mut node = field("AXTextField", "", "x", "searchField");
        assert_eq!(
            best_hit(&node, &normalize("search")).map(|h| (h.strength, h.source)),
            Some((Strength::Contains, Source::Identifier))
        );
        node.identifier = "search".into();
        assert_eq!(
            best_hit(&node, &normalize("search")).map(|h| (h.strength, h.source)),
            Some((Strength::Exact, Source::Identifier))
        );
    }

    #[test]
    fn a_name_can_come_from_the_value() {
        let node = field("AXTextField", "", "Rechnung 2026", "");
        let hit = best_hit(&node, &normalize("rechnung 2026")).expect("the value says so");
        assert_eq!(hit.strength, Strength::Exact);
        assert_eq!(hit.source, Source::Value);
    }

    #[test]
    fn all_four_roles_are_resolved() {
        for role in TEXT_ROLES {
            let nodes = [field(role, "", "", "target")];
            let resolution = resolve(&nodes, "target");
            let found = resolution.single().expect("one field, one answer");
            assert_eq!(found.node.role, role);
        }
    }

    // ---- ambiguity, and the order that decides it

    #[test]
    fn two_equal_fields_are_a_refusal_not_a_coin_flip() {
        let a = at(field("AXTextField", "Search", "", ""), 10.0);
        let b = at(field("AXTextField", "Search", "", ""), 60.0);
        let nodes = [a, b];
        let resolution = resolve(&nodes, "search");
        assert!(resolution.is_ambiguous());
        assert!(
            resolution.single().is_none(),
            "nothing may be typed when two fields answer equally"
        );
        assert_eq!(resolution.best.len(), 2);
        // Both are named, so the message can show them.
        assert_eq!(resolution.best[0].node.bounds.y, 10.0);
        assert_eq!(resolution.best[1].node.bounds.y, 60.0);
    }

    #[test]
    fn a_label_beats_a_value() {
        let labelled = at(field("AXTextField", "Search", "", ""), 10.0);
        let valued = at(field("AXTextField", "", "Search", ""), 60.0);
        let nodes = [valued, labelled];
        let resolution = resolve(&nodes, "search");
        let found = resolution.single().expect("one field is better");
        assert_eq!(found.node.bounds.y, 10.0);
        assert_eq!(found.hit.source, Source::Placeholder);
    }

    #[test]
    fn exact_beats_contained() {
        let exact = at(field("AXTextField", "Search", "", ""), 10.0);
        let contained = at(field("AXTextField", "Search field", "", ""), 60.0);
        let nodes = [contained, exact];
        let resolution = resolve(&nodes, "search");
        let found = resolution.single().expect("exact is better than a part");
        assert_eq!(found.node.bounds.y, 10.0);
    }

    #[test]
    fn exact_value_beats_a_contained_label() {
        // The other way round the label would win, and the wrong field would be
        // typed into; completeness comes first.
        let contained_label = at(field("AXTextField", "Search field", "", ""), 10.0);
        let exact_identifier = at(field("AXTextField", "", "x", "search"), 60.0);
        let nodes = [contained_label, exact_identifier];
        let resolution = resolve(&nodes, "search");
        let found = resolution.single().expect("one field answers exactly");
        assert_eq!(found.node.bounds.y, 60.0);
    }

    #[test]
    fn two_copies_of_one_element_are_one_field() {
        // WebKit exposes the same control twice with the same rectangle.
        let a = field("AXTextField", "Search", "", "");
        let b = a.clone();
        let nodes = [a, b];
        let resolution = resolve(&nodes, "search");
        assert_eq!(resolution.fields.len(), 1);
        assert!(
            resolution.single().is_some(),
            "one element, not an ambiguity"
        );
    }

    #[test]
    fn a_disabled_field_is_named_and_not_typed_into() {
        let mut only = field("AXTextField", "Search", "", "");
        only.enabled = false;
        let nodes = [only];
        let resolution = resolve(&nodes, "search");
        assert!(resolution.single().is_none());
        assert!(resolution.only_disabled().is_some());
        assert_eq!(
            resolution.only_disabled().map(|f| f.hit.source),
            Some(Source::Placeholder)
        );
    }

    #[test]
    fn a_name_nobody_carries_finds_nothing_and_the_fields_stay_listed() {
        let other = field("AXTextField", "Email", "", "");
        let button = field("AXButton", "Search", "", "");
        let nodes = [other, button];
        let resolution = resolve(&nodes, "search");
        assert!(resolution.best.is_empty());
        assert_eq!(
            resolution.fields.len(),
            1,
            "the list says what does exist, and a button is not one of them"
        );
    }

    #[test]
    fn case_whitespace_and_a_colon_are_the_same_name() {
        let node = field("AXTextField", "  Search:  ", "x", "");
        assert!(
            best_hit(&node, &normalize("SEARCH")).is_some(),
            "case and a trailing colon are not a difference"
        );
        let spaced = field("AXTextField", "Search   field", "x", "");
        assert!(best_hit(&spaced, &normalize("search field")).is_some());
        assert_eq!(normalize("  Search:  "), "search");
    }

    #[test]
    fn one_letter_matches_only_what_it_is() {
        let long = field("AXTextField", "Search", "", "");
        assert!(
            best_hit(&long, &normalize("s")).is_none(),
            "one letter stands in almost every label"
        );
        let single = field("AXTextField", "S", "", "");
        assert!(best_hit(&single, &normalize("s")).is_some());
    }

    #[test]
    fn an_empty_name_resolves_to_nothing() {
        let nodes = [field("AXTextField", "Search", "", "")];
        let resolution = resolve(&nodes, "   ");
        assert!(resolution.best.is_empty());
    }

    // ---- the read-back

    #[test]
    fn the_text_appended_is_proof() {
        assert_eq!(
            compare("", "hallo", "hallo"),
            Verified::Appended,
            "an empty field that now holds the text is the plain case"
        );
        assert_eq!(
            compare("Rechnung", "Rechnung 2026", " 2026"),
            Verified::Appended
        );
        assert!(compare("", "hallo", "hallo").passed());
    }

    #[test]
    fn a_text_inserted_in_the_middle_is_proof_as_well() {
        assert_eq!(compare("ac", "abc", "b"), Verified::Inserted);
        assert!(compare("ac", "abc", "b").passed());
    }

    #[test]
    fn a_value_that_did_not_change_is_no_proof() {
        assert_eq!(compare("ac", "ac", "b"), Verified::Unchanged);
        assert!(!compare("ac", "ac", "b").passed(), "and not a pass either");
    }

    #[test]
    fn a_value_that_changed_without_the_text_is_no_proof() {
        assert_eq!(compare("ac", "xyz", "b"), Verified::Missing);
        assert!(!compare("ac", "xyz", "b").passed());
    }

    #[test]
    fn nothing_read_back_is_unverified_not_a_pass() {
        let before = verify(None, Some("hallo"), "hallo");
        assert_eq!(before.tag(), "unverified");
        assert!(!before.passed());

        let after = verify(Some(""), None, "hallo");
        assert_eq!(after.tag(), "unverified");
        assert!(!after.passed());

        assert_eq!(verify(None, None, "hallo").tag(), "unverified");
        assert_eq!(verify(Some(""), Some("hallo"), "hallo").tag(), "true");
        assert_eq!(verify(Some(""), Some(""), "hallo").tag(), "false");
        assert_eq!(verification_outcome(None, Some("hallo"), "hallo"), None);
        assert_eq!(
            verification_outcome(Some(""), Some("hallo"), "hallo"),
            Some(true)
        );
        assert_eq!(
            verification_outcome(Some("hallo"), Some("hallo"), "hallo"),
            Some(false)
        );
    }

    #[test]
    fn an_unreadable_value_explains_which_side_was_missing() {
        let before = verify(None, Some("x"), "x");
        assert!(before.why().contains("before"));
        let after = verify(Some("x"), None, "x");
        assert!(after.why().contains("after"));
    }

    // ---- what has the focus

    #[test]
    fn the_text_field_wins_over_the_focused_cell() {
        // Measured in the Finder: every row's cell carries AXFocused as well, so
        // "the focused element" alone would name a row and read an empty value.
        let mut cell = field("AXCell", "", "", "");
        cell.focused = true;
        cell.bounds = Rect::new(0.0, 0.0, 600.0, 40.0);
        let mut text = field("AXTextField", "", "getippt", "");
        text.focused = true;
        let nodes = [cell, text];
        let chosen = focused_of(&nodes).expect("one of them has the focus");
        assert_eq!(chosen.role, "AXTextField");
        assert_eq!(chosen.value, "getippt");
    }

    #[test]
    fn among_text_fields_the_inner_one_wins() {
        let mut outer = field("AXTextArea", "", "aussen", "");
        outer.focused = true;
        outer.bounds = Rect::new(0.0, 0.0, 600.0, 400.0);
        let mut inner = field("AXTextField", "", "innen", "");
        inner.focused = true;
        inner.bounds = Rect::new(10.0, 10.0, 120.0, 24.0);
        let nodes = [outer, inner];
        let chosen = focused_of(&nodes).expect("both have the focus");
        assert_eq!(chosen.value, "innen");
    }

    #[test]
    fn without_a_focused_node_there_is_no_answer() {
        let node = field("AXTextField", "Search", "", "");
        assert!(focused_of(&[node]).is_none());
    }

    #[test]
    fn a_focused_group_has_no_readable_value() {
        let mut group = field("AXGroup", "", "", "");
        group.focused = true;
        assert_eq!(readable_value(&group), None);
        let empty_field = field("AXTextField", "Suche", "", "");
        assert_eq!(
            readable_value(&empty_field),
            Some(""),
            "an empty field is a readable value, not an unreadable one"
        );
    }

    // ---- the prompt, as the tree now delivers it

    /// Both halves of the fold: while the field is empty its only word is the
    /// prompt it shows, and once it has text the same string is its name.
    /// Without the second half, typing into a field would make it nameless.
    #[test]
    fn a_field_named_by_its_prompt_keeps_its_name_once_it_has_text() {
        let empty = [field("AXTextField", "Search", "", "")];
        let resolution = resolve(&empty, "search");
        assert_eq!(
            resolution.single().map(|f| f.hit.source),
            Some(Source::Placeholder)
        );

        let filled = [field("AXTextField", "Search", "abc", "")];
        let resolution = resolve(&filled, "search");
        assert_eq!(
            resolution.single().map(|f| f.hit.source),
            Some(Source::Label),
            "the prompt is still the name of the field"
        );
    }

    /// The Finder search field, as the tree delivers it: no title, no value, an
    /// opaque identifier and no prompt. `AXSearchField` is the only word it says
    /// about itself, and it is enough to find it by "search".
    #[test]
    fn a_search_field_without_a_name_answers_to_its_subrole() {
        let mut node = field("AXTextField", "", "", "_NS:122");
        node.subrole = "AXSearchField".into();
        let nodes = [node];
        let resolution = resolve(&nodes, "search");
        let found = resolution.single().expect("the subrole names it");
        assert_eq!(found.hit.source, Source::Subrole);
        assert_eq!(
            found.hit.strength,
            Strength::Contains,
            "the word stands inside the kind, it is not the kind"
        );
        assert_eq!(found.hit.describe(), "subrole contains");
    }

    /// A name beats a kind at the same strength: a field that says "Search" on
    /// its face is the one meant, not every search field in the window.
    #[test]
    fn a_label_beats_a_subrole() {
        let mut kind = at(field("AXTextField", "", "", ""), 10.0);
        kind.subrole = "AXSearchField".into();
        let named = at(field("AXTextField", "Search", "", ""), 60.0);
        let nodes = [kind, named];
        let resolution = resolve(&nodes, "search");
        let found = resolution.single().expect("one of them says the word");
        assert_eq!(found.node.bounds.y, 60.0);
        assert_eq!(found.hit.source, Source::Placeholder);
    }

    /// A field with no name and no kind is still without a name — the sources
    /// name what has one and invent nothing.
    #[test]
    fn a_field_without_a_name_and_kind_is_named_by_nothing() {
        let node = field("AXTextField", "", "", "");
        let nodes = [node];
        let resolution = resolve(&nodes, "search");
        assert!(resolution.best.is_empty());
        assert_eq!(resolution.fields.len(), 1, "it is still listed as a field");
    }

    // ---- the order of the ways into the focus

    /// A seat that answers on cue: what each way produces, and from which
    /// attempt on the node carries the focus.
    struct Cue {
        steps: [Step; 3],
        /// `Some(n)`: the node has the focus from the n-th attempt on. `None`:
        /// it never does.
        takes: Option<usize>,
        /// `Some(n)`: the brake comes down from the n-th attempt on. `0` is a
        /// stop that was already set before the first way in.
        stop_from: Option<usize>,
        /// `Some(n)`: focus becomes unreadable from the n-th attempt on.
        unknown_from: Option<usize>,
        attempts: std::cell::Cell<usize>,
        looks: std::cell::Cell<usize>,
    }

    impl Cue {
        fn new(write: Step, press: Step, click: Step, takes: Option<usize>) -> Self {
            Cue {
                steps: [write, press, click],
                takes,
                stop_from: None,
                unknown_from: None,
                attempts: Default::default(),
                looks: Default::default(),
            }
        }
        /// The write works, nothing else is needed.
        fn writing() -> Self {
            Cue::new(Step::Done, Step::Unavailable, Step::Unavailable, Some(1))
        }
        /// The brake is set from the n-th attempt on.
        fn stopping_from(mut self, n: usize) -> Self {
            self.stop_from = Some(n);
            self
        }
        fn unknown_from(mut self, n: usize) -> Self {
            self.unknown_from = Some(n);
            self
        }
    }

    impl Seat for Cue {
        fn write(&self, _: &Node) -> Step {
            self.attempts.set(self.attempts.get() + 1);
            self.steps[0].clone()
        }
        fn press(&self, _: &Node) -> Step {
            self.attempts.set(self.attempts.get() + 1);
            self.steps[1].clone()
        }
        fn click(&self, _: &Node) -> Step {
            self.attempts.set(self.attempts.get() + 1);
            self.steps[2].clone()
        }
        fn proof(&self, _: &Node) -> FocusProof {
            self.looks.set(self.looks.get() + 1);
            if matches!(self.unknown_from, Some(n) if self.attempts.get() >= n) {
                FocusProof::Unknown
            } else if matches!(self.takes, Some(n) if self.attempts.get() >= n) {
                FocusProof::Confirmed
            } else {
                FocusProof::Different
            }
        }
        fn stopped(&self) -> bool {
            matches!(self.stop_from, Some(n) if self.attempts.get() >= n)
        }
    }

    /// The new way in, and the reason it is first: one write, one look, done.
    #[test]
    fn a_write_that_lands_ends_the_search() {
        let seat = Cue::writing();
        let attempt = focus_with(&seat, &field("AXTextField", "Search", "", ""));
        assert!(attempt.proof == FocusProof::Confirmed);
        assert_eq!(attempt.how, "AXFocused write");
        assert_eq!(seat.attempts.get(), 1, "nothing else was tried");
        assert_eq!(
            seat.looks.get(),
            2,
            "once before (it was not focused) and once after the write"
        );
    }

    /// A refused write is a sentence in the report and a reason to try the next
    /// way, not a retry of the same one.
    #[test]
    fn a_refused_write_falls_back_to_the_click() {
        let seat = Cue::new(
            Step::Refused("the element does not accept the focus attribute".into()),
            Step::Unavailable,
            Step::Done,
            Some(3),
        );
        let attempt = focus_with(&seat, &field("AXTextField", "Search", "", ""));
        assert!(
            attempt.proof == FocusProof::Confirmed,
            "the click was confirmed"
        );
        assert!(
            attempt
                .how
                .starts_with("AXFocused write refused: the element does not accept the focus"),
            "{}",
            attempt.how
        );
        assert!(attempt.how.ends_with("then click"), "{}", attempt.how);
        assert!(
            !attempt.how.contains("AXPress"),
            "an element without AXPress must not report a press: {}",
            attempt.how
        );
    }

    /// The Finder row: no `AXPress`, so the click is the only way in after the
    /// write, and it is named alone. `AXOpen` and `AXConfirm` are never used —
    /// they open a file and commit a row.
    #[test]
    fn a_press_is_not_offered_where_it_is_missing() {
        let seat = Cue::new(Step::Unavailable, Step::Unavailable, Step::Done, Some(3));
        let attempt = focus_with(&seat, &field("AXTextField", "probe.txt", "", ""));
        assert!(attempt.proof == FocusProof::Confirmed);
        assert_eq!(attempt.how, "click");
    }

    /// Everything acknowledged, nothing confirmed: no focus. That is the case
    /// the guard exists for, and it must not read as a success.
    #[test]
    fn a_focus_nobody_confirms_is_not_a_focus() {
        let seat = Cue::new(Step::Done, Step::Done, Step::Done, None);
        let attempt = focus_with(&seat, &field("AXTextField", "Search", "", ""));
        assert!(attempt.proof != FocusProof::Confirmed);
        assert_eq!(attempt.how, "AXFocused write, then AXPress, then click");
        assert_eq!(
            seat.looks.get(),
            4,
            "one look before, and one after every way in"
        );
    }

    #[test]
    fn unknown_focus_stops_before_any_further_way() {
        let seat = Cue::new(Step::Done, Step::Done, Step::Done, None).unknown_from(0);
        let attempt = focus_with(&seat, &field("AXTextField", "Search", "", ""));
        assert_eq!(attempt.proof, FocusProof::Unknown);
        assert_eq!(seat.attempts.get(), 0, "unknown focus authorizes no event");
        assert_eq!(seat.looks.get(), 1);

        let after_write = Cue::new(Step::Done, Step::Done, Step::Done, None).unknown_from(1);
        let attempt = focus_with(&after_write, &field("AXTextField", "Search", "", ""));
        assert_eq!(attempt.proof, FocusProof::Unknown);
        assert_eq!(
            after_write.attempts.get(),
            1,
            "no press or click after unknown"
        );
    }

    /// A field that already has the focus is not touched: a press on a Finder row
    /// opens the file, and there is nothing to gain. The belief comes from an
    /// answer, not from the node's own flag — that flag can be wrong about the
    /// keyboard (measured in Safari).
    #[test]
    fn an_element_that_is_already_focused_is_not_touched() {
        let seat = Cue::new(Step::Done, Step::Done, Step::Done, Some(0));
        let mut node = field("AXTextField", "Search", "", "");
        node.focused = true;
        let attempt = focus_with(&seat, &node);
        assert!(attempt.proof == FocusProof::Confirmed);
        assert_eq!(attempt.how, "already focused");
        assert_eq!(seat.attempts.get(), 0, "nothing was attempted");
        assert_eq!(seat.looks.get(), 1, "and it was looked at once");
    }

    /// A stop that was already set: nothing is written, nothing is pressed, and
    /// no click is posted. The click is the part that used to slip through —
    /// only the keystrokes were stopped.
    #[test]
    fn a_stopped_tool_does_not_even_focus() {
        let seat = Cue::writing().stopping_from(0);
        let attempt = focus_with(&seat, &field("AXTextField", "Search", "", ""));
        assert!(attempt.proof != FocusProof::Confirmed);
        assert!(attempt.stopped, "the caller needs a stop, not a miss");
        assert_eq!(attempt.how, "AXFocused write refused — the brake is set");
        assert_eq!(seat.attempts.get(), 0, "no write, no press, no click");
        assert_eq!(
            seat.looks.get(),
            1,
            "the already-focused question was asked, and nothing else happened"
        );
    }

    /// The stop arrives after the write and before the press: the sequence ends
    /// there, and the click it would have tried next is never posted.
    #[test]
    fn the_brake_is_asked_again_before_the_press() {
        let seat = Cue::new(Step::Done, Step::Done, Step::Done, None).stopping_from(1);
        let attempt = focus_with(&seat, &field("AXTextField", "Search", "", ""));
        assert!(attempt.proof != FocusProof::Confirmed);
        assert!(attempt.stopped);
        assert_eq!(
            attempt.how, "AXFocused write, then AXPress refused — the brake is set",
            "the step that was refused is named"
        );
        assert_eq!(seat.attempts.get(), 1, "the click was never posted");
    }

    /// The running case is untouched: same order, same words, same confirmation.
    #[test]
    fn a_running_tool_takes_the_same_ways_as_before() {
        let seat = Cue::new(
            Step::Refused("no".into()),
            Step::Unavailable,
            Step::Done,
            Some(3),
        );
        let attempt = focus_with(&seat, &field("AXTextField", "Search", "", ""));
        assert!(attempt.proof == FocusProof::Confirmed);
        assert!(!attempt.stopped);
        assert_eq!(attempt.how, "AXFocused write refused: no, then click");
    }

    /// The flag says focused, the app says otherwise: the ways in are tried, and
    /// a text that cannot be aimed is never typed.
    #[test]
    fn a_focused_flag_the_app_contradicts_is_not_believed() {
        let seat = Cue::new(Step::Done, Step::Unavailable, Step::Done, None);
        let mut node = field("AXTextField", "Search", "", "");
        node.focused = true;
        let attempt = focus_with(&seat, &node);
        assert!(
            attempt.proof != FocusProof::Confirmed,
            "nothing confirmed the focus"
        );
        assert_eq!(attempt.how, "AXFocused write, then click");
    }

    // ---- the shape of the output

    #[test]
    fn the_json_line_carries_the_five_things_and_the_focus() {
        let mut node = field("AXTextField", "Suche", "hallo", "searchField");
        node.focused = true;
        let line = to_json(&node);
        let value: serde_json::Value = serde_json::from_str(&line).expect("a JSON object");
        assert_eq!(value["role"], "AXTextField");
        assert_eq!(value["label"], "Suche");
        assert_eq!(value["value"], "hallo");
        assert_eq!(value["identifier"], "searchField");
        assert_eq!(value["rect"]["x"], 10.0);
        assert_eq!(value["rect"]["w"], 200.0);
        assert_eq!(value["focused"], true);
    }

    #[test]
    fn the_human_line_names_the_focus() {
        let mut node = field("AXTextField", "", "hallo", "");
        node.focused = true;
        let line = human(&node);
        assert!(line.starts_with("TextField"));
        assert!(line.contains("hallo"));
        assert!(line.contains("focused"));
    }
}
