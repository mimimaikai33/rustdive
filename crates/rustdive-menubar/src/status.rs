//! What the menu bar says — as a pure function on the numbers.
//!
//! There is no AppKit and no socket here. The reason is not tidiness but
//! testability: the question "is the right state on screen" can be answered
//! without a window, the question "does it look right" cannot.
//!
//! Two decisions shape this file:
//!
//! **The symbol carries no number.** A text status item changes its width on
//! every poll, and everything to its right jumps — the clock, every other
//! symbol. A display that moves the user's screen gets switched off, no
//! matter how accurate it is. Numbers live in the opened menu.
//!
//! **Every state has a shape of its own.** At 16 px in the corner of the eye a
//! different text is not a difference. Whoever shows "off", "starting" and
//! "no answer" with the same dot is really showing one state.

use serde_json::Value;

/// A menu item. The separator is not an empty line: it has a representation of
/// its own, and a line with a deep link is an action, not text.
#[derive(Debug, Clone, PartialEq)]
pub enum Zeile {
    Text(String),
    Trenner,
    /// A missing permission. Selectable because it opens something — that is
    /// why it is not a text line.
    Freigabe {
        name: &'static str,
        url: &'static str,
    },
    /// Pause or resume. The word comes from here, not from the renderer.
    Stop(String),
    /// Start or stop the screen recording session. The word comes from here,
    /// like Pause — an item that says "Stop" while the session is off would be
    /// a lie you only notice when you need it.
    Aufnahme(String),
    /// Opens the workspace window on request.
    Dashboard,
    Beenden,
}

/// The states the symbol knows.
///
/// The order is the order of the check, not of importance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// No socket, no service.
    KeinDienst,
    /// No answer yet, but no failure either.
    Startet,
    /// Answers, everything fine, nothing to do.
    Bereit,
    /// Answers and has made a capture since the last tick.
    Laeuft,
    /// Answers, but a permission is missing. Waiting for the human.
    Wartet,
    /// The user paused it, or the service no longer answers.
    Angehalten,
    /// Screen recording is supposed to be granted but the service does not see
    /// it: the most common case is a process started before the permission.
    Neustart,
}

impl Form {
    /// SF Symbol name. `nil` means: this macOS does not know the name.
    ///
    /// Two forms carry the mark the product is recognised by: the grid of small
    /// hexagons, outline when the service is ready and filled while it is
    /// working. The exception states keep their own badges — a paused or broken
    /// tool must not look like a busier version of a working one, and a hexagon
    /// has no pause, no slash and no arrow.
    pub fn symbol(self) -> &'static str {
        match self {
            Form::KeinDienst => "circle.slash",
            Form::Startet => "circle.dotted",
            Form::Bereit => "circle.hexagongrid",
            Form::Laeuft => "circle.hexagongrid.fill",
            Form::Wartet => "pause.circle",
            Form::Angehalten => "exclamationmark.circle",
            // Seven states, six names from the brief. The seventh is not a
            // failure but a restart — so it gets the arrow in a circle instead
            // of a second exclamation mark.
            Form::Neustart => "arrow.clockwise.circle",
        }
    }

    /// The state word in the menu.
    pub fn wort(self) -> &'static str {
        match self {
            Form::KeinDienst => "no service",
            Form::Startet => "starting",
            Form::Bereit => "ready",
            Form::Laeuft => "running",
            Form::Wartet => "waiting for you",
            Form::Angehalten => "paused",
            Form::Neustart => "Permission granted? Restart needed",
        }
    }

    /// The title when the system does not know the symbol.
    ///
    /// It is truncated inside the square and therefore a degradation, not a
    /// solution. But an empty square is the claim "nothing", and that is wrong
    /// for a state that exists.
    pub fn ersatz(self) -> &'static str {
        match self {
            Form::KeinDienst => "off",
            Form::Startet => "…",
            Form::Bereit => "ok",
            Form::Laeuft => "on",
            Form::Wartet => "you",
            Form::Angehalten => "!",
            Form::Neustart => "new",
        }
    }

    /// The sentence that explains the state.
    ///
    /// Two states need more than a symbol: "waiting" and "restart" do not say
    /// what is being waited for or what to restart. At a sixteen-point symbol a
    /// tooltip is the only explanation available without a click — and the same
    /// line is the label VoiceOver reads out. Without it it reads "button".
    ///
    /// Always a whole sentence, always with the same opening: that way a log
    /// shows at a glance who is speaking.
    pub fn hinweis(self) -> &'static str {
        match self {
            Form::KeinDienst => "RustDive · no service — start it with: rustdive serve",
            Form::Startet => "RustDive · starting the service",
            Form::Bereit => "RustDive · ready, nothing to do",
            Form::Laeuft => "RustDive · working on something",
            Form::Wartet => "RustDive · waiting for you: a permission is missing",
            Form::Angehalten => "RustDive · paused, the menu bar stops updating",
            Form::Neustart => "RustDive · permission granted, the service needs a restart",
        }
    }
}

/// The permissions the service reports, with their place in the settings.
pub const FREIGABEN: [(&str, &str, &str); 2] = [
    (
        "accessibility",
        "Accessibility",
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
    ),
    (
        "screen_recording",
        "Screen Recording",
        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
    ),
];

/// The screen recording session as the menu needs it.
///
/// Built by `recording::blick` from the user's switch, the brake and the
/// session's own published state — never from a hope. `aktiv` means frames
/// are flowing right now; everything else is a reason why they are not.
#[derive(Debug, Clone, PartialEq)]
pub struct Aufnahme {
    /// The user's switch (default on).
    pub an: bool,
    /// Frames are being captured right now.
    pub aktiv: bool,
    /// Why not active: "off" | "brake" | "permission" | "not running" |
    /// "error: …" | "" while active.
    pub grund: String,
    /// Frames captured since the session thread started.
    pub frames: u64,
    /// Frames whose picture (the 16x16 grid) changed. Text is not read in
    /// this loop — see the recording module doc.
    pub changes: u64,
    /// The rate the session runs at.
    pub hz: f64,
}

impl Default for Aufnahme {
    /// The state before the first state file arrives: the switch defaults to
    /// on, and nothing is claimed about the capture.
    fn default() -> Self {
        Aufnahme {
            an: true,
            aktiv: false,
            grund: "not running".into(),
            frames: 0,
            changes: 0,
            hz: 0.5, // matches recording::STANDARD_HZ
        }
    }
}

/// The state of the service as the menu bar needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub erreichbar: bool,
    pub rundreise_ms: f64,
    pub ping: Option<Value>,
    pub freigabe: Option<Value>,
    /// Where the socket is — so that "no service" has an address.
    pub ort: String,
    /// Did an answer ever arrive? Distinguishes "starting" from "no service".
    pub erste_antwort: bool,
    /// Paused by the user.
    pub angehalten: bool,
    /// The service has made a capture since the last tick.
    pub laeuft: bool,
    /// We sent the user to the settings because of screen recording. Only
    /// after that is "restart" a reasoned guess.
    pub gebeten: bool,
    /// The screen recording session, as last read from its own state file.
    /// Independent of the service: the session runs with or without one.
    pub aufnahme: Aufnahme,
}

impl Snapshot {
    /// The missing permissions, in the order of the list above.
    pub fn fehlend(&self) -> Vec<(&'static str, &'static str)> {
        let Some(f) = &self.freigabe else {
            return Vec::new();
        };
        FREIGABEN
            .iter()
            .filter(|(key, _, _)| f.get(*key).and_then(Value::as_bool) != Some(true))
            .map(|(_, name, url)| (*name, *url))
            .collect()
    }

    /// Did the service say no to screen recording?
    fn bildschirm_nein(&self) -> bool {
        self.freigabe
            .as_ref()
            .and_then(|f| f.get("screen_recording"))
            .and_then(Value::as_bool)
            != Some(true)
    }
}

/// Which state applies.
pub fn form(b: &Snapshot) -> Form {
    if b.angehalten {
        return Form::Angehalten;
    }
    if !b.erreichbar {
        // A service that has never answered is not gone — it is starting.
        // That is the difference that decides at first glance whether the user
        // deletes this thing again right away.
        return if b.erste_antwort {
            Form::KeinDienst
        } else {
            Form::Startet
        };
    }
    if b.ping
        .as_ref()
        .and_then(|p| p.get("ok"))
        .and_then(Value::as_bool)
        != Some(true)
    {
        return Form::Angehalten;
    }
    if b.gebeten && b.bildschirm_nein() {
        return Form::Neustart;
    }
    if !b.fehlend().is_empty() {
        return Form::Wartet;
    }
    if b.laeuft {
        return Form::Laeuft;
    }
    Form::Bereit
}

fn zahl(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// The opened menu, from top to bottom.
///
/// The front edge is the state, not quitting. A menu whose most important item
/// is "Quit" tells the user what they can do with the tool: leave.
pub fn menue(b: &Snapshot) -> Vec<Zeile> {
    let f = form(b);
    let mut zeilen = vec![Zeile::Text(f.wort().to_string())];
    // The recording line sits directly under the state word: it is a state,
    // and it must be visible before any number.
    zeilen.push(Zeile::Text(aufnahme_zeile(&b.aufnahme)));

    // Missing permissions sit on top because they are the reason nothing
    // happens. The counter names only what the service really reports: two
    // permissions today, not four. A 4 would be a number nobody measures.
    let fehlend = b.fehlend();
    if !fehlend.is_empty() {
        zeilen.push(Zeile::Text(format!(
            "{} of {} permissions missing",
            fehlend.len(),
            FREIGABEN.len()
        )));
        for (name, url) in fehlend {
            zeilen.push(Zeile::Freigabe { name, url });
        }
    }

    if !b.erreichbar {
        zeilen.push(Zeile::Trenner);
        zeilen.push(Zeile::Text(b.ort.clone()));
        zeilen.push(Zeile::Text("Start it with: rustdive serve".into()));
        zeilen.push(Zeile::Trenner);
        zeilen.push(Zeile::Dashboard);
        zeilen.push(aufnahme_knopf(b));
        zeilen.push(stop_zeile(b));
        zeilen.push(Zeile::Trenner);
        zeilen.push(Zeile::Beenden);
        return zeilen;
    }

    if let Some(p) = &b.ping {
        zeilen.push(Zeile::Trenner);
        let version = p.get("version").and_then(Value::as_str).unwrap_or("?");
        zeilen.push(Zeile::Text(format!(
            "Round trip {:.1} ms · Version {version}",
            b.rundreise_ms
        )));
        zeilen.push(Zeile::Text(format!(
            "{} apps · {} captures",
            zahl(p, "apps"),
            zahl(p, "captures")
        )));

        // Path 2 is a state, not a success message: "still warming" is
        // something else than "warm" and both are something else than "no
        // model".
        let warm = p.get("warm").and_then(Value::as_str).unwrap_or("");
        let modell = p.get("model").and_then(Value::as_str);
        match (modell, warm.is_empty()) {
            (Some(m), true) => zeilen.push(Zeile::Text(format!("Path 2 warming · {m}"))),
            (Some(m), false) => zeilen.push(Zeile::Text(format!("Path 2 {warm} · {m}"))),
            (None, _) => zeilen.push(Zeile::Text("Path 2 no model loaded".into())),
        }
        if let Some(planner) = p.get("planner").and_then(Value::as_str) {
            let fallback = p
                .get("planner_fallback")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            zeilen.push(Zeile::Text(match fallback {
                Some(fb) if fb != planner => format!("Planner {planner} → {fb}"),
                _ => format!("Planner {planner}"),
            }));
        }

        if let Some(c) = p.get("cache") {
            zeilen.push(Zeile::Text(format!(
                "Cache {} hits · {} misses",
                zahl(c, "hits"),
                zahl(c, "misses")
            )));
        }

        // The journal head only appears in `ping` once the service delivers
        // it. Until then nothing is invented here — a line that always says
        // "0" is worse than no line.
        if let Some(j) = p.get("journal") {
            let kopf = j.get("head").and_then(Value::as_str).unwrap_or("?");
            zeilen.push(Zeile::Text(format!(
                "Journal {kopf} · {} entries",
                zahl(j, "entries")
            )));
        }
    }

    zeilen.push(Zeile::Trenner);
    zeilen.push(Zeile::Dashboard);
    zeilen.push(aufnahme_knopf(b));
    zeilen.push(stop_zeile(b));
    zeilen.push(Zeile::Trenner);
    zeilen.push(Zeile::Beenden);
    zeilen
}

/// The recording line: the truth about the capture in one row. The filled
/// dot means frames are flowing; the empty one means they are not, and the
/// words say why. A line that always said "active" would be the claim this
/// whole indicator exists to avoid.
fn aufnahme_zeile(a: &Aufnahme) -> String {
    // The switch gates everything: off means off, whatever a stale state
    // file still claims.
    if !a.an {
        return "○ Screen recording off".to_string();
    }
    if a.aktiv {
        return format!(
            "● Screen recording active · {:.1} Hz · {} frames · {} changes",
            a.hz, a.frames, a.changes
        );
    }
    match a.grund.as_str() {
        "brake" => "○ Screen recording paused — brake is set (⌥⌘D)".to_string(),
        "permission" => {
            "○ Screen recording blocked — Screen Recording permission missing".to_string()
        }
        "not running" => "○ Screen recording not running".to_string(),
        g if g.starts_with("error") => format!("○ Screen recording stopped — {g}"),
        _ => "○ Screen recording not active".to_string(),
    }
}

/// The toggle item reads differently once the session is off. An item that
/// says "Stop" and keeps recording is a mistake you only notice when you need
/// it — the same rule the pause item lives by.
fn aufnahme_knopf(b: &Snapshot) -> Zeile {
    Zeile::Aufnahme(
        if b.aufnahme.an {
            "Stop screen recording"
        } else {
            "Start screen recording"
        }
        .to_string(),
    )
}

/// The pause item reads differently once it is paused. An item that says
/// "Pause" and keeps running is a mistake you only notice when you need it.
fn stop_zeile(b: &Snapshot) -> Zeile {
    Zeile::Stop(if b.angehalten { "Resume" } else { "Pause" }.to_string())
}

/// The menu lines as text, for tests. Separators become `None`, actions their
/// wording.
#[cfg(test)]
fn flach(z: &[Zeile]) -> Vec<Option<String>> {
    z.iter()
        .map(|x| match x {
            Zeile::Text(s) => Some(s.clone()),
            Zeile::Freigabe { name, .. } => Some(format!("Grant {name}…")),
            Zeile::Stop(t) => Some(t.clone()),
            Zeile::Aufnahme(t) => Some(t.clone()),
            Zeile::Dashboard => Some("Open Dashboard".to_string()),
            Zeile::Beenden => Some("Quit".to_string()),
            Zeile::Trenner => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hat(f: &[Option<String>], zeile: &str) -> bool {
        f.iter().any(|z| z.as_deref() == Some(zeile))
    }

    fn laeuft() -> Snapshot {
        Snapshot {
            erreichbar: true,
            rundreise_ms: 3.74,
            ping: Some(json!({
                "ok": true,
                "version": "0.0.1",
                "apps": 2,
                "captures": 27,
                "cache": {"hits": 14, "misses": 3},
                "model": "embeddinggemma:300m",
                "warm": "warm",
            })),
            freigabe: Some(json!({"accessibility": true, "screen_recording": true})),
            ort: "/var/folders/xy/rustdive.sock".into(),
            erste_antwort: true,
            angehalten: false,
            laeuft: false,
            gebeten: false,
            aufnahme: Aufnahme::default(),
        }
    }

    #[test]
    fn title_carries_no_number() {
        // That is the whole point of the change: no text that changes the
        // width. What the symbol shows is an image, not a reading.
        for f in [Form::Bereit, Form::Laeuft, Form::Wartet, Form::Neustart] {
            assert!(!f.symbol().is_empty());
            assert!(f.ersatz().chars().count() <= 4);
        }
    }

    #[test]
    fn every_state_has_a_shape_of_its_own() {
        let alle = [
            Form::KeinDienst,
            Form::Startet,
            Form::Bereit,
            Form::Laeuft,
            Form::Wartet,
            Form::Angehalten,
            Form::Neustart,
        ];
        let mut symbole: Vec<&str> = alle.iter().map(|f| f.symbol()).collect();
        let mut woerter: Vec<&str> = alle.iter().map(|f| f.wort()).collect();
        let mut ersatz: Vec<&str> = alle.iter().map(|f| f.ersatz()).collect();
        symbole.sort();
        symbole.dedup();
        woerter.sort();
        woerter.dedup();
        ersatz.sort();
        ersatz.dedup();
        assert_eq!(symbole.len(), 7, "two states share a symbol");
        assert_eq!(woerter.len(), 7, "two states share a word");
        assert_eq!(ersatz.len(), 7, "two states share a fallback text");
    }

    #[test]
    fn starting_is_not_no_service() {
        let mut b = laeuft();
        b.erreichbar = false;
        b.ping = None;
        b.erste_antwort = false;
        assert_eq!(form(&b), Form::Startet);

        b.erste_antwort = true;
        assert_eq!(form(&b), Form::KeinDienst);

        b.angehalten = true;
        assert_eq!(form(&b), Form::Angehalten);
    }

    #[test]
    fn missing_permission_waits_for_you() {
        let mut b = laeuft();
        b.freigabe = Some(json!({"accessibility": true, "screen_recording": false}));
        assert_eq!(form(&b), Form::Wartet);
    }

    #[test]
    fn after_being_asked_it_is_a_restart_and_not_a_no() {
        // The case that makes the user check for the first time whether they
        // can trust this thing: they granted the permission, the service does
        // not see it because it started before that. "off" would be a lie
        // here.
        let mut b = laeuft();
        b.freigabe = Some(json!({"accessibility": true, "screen_recording": false}));
        b.gebeten = true;
        assert_eq!(form(&b), Form::Neustart);
        assert!(form(&b).wort().contains("Restart"));
    }

    #[test]
    fn without_the_ask_it_stays_waiting() {
        let mut b = laeuft();
        b.freigabe = Some(json!({"accessibility": true, "screen_recording": false}));
        b.gebeten = false;
        assert_eq!(form(&b), Form::Wartet);
    }

    #[test]
    fn a_capture_since_the_last_tick_means_running() {
        let mut b = laeuft();
        assert_eq!(form(&b), Form::Bereit);
        b.laeuft = true;
        assert_eq!(form(&b), Form::Laeuft);
    }

    #[test]
    fn menu_starts_with_the_state_word() {
        let f = flach(&menue(&laeuft()));
        assert_eq!(f.first(), Some(&Some("ready".to_string())));
    }

    #[test]
    fn missing_permissions_sit_on_top_and_count_honestly() {
        let mut b = laeuft();
        b.freigabe = Some(json!({"accessibility": false, "screen_recording": false}));
        let f = flach(&menue(&b));
        assert!(hat(&f, "2 of 2 permissions missing"));
        assert!(hat(&f, "Grant Accessibility…"));
        assert!(hat(&f, "Grant Screen Recording…"));
        // Before the values, not after them.
        let i = f
            .iter()
            .position(|z| z.as_deref() == Some("2 of 2 permissions missing"));
        let j = f
            .iter()
            .position(|z| z.as_deref().unwrap_or("").starts_with("Round trip"));
        assert!(i < j);
    }

    #[test]
    fn pause_comes_before_quit() {
        // Quit as the front edge tells the user what they can do: leave.
        let z = menue(&laeuft());
        let stop = z.iter().position(|x| matches!(x, Zeile::Stop(_))).unwrap();
        let ende = z.iter().position(|x| *x == Zeile::Beenden).unwrap();
        assert!(stop < ende);
        assert_eq!(z.last(), Some(&Zeile::Beenden));
    }

    #[test]
    fn dashboard_is_available_with_and_without_a_service() {
        let f = flach(&menue(&laeuft()));
        assert!(hat(&f, "Open Dashboard"));
        let mut b = laeuft();
        b.erreichbar = false;
        b.ping = None;
        b.freigabe = None;
        assert!(hat(&flach(&menue(&b)), "Open Dashboard"));
    }

    #[test]
    fn menu_without_service_names_the_way_back() {
        let mut b = laeuft();
        b.erreichbar = false;
        b.ping = None;
        b.freigabe = None;
        let f = flach(&menue(&b));
        assert!(hat(&f, "no service"));
        assert!(hat(&f, "/var/folders/xy/rustdive.sock"));
        assert!(hat(&f, "Start it with: rustdive serve"));
    }

    #[test]
    fn warming_is_not_warm() {
        let mut b = laeuft();
        if let Some(p) = b.ping.as_mut() {
            p["warm"] = json!("");
        }
        let f = flach(&menue(&b));
        assert!(hat(&f, "Path 2 warming · embeddinggemma:300m"));
        assert!(!hat(&f, "Path 2  · embeddinggemma:300m"));
    }

    #[test]
    fn journal_only_shows_up_when_the_service_reports_it() {
        let ohne = flach(&menue(&laeuft()));
        assert!(
            !ohne
                .iter()
                .any(|z| z.as_deref().unwrap_or("").starts_with("Journal"))
        );

        let mut b = laeuft();
        if let Some(p) = b.ping.as_mut() {
            p["journal"] = json!({"head": "8f3a1c", "entries": 41});
        }
        let flat = flach(&menue(&b));
        assert!(hat(&flat, "Journal 8f3a1c · 41 entries"));
    }

    #[test]
    fn every_state_explains_itself() {
        // Without this sentence VoiceOver reads only "button" at a
        // sixteen-point symbol, and a human without a click reads nothing at
        // all. The test pins down that none of the seven states stays without
        // an explanation and that they all start with the same word —
        // otherwise a log does not show who is speaking.
        let alle = [
            Form::KeinDienst,
            Form::Startet,
            Form::Bereit,
            Form::Laeuft,
            Form::Wartet,
            Form::Angehalten,
            Form::Neustart,
        ];
        for f in alle {
            let h = f.hinweis();
            assert!(h.starts_with("RustDive · "), "opening missing: {h}");
            assert!(h.len() > 20, "too short for an explanation: {h}");
        }
        // The two action states have to say what to do.
        assert!(Form::Wartet.hinweis().contains("permission"));
        assert!(Form::Neustart.hinweis().contains("restart"));
        // And they have to differ from each other, otherwise one is redundant.
        assert_ne!(Form::Wartet.hinweis(), Form::Neustart.hinweis());
    }

    fn mit_aufnahme(a: Aufnahme) -> Snapshot {
        let mut b = laeuft();
        b.aufnahme = a;
        b
    }

    #[test]
    fn the_recording_line_tells_the_truth_in_every_state() {
        // Active: the filled dot and the real counters.
        let f = flach(&menue(&mit_aufnahme(Aufnahme {
            an: true,
            aktiv: true,
            grund: String::new(),
            frames: 42,
            changes: 7,
            hz: 0.5,
        })));
        assert!(
            hat(&f, "● Screen recording active · 0.5 Hz · 42 frames · 7 changes"),
            "{f:?}"
        );
        // Off: the switch gates everything, even a state that claims active.
        let f = flach(&menue(&mit_aufnahme(Aufnahme {
            an: false,
            aktiv: true,
            grund: String::new(),
            frames: 42,
            changes: 7,
            hz: 0.5,
        })));
        assert!(hat(&f, "○ Screen recording off"), "{f:?}");
        assert!(!hat(&f, "● Screen recording active · 0.5 Hz · 42 frames · 7 changes"));
        // Brake, permission, error, not running: each says why.
        for (grund, erwartung) in [
            ("brake", "○ Screen recording paused — brake is set (⌥⌘D)"),
            (
                "permission",
                "○ Screen recording blocked — Screen Recording permission missing",
            ),
            ("not running", "○ Screen recording not running"),
        ] {
            let f = flach(&menue(&mit_aufnahme(Aufnahme {
                grund: grund.to_string(),
                ..Aufnahme::default()
            })));
            assert!(hat(&f, erwartung), "{grund}: {f:?}");
        }
        let f = flach(&menue(&mit_aufnahme(Aufnahme {
            grund: "error: capture failed".to_string(),
            ..Aufnahme::default()
        })));
        assert!(
            hat(&f, "○ Screen recording stopped — error: capture failed"),
            "{f:?}"
        );
    }

    #[test]
    fn the_recording_toggle_flips_its_word() {
        let f = flach(&menue(&laeuft()));
        assert!(hat(&f, "Stop screen recording"), "{f:?}");
        assert!(!hat(&f, "Start screen recording"));
        let f = flach(&menue(&mit_aufnahme(Aufnahme {
            an: false,
            ..Aufnahme::default()
        })));
        assert!(hat(&f, "Start screen recording"), "{f:?}");
        assert!(!hat(&f, "Stop screen recording"));
    }

    #[test]
    fn the_recording_toggle_works_without_a_service() {
        // The session runs in this process; a missing service must not take
        // the toggle (or the line) with it.
        let mut b = mit_aufnahme(Aufnahme {
            aktiv: true,
            grund: String::new(),
            frames: 3,
            changes: 1,
            hz: 0.5,
            ..Aufnahme::default()
        });
        b.erreichbar = false;
        b.ping = None;
        b.freigabe = None;
        let f = flach(&menue(&b));
        assert!(hat(&f, "Stop screen recording"), "{f:?}");
        assert!(
            hat(&f, "● Screen recording active · 0.5 Hz · 3 frames · 1 changes"),
            "{f:?}"
        );
    }

    #[test]
    fn the_recording_line_sits_directly_under_the_state_word() {
        let f = flach(&menue(&laeuft()));
        assert_eq!(f.first(), Some(&Some("ready".to_string())));
        assert_eq!(
            f.get(1),
            Some(&Some("○ Screen recording not running".to_string()))
        );
    }
}
