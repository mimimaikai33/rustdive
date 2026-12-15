//! Die kleinste Kette: mehrere Schritte, jeder mit einer eigenen Nachbedingung.
//!
//! Ein Akt plus eine Pruefung ist eine Demo. Drei Akte mit je einer eigenen
//! Nachbedingung sind ein Werkzeug — zum ersten Mal haengt eine Entscheidung
//! von der vorigen ab.
//!
//! Was hier bewusst nicht passiert:
//!
//! * **Kein Zustand zwischen den Schritten ausser der Nummer.** Node-IDs
//!   werden aus (Bundle, Fenster, Rolle, Label, Pfad) abgeleitet und
//!   ueberleben eine Handlung nicht: ein Dialog oeffnet sich, ein Menue klappt
//!   zu, und dieselbe Zahl zeigt danach auf etwas anderes oder auf nichts.
//!   Jeder Schritt liest den Baum deshalb frisch. Das kostet rund 4 ms und ist
//!   die einzige Variante, die nicht irgendwann auf einen toten Knoten klickt.
//! * **Kein Replan und keine Wiederholung.** Nach dem ersten roten Schritt ist
//!   Schluss, auch wenn der naechste harmlos waere. Ein Werkzeug, das nach
//!   einem Misserfolg weitermacht, macht aus einem falschen Klick drei.
//! * **Keine Nebenlaeufigkeit.** Die Schritte laufen nacheinander; sie
//!   veraendern denselben Bildschirm, den der naechste wieder liest.
//! * **Eine App je Kette.** Das Handle haengt an der PID aus der
//!   Kommandozeile. Ein Schritt, der die App wechselt, ist ein zweiter Aufruf
//!   und keine Fortsetzung — sonst liest Schritt 2 den Baum einer App, die
//!   gar nicht mehr vorn ist.
//!
//! Warum die Nachbedingung nicht neu erfunden wird: `postcondition::check` ist
//! die eine Definition, und ein `Expect` darf mitgegeben werden. Heute gibt die
//! Kette keins mit — sie kennt ein Ziel als Text, keinen Zielzustand. Der Haken
//! dafuer steht in `Host::settle`: die Attrappe in den Tests liefert das Urteil,
//! der echte Host ruft `check`.
//!
//! Warum ein Trait und nicht direkt `AppHandle`: `run` und `serve` tragen ihre
//! Orchestrierung noch selbst, und sie zusammenzulegen ist ein eigener Schritt.
//! Bis dahin ist dieser Trait die Naht, an der die Kette ohne Rechner pruefbar
//! ist — und genau die zwei Eigenschaften, auf die es ankommt ("haelt beim
//! ersten roten Schritt", "haelt die Obergrenze"), lassen sich damit beweisen
//! statt behaupten.

use std::io::Write;
use std::path::Path;
use std::time::Instant;

use rustdive_core::{
    Decision, Expect, Journal, Kind, Node, NodeId, Platform, Risk, SceneSnapshot, classify, decide,
    risk_input, tree_context,
};
use rustdive_mac::ax::AppHandle;

use crate::plan;
use crate::postcondition::{self, Verdict};

/// Mehr Schritte nimmt eine Kette nicht an.
///
/// Die Zahl ist keine Messung, sondern eine Notbremse: eine Kette, die sich
/// selbst verlaengert, ist ein Fehler, kein Merkmal. Zwoelf Schritte decken
/// jeden Ablauf, den dieses Werkzeug heute sinnvoll kann.
pub const MAX_STEPS: usize = 12;

/// Was eine Handlung gemeldet hat.
pub struct Press {
    pub action: String,
    pub performed: bool,
}

/// Alles, was die Kette von der Welt braucht.
///
/// Vier Methoden, weil ein Schritt genau vier Dinge tut: sehen, pruefen,
/// handeln, nachsehen. Mehr Schnittstelle waere eine Wette auf eine Zukunft,
/// die noch niemand kennt.
pub trait Host {
    /// Liest den Baum und versiegelt ihn.
    fn capture(&mut self) -> Result<SceneSnapshot, String>;

    /// Welche App ist vorn? Der Fokuswechsel ist eines der Signale.
    fn front(&mut self) -> Option<i32>;

    /// Drueckt einen Knoten.
    fn press(&mut self, id: NodeId) -> Result<Press, String>;

    /// Sieht nach, ob die Handlung gewirkt hat.
    ///
    /// Die Signatur ist die von `postcondition::check` ohne das Handle — der
    /// echte Host reicht nur durch. Damit gibt es eine Definition davon, was
    /// "gewirkt" heisst, und die Kette kann trotzdem ohne Rechner laufen.
    fn settle(
        &mut self,
        before: &SceneSnapshot,
        node: NodeId,
        front_before: Option<i32>,
        budget_ms: u64,
        expect: Option<&Expect>,
    ) -> Result<Verdict, String>;

    /// Die Menueleiste, gelesen nur wenn danach gefragt wird.
    ///
    /// Getrennt von `capture`, weil sie an der App haengt und nicht am
    /// Fenster: der Fenster-Walk sieht sie nie. Sie in jeden Capture zu
    /// haengen waere der einfache Weg und der falsche — 116 bis 176 Punkte,
    /// die fast nie das Ziel sind, in jedem Schritt. Die Vorgabe ist leer,
    /// damit jede Attrappe ohne Menue auskommt und ein Host ohne Leiste
    /// nichts erfindet.
    fn menus(&mut self) -> Vec<Node> {
        Vec::new()
    }
}

/// Der echte Host: eine geoeffnete Verbindung zur App.
pub struct MacHost {
    handle: AppHandle,
    /// Der Baum des letzten Zugriffs.
    ///
    /// `press` nimmt daraus den Knoten und den Griff zum Element. Ohne ihn
    /// muesste der Druck den Baum ein zweites Mal lesen, nur um denselben
    /// Knoten wiederzufinden — und das ist der teuerste Teil der Handlung.
    tree: Option<rustdive_mac::ax::AxTree>,
    /// Die Menuepunkte des letzten Menue-Zugriffs.
    ///
    /// Sie stehen in keinem Fensterbaum, also muss `press` sie hier finden:
    /// der Knoten kommt aus `menus`, der Griff aus dem Handle.
    menus: Vec<Node>,
}

impl MacHost {
    pub fn attach(pid: i32, scale: rustdive_core::Scale) -> Result<MacHost, String> {
        AppHandle::attach(pid, scale)
            .map(|handle| MacHost {
                handle,
                tree: None,
                menus: Vec::new(),
            })
            .map_err(|e| e.to_string())
    }
}

impl Host for MacHost {
    fn capture(&mut self) -> Result<SceneSnapshot, String> {
        let tree = self.handle.capture().map_err(|e| e.to_string())?;
        // Die Knoten werden geklont, weil der Baum darueber hinaus gebraucht
        // wird: er haelt die Griffe, mit denen der Druck ohne zweiten Walk
        // auskommt. Ein Klon ueber 124 Knoten kostet Mikrosekunden, der
        // zweite Walk 85 ms.
        let snapshot = SceneSnapshot::seal_with(
            Platform::MacOs,
            rustdive_mac::display_info(),
            tree.nodes.clone(),
            tree.degraded || tree.truncated,
        );
        self.tree = Some(tree);
        Ok(snapshot)
    }

    fn menus(&mut self) -> Vec<Node> {
        // Ein Lesefehler ist hier kein Grund abzubrechen: ohne Leiste gibt es
        // nichts zu finden, und der Aufrufer meldet das Ziel als nicht
        // gefunden — dieselbe Auskunft wie "App ohne Menueleiste".
        let nodes = self.handle.menu_nodes().unwrap_or_default();
        self.menus = nodes.clone();
        nodes
    }

    fn front(&mut self) -> Option<i32> {
        rustdive_mac::ax::frontmost_pid()
    }

    fn press(&mut self, id: NodeId) -> Result<Press, String> {
        // Der Knoten steht im Baum des letzten Zugriffs, und der Griff dazu
        // im Handle. Fehlt eines von beiden, ist das ein Fehlschlag und kein
        // Grund, den Baum neu zu lesen: die Kette hat gerade erst gelesen.
        let Some(tree) = self.tree.as_ref() else {
            return Err("kein Baum gelesen — nichts gedrueckt".into());
        };
        // Fenster zuerst, dann Menue: ein Menuepunkt steht in keinem Fenster.
        let node = tree
            .nodes
            .iter()
            .find(|n| n.id == id)
            .or_else(|| self.menus.iter().find(|n| n.id == id));
        let Some(node) = node else {
            return Err("Knoten nicht im Baum dieses Schritts — nichts gedrueckt".into());
        };
        let Some(element) = self.handle.element(id) else {
            return Err("Element nicht mehr im Baum — nichts gedrueckt".into());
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
}

/// Was die Kette wissen muss, ohne dass es im Code steht.
pub struct Settings<'a> {
    pub confirm: bool,
    /// Wie lange eine Nachbedingung hoechstens nachsehen darf.
    pub budget_ms: u64,
    /// Pfad 2 befragen, wenn Pfad 1 nichts findet. Im Test aus, weil er einen
    /// lokalen Embedding-Dienst braucht und ein Test ohne Dienst nichts prueft.
    pub semantic: bool,
    /// Wohin die Kette schreibt. Als Parameter, damit ein Test nicht ins
    /// Journal des Benutzers schreibt.
    pub journal: &'a Path,
}

/// Warum die Kette zu Ende ist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// Alle Schritte gelaufen oder im Trockenlauf geplant.
    Kein,
    /// Ein Schritt war rot. Ab hier wurde nichts mehr gedrueckt.
    Rot,
    /// Die Kette war von vornherein zu lang.
    ZuVieleSchritte,
    /// Das Journal liess sich nicht lesen oder nicht schreiben.
    KeinJournal,
}

/// Das Ergebnis eines Schritts.
pub struct Report {
    pub index: usize,
    pub goal: String,
    pub green: bool,
    pub dry: bool,
    /// Kurzform fuer das Journal: gruen, trocken, ziel, gate, gesendet, rot.
    pub reason: &'static str,
}

/// Was die Kette im Ganzen ergeben hat.
pub struct Summary {
    pub reports: Vec<Report>,
    pub stop: Stop,
    /// Bei `Stop::Rot` der Schritt, bei dem es aufgehoert hat (1-basiert).
    pub stopped_at: Option<usize>,
    pub green: usize,
    pub dry: usize,
    pub total_ms: f64,
}

impl Summary {
    /// Gilt der Lauf als Erfolg? Trockenlauf zaehlt als Erfolg — es ist nichts
    /// schiefgegangen, es ist nur nichts passiert.
    pub fn ok(&self) -> bool {
        self.stop == Stop::Kein
    }
}

/// `rustdive task --pid P ZIEL ZIEL ...` — der Einstieg von der Kommandozeile.
pub fn run(pid: i32, goals: &[String], confirm: bool) -> bool {
    let display = rustdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    let mut host = match MacHost::attach(pid, scale) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("Verbindung zur App {pid} fehlgeschlagen: {e}");
            return false;
        }
    };

    let path = crate::serve::journal_path();
    let settings = Settings {
        confirm,
        budget_ms: 180,
        semantic: true,
        journal: &path,
    };

    run_chain(&mut host, goals, &settings).ok()
}

/// Fuehrt die Kette aus. Haelt beim ersten roten Schritt.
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
        println!("Keine Schritte angegeben.");
        return leer(Stop::Kein, t0);
    }

    // Vor dem ersten Zugriff, nicht mittendrin: eine Kette, die bei Schritt 7
    // merkt, dass sie zu lang war, hat sechs Aktionen zu viel getan.
    if total > MAX_STEPS {
        println!("Kette abgelehnt: {total} Schritte, hoechstens {MAX_STEPS}. Nichts ausgefuehrt.");
        return leer(Stop::ZuVieleSchritte, t0);
    }

    let mut journal = match open_journal(settings.journal) {
        Ok(j) => j,
        Err(e) => {
            // Fail-closed wie im Dienst: ohne pruefbaren Nachweis wird nicht
            // gehandelt. Ein Lauf, den niemand belegen kann, ist ein Lauf, den
            // man spaeter nicht von einem Unfall unterscheiden kann.
            eprintln!("{e}");
            eprintln!("Nichts ausgefuehrt. Pruefen mit: rustdive replay");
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
        println!("Schritt {n}/{total}  {goal:?}");

        let report = match one_step(host, &mut journal, settings, n, total, goal) {
            Ok(r) => r,
            Err(e) => {
                // Auch ein Abbruch ohne Urteil gehoert ins Journal: sonst
                // liest sich die Kette spaeter wie eine, die hier einfach
                // aufgehoert hat, ohne dass jemand sagen kann, warum.
                let _ = record(
                    &mut journal,
                    settings.journal,
                    Kind::Decide,
                    format!("schritt={n}/{total} abbruch={e}"),
                );
                println!("  Abbruch: {e}");
                stop = Stop::Rot;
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

        // Der Abbruch gehoert ins Journal, sonst liest sich die Kette spaeter
        // wie eine, die drei Schritte hatte und nicht vier.
        let _ = record(
            &mut journal,
            settings.journal,
            Kind::Decide,
            format!("schritt={n}/{total} abbruch={reason}"),
        );
        println!("  Kette haelt bei Schritt {n} von {total}.");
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

/// Ein Schritt: sehen, entscheiden, handeln, nachsehen.
///
/// `Err` heisst Infrastruktur kaputt (Baum nicht lesbar, Journal nicht
/// schreibbar). Ein nicht gefundenes Ziel ist dagegen ein regulaeres rotes
/// Ergebnis — es ist die Antwort, nicht der Ausfall.
fn one_step(
    host: &mut dyn Host,
    journal: &mut Journal,
    settings: &Settings,
    n: usize,
    total: usize,
    goal: &str,
) -> Result<Report, String> {
    let before = host
        .capture()
        .map_err(|e| format!("Baum nicht lesbar: {e}"))?;

    // Erst im Fenster, dann in der Menueleiste. Die Leiste kostet einen
    // eigenen Zugriff (gemessen 7 bis 10 ms warm), deshalb erst dann, wenn der
    // Fensterbaum nichts hergibt — und nicht in jedem Schritt.
    // Nur im Menue-Zweig belegt; der Borrow von `choice` haengt daran.
    let mut erweitert: Vec<Node>;
    let choice = match resolve(&before.nodes, goal, settings.semantic) {
        Ok(c) => c,
        Err(miss) => {
            let menus = host.menus();
            if menus.is_empty() {
                println!("  {}", miss_line(&miss, goal));
                return Ok(Report {
                    index: n,
                    goal: goal.to_string(),
                    green: false,
                    dry: false,
                    reason: "ziel",
                });
            }
            println!("  Menue    {} Punkte gelesen", menus.len());
            erweitert = before.nodes.clone();
            erweitert.extend(menus);
            match resolve(&erweitert, goal, settings.semantic) {
                Ok(c) => c,
                Err(zweit) => {
                    println!("  {}", miss_line(&zweit, goal));
                    return Ok(Report {
                        index: n,
                        goal: goal.to_string(),
                        green: false,
                        dry: false,
                        reason: "ziel",
                    });
                }
            }
        }
    };

    println!(
        "  Ziel     {} {:?}",
        choice.node.role_short(),
        choice.node.label
    );
    println!("  Quelle   {}", choice.source());
    println!(
        "  Risiko   {} -> {}",
        choice.risk.tag(),
        choice.decision.tag()
    );

    // Dasselbe Gate wie im Einzelakt, und beide Arten zu halten: `Preview`
    // heisst, ich weiss was das ist und es ist zu gefaehrlich; `Ask` heisst,
    // ich weiss es nicht. Nur `Preview` zu pruefen hiesse, die Kette drueckt
    // genau das, was die Heuristik nicht versteht — ein Freibrief durch
    // Auslassung. In der Kette ist beides ein Abbruch, kein Ueberspringen:
    // der naechste Schritt baute auf einem Zustand auf, der nie erreicht wurde.
    if choice.decision == Decision::Preview || choice.decision == Decision::Ask {
        println!("  Gate     haelt an: {}", choice.risk.tag());
        return Ok(Report {
            index: n,
            goal: goal.to_string(),
            green: false,
            dry: false,
            reason: "gate",
        });
    }

    if !settings.confirm {
        record(
            journal,
            settings.journal,
            Kind::Decide,
            format!(
                "schritt={n}/{total} ziel={goal:?} trockenlauf id={} risiko={}",
                choice.node.id.0,
                choice.risk.tag()
            ),
        )?;
        println!("  Trockenlauf: nichts gedrueckt");
        return Ok(Report {
            index: n,
            goal: goal.to_string(),
            green: true,
            dry: true,
            reason: "trocken",
        });
    }

    let front_before = host.front();

    let pressed = host.press(choice.node.id)?;
    record(
        journal,
        settings.journal,
        Kind::Act,
        format!(
            "schritt={n}/{total} ziel={goal:?} id={} aktion={} gesendet={}",
            choice.node.id.0, pressed.action, pressed.performed
        ),
    )?;

    println!(
        "  Aktion   {} · gesendet {}",
        pressed.action, pressed.performed
    );
    if !pressed.performed {
        return Ok(Report {
            index: n,
            goal: goal.to_string(),
            green: false,
            dry: false,
            reason: "gesendet",
        });
    }

    let verdict = host.settle(
        &before,
        choice.node.id,
        front_before,
        settings.budget_ms,
        None,
    )?;

    record(
        journal,
        settings.journal,
        Kind::Verify,
        format!(
            "schritt={n}/{total} gruen={} zugriffe={} lesen={:.1}ms",
            verdict.ok(),
            verdict.attempts,
            verdict.read_ms
        ),
    )?;

    println!(
        "  Pruefung {} · {} Zugriff(e) · {:.1} ms Lesen",
        if verdict.ok() { "gruen" } else { "rot" },
        verdict.attempts,
        verdict.read_ms
    );

    Ok(Report {
        index: n,
        goal: goal.to_string(),
        green: verdict.ok(),
        dry: false,
        reason: if verdict.ok() { "gruen" } else { "rot" },
    })
}

/// Wie das Ziel gefunden wurde.
///
/// Die Variante traegt die Zahlen, nicht den fertigen Satz: `run` zeigt die
/// Begruendungen, die Kette nicht, und der Dienst reicht sie ueber JSON
/// weiter. Der Satz entsteht beim Aufrufer, die Entscheidung entsteht hier.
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
    /// Ein Menuepunkt, per Titel gefunden.
    Menu {
        /// Erreichbar, aber nicht ausloesbar: ausgegraut.
        disabled: bool,
    },
}

/// Was aus einem Ziel im Baum geworden ist: ein Knoten, sein Risiko, das
/// Urteil des Gates.
#[derive(Debug)]
pub struct Choice<'a> {
    pub node: &'a Node,
    pub risk: Risk,
    pub decision: Decision,
    pub how: Found,
}

impl Choice<'_> {
    /// Die Herkunft als eine Zeile.
    ///
    /// Genau diese Zeile steht bei jedem Aufrufer unter "Quelle". Sie hier zu
    /// bauen ist der Grund, warum sie ueberall gleich aussieht: vorher stand
    /// sie dreimal im Code, mit drei Gelegenheiten auseinanderzulaufen.
    pub fn source(&self) -> String {
        match &self.how {
            Found::Heuristic { score, reasons } => {
                format!("Pfad 1 · Score {score} · {}", reasons.join(", "))
            }
            Found::Semantic {
                score,
                margin,
                call_ms,
            } => format!("Pfad 2 · Embedding {score:.3} · Abstand {margin:.3} · {call_ms:.1} ms"),
            Found::Menu { disabled } => {
                if *disabled {
                    "Pfad 1 · Menueleiste · deaktiviert: erreichbar, nicht ausloesbar".to_string()
                } else {
                    "Pfad 1 · Menueleiste · Titel genau".to_string()
                }
            }
        }
    }
}

/// Warum kein Knoten gewaehlt wurde.
#[derive(Debug)]
pub enum Miss {
    /// Pfad 2 wurde nicht befragt.
    NotAsked,
    /// Pfad 2 lief und lieferte nichts.
    Nothing,
    /// Pfad 2 fand etwas, aber der Abstand traegt keine Entscheidung.
    Insecure {
        best: String,
        score: f32,
        margin: f32,
        hits: Vec<(String, f32)>,
    },
    /// Pfad 2 war nicht erreichbar.
    Unavailable(String),
}

impl std::fmt::Display for Miss {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Miss::NotAsked => write!(f, "kein Ziel im Baum"),
            Miss::Nothing => write!(f, "Pfad 2 lieferte keinen Kandidaten"),
            Miss::Unavailable(e) => write!(f, "Pfad 2 nicht verfuegbar: {e}"),
            Miss::Insecure {
                best,
                score,
                margin,
                ..
            } => write!(
                f,
                "Pfad 2 fand {best:?} mit {score:.3}, Abstand nur {margin:.3} — zu knapp, ich handle nicht"
            ),
        }
    }
}

/// Risiko und Gate-Urteil eines Knotens.
///
/// Die zweite Haelfte dessen, was vorher an drei Stellen stand: `classify` mit
/// einem Kontext aus dem Baum, danach `decide`. Wer einen Knoten druecken will,
/// fragt hier — und nicht die Heuristik nach.
pub fn assess(node: &Node, nodes: &[Node]) -> (Risk, Decision) {
    let risk = classify(&risk_input(node, tree_context(nodes)));
    (risk, decide(risk))
}

/// Der Titel eines Menuepunkts ohne Kuerzel.
///
/// Menuepunkte tragen ihr Kuerzel oft im selben Feld: "Sichern  Cmd-S". Zwei
/// Leerzeichen trennen Titel und Kuerzel, ein Tabulator auch. Alles danach ist
/// Anzeige, nicht Name — und wer "Sichern" sagt, meint nicht "Sichern  Cmd-S".
fn menu_title(label: &str) -> &str {
    let ohne_tab = match label.find('\t') {
        Some(i) => &label[..i],
        None => label,
    };
    match ohne_tab.find("  ") {
        Some(i) => ohne_tab[..i].trim_end(),
        None => ohne_tab.trim_end(),
    }
}

/// Der Menuepunkt, dessen Titel genau das Ziel ist.
///
/// Ein aktiver exakter Treffer schlaegt einen ausgegrauten; ein ausgegrauter
/// wird zurueckgegeben, wenn es keinen aktiven gibt, damit der Aufrufer ihn
/// als "erreichbar, nicht ausloesbar" melden kann statt ihn zu ueberspringen.
fn exact_menu<'a>(nodes: &'a [Node], goal: &str) -> Option<&'a Node> {
    let gesucht = menu_title(goal).to_lowercase();
    if gesucht.is_empty() {
        return None;
    }
    let mut ausgegraut: Option<&'a Node> = None;
    for n in nodes {
        if n.role != "AXMenuItem" {
            continue;
        }
        if menu_title(&n.label).to_lowercase() != gesucht {
            continue;
        }
        if n.enabled {
            return Some(n);
        }
        if ausgegraut.is_none() {
            ausgegraut = Some(n);
        }
    }
    ausgegraut
}

/// Pfad 1 zuerst, Pfad 2 nur wenn Pfad 1 nichts findet und sich sicher ist.
///
/// Das ist die einzige Stelle, an der ein Ziel zu einem Knoten wird. `run`, die
/// Kette und der Dienst fragen hier; vorher stand die Regel dreimal im Code,
/// und jede Kopie hatte ihre eigene Meinung dazu, wann ein Abstand reicht.
pub fn resolve<'a>(nodes: &'a [Node], goal: &str, semantic: bool) -> Result<Choice<'a>, Miss> {
    // Menuepunkte zuerst, aber nur bei exakter Gleichheit. Ein Menue ist eine
    // Liste von Befehlen, und "Sichern" neben "Sichern unter …" ist der Fall,
    // an dem jede Aehnlichkeit daneben greift: ein Praefix ist ein anderer
    // Befehl mit anderen Folgen. Deshalb entscheidet hier Gleichheit, nicht
    // Naehe — und ein ausgegrauter Punkt gewinnt trotzdem gegen den Praefix,
    // damit nicht "Sichern unter …" gedrueckt wird, weil "Sichern" grau ist.
    if let Some(node) = exact_menu(nodes, goal) {
        let (risk, decision) = assess(node, nodes);
        return Ok(Choice {
            node,
            risk,
            // Ein deaktivierter Punkt ist ein stiller No-Op: `AXPress` meldet
            // Erfolg und tut nichts. Er wird gefunden und dann angehalten,
            // nicht gedrueckt und als Erfolg gezaehlt.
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

    if let Some(c) = plan::rank(nodes, goal).first() {
        return Ok(Choice {
            node: c.node,
            risk: c.risk,
            decision: decide(c.risk),
            how: Found::Heuristic {
                score: c.score,
                reasons: c.reasons.clone(),
            },
        });
    }

    if !semantic {
        return Err(Miss::NotAsked);
    }

    match plan::semantic_scan(nodes, goal, 3) {
        Ok(scan) => match scan.hits.first() {
            Some(hit) if scan.confidence.confident => {
                let node = &nodes[hit.node_index];
                let (risk, decision) = assess(node, nodes);
                Ok(Choice {
                    node,
                    risk,
                    decision,
                    how: Found::Semantic {
                        score: hit.score,
                        margin: scan.confidence.margin,
                        call_ms: scan.call_ms,
                    },
                })
            }
            Some(hit) => Err(Miss::Insecure {
                best: nodes[hit.node_index].label.clone(),
                score: hit.score,
                margin: scan.confidence.margin,
                hits: scan
                    .hits
                    .iter()
                    .map(|h| (nodes[h.node_index].label.clone(), h.score))
                    .collect(),
            }),
            None => Err(Miss::Nothing),
        },
        Err(e) => Err(Miss::Unavailable(e.to_string())),
    }
}

/// Der Grund in der Formulierung, die die Kette zeigt.
///
/// Absichtlich nicht ueber `Display`: `run` sagt dieselbe Sache anders, und
/// beide Texte standen vorher schon so in der Ausgabe. Geteilt ist die
/// Entscheidung, nicht der Satz.
fn miss_line(miss: &Miss, goal: &str) -> String {
    match miss {
        Miss::NotAsked => format!("Ziel nicht gefunden: {goal:?}"),
        Miss::Unavailable(e) => format!("Ziel nicht gefunden: {goal:?} ({e})"),
        other => other.to_string(),
    }
}

/// Liest die Kette von Platte, oder beginnt eine leere.
fn open_journal(path: &Path) -> Result<Journal, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Journal::from_jsonl(&text)
            .map_err(|e| format!("Journal {} nicht lesbar: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Journal::new()),
        Err(e) => Err(format!("Journal {} nicht lesbar: {e}", path.display())),
    }
}

/// Haengt einen Eintrag an die Kette und an die Datei.
///
/// Die Datei wird nur angehaengt, nie neu geschrieben: eine Datei, die bei
/// jedem Schritt ersetzt wird, ist genau dann halb geschrieben, wenn der Strom
/// ausgeht. Anders als im Dienst wird ein Fehler hier nicht verschluckt — die
/// Kette haelt an, weil ein Schritt ohne Eintrag spaeter nicht zu belegen ist.
///
/// Das ist der zweite Schreiber auf dieselbe Datei. `serve::record` und diese
/// Funktion gehoeren zusammengelegt, sobald die beiden Orchestratoren
/// zusammengelegt werden; heute sind sie durch den Dateinamen verbunden und
/// nicht durch Code.
fn record(journal: &mut Journal, path: &Path, kind: Kind, payload: String) -> Result<(), String> {
    let entry = journal
        .append(kind, payload)
        .map_err(|b| format!("Journal verweigert den Eintrag: {b}"))?;

    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("Journal {} nicht schreibbar: {e}", path.display()))?;

    let line =
        serde_json::to_string(&entry).map_err(|e| format!("Eintrag nicht serialisierbar: {e}"))?;

    writeln!(file, "{line}").map_err(|e| format!("Eintrag nicht schreibbar: {e}"))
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
        (d, _) if d > 0 => format!("{d} von {total} geplant, nichts gedrueckt"),
        (_, Stop::Rot) => format!("{green} von {total} gruen"),
        (_, Stop::ZuVieleSchritte) => "nichts ausgefuehrt".to_string(),
        (_, Stop::KeinJournal) => "nichts ausgefuehrt, Journal nicht verfuegbar".to_string(),
        _ => format!("{green} von {total} gruen, vollstaendig"),
    };

    // Der Grund steht am letzten Bericht. Bricht die Kette vorher ab (Baum
    // nicht lesbar), gibt es keinen — dann bleibt der Schritt ohne Klammer,
    // statt ein Fragezeichen zu zeigen, das wie ein Fehler aussieht.
    let wo = match stopped_at {
        Some(n) => match reports.last() {
            Some(r) => format!(" · gestoppt bei Schritt {n} ({})", r.reason),
            None => format!(" · gestoppt bei Schritt {n}"),
        },
        None => String::new(),
    };

    println!("Kette   {stand}{wo} · {total_ms:.1} ms");
    // Eine Zeile, die man spaeter wiedererkennt: das Journal ist die Quelle,
    // diese Ausgabe ist die Zusammenfassung davon.
    println!("Journal {}", crate::serve::journal_path().display());
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustdive_core::{DisplayInfo, Rect, Scale};
    use std::path::PathBuf;

    fn knopf(label: &str) -> Node {
        Node {
            id: NodeId::derive("app", "win", "AXButton", label, &[0]),
            role: "AXButton".into(),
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
            expect_met: None,
            attempts: 1,
            read_ms: 1.0,
            waited_ms: 0.0,
        }
    }

    /// Die Attrappe: derselbe Baum bei jedem Zugriff, ein vorgegebenes Urteil
    /// je Schritt, und ein Protokoll der Druecke. Damit ist die Kette ohne
    /// Rechner und ohne App pruefbar.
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
            let gruen = self.urteil.get(self.gelesen).copied().unwrap_or(true);
            self.gelesen += 1;
            Ok(verdict(gruen))
        }
    }

    /// Ein eigenes Journal je Test: `cargo test` laeuft parallel, und zwei
    /// Tests auf derselben Datei waeren ein Fehler, der wie ein Zufall aussieht.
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
            journal: path,
        }
    }

    /// Die Kernforderung: nach dem ersten roten Schritt passiert nichts mehr.
    /// Nachgewiesen an drei Stellen — der Zaehler der Druecke, die Laenge der
    /// Berichte und die Abbruchzeile im Journal.
    #[test]
    fn kette_haelt_beim_ersten_roten_schritt() {
        let path = journal("rot");
        let mut host = Attrappe::neu(vec![knopf("weiter")], vec![true, false, true]);
        let goals = vec!["weiter".to_string(), "weiter".into(), "weiter".into()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(summary.stop, Stop::Rot);
        assert_eq!(summary.stopped_at, Some(2));
        assert_eq!(summary.green, 1);
        assert_eq!(summary.reports.len(), 2, "Schritt 3 darf nicht mehr laufen");
        assert_eq!(host.gedrueckt.len(), 2, "genau zwei Druecke, nicht drei");

        let text = std::fs::read_to_string(&path).expect("Journal muss da sein");
        assert!(
            text.contains("schritt=2/3"),
            "der Abbruch nennt den Schritt: {text}"
        );
        assert!(text.contains("abbruch=rot"), "{text}");
        assert!(
            !text.contains("schritt=3/3"),
            "Schritt 3 hat nie stattgefunden: {text}"
        );
    }

    /// Die Obergrenze greift vor dem ersten Zugriff, nicht mittendrin.
    #[test]
    fn obergrenze_greift_vor_dem_ersten_schritt() {
        let path = journal("cap");
        let mut host = Attrappe::neu(vec![knopf("weiter")], Vec::new());
        let goals: Vec<String> = (0..MAX_STEPS + 1).map(|_| "weiter".to_string()).collect();

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(summary.stop, Stop::ZuVieleSchritte);
        assert!(summary.reports.is_empty());
        assert!(host.gedrueckt.is_empty(), "kein einziger Druck");
    }

    /// Trockenlauf: jeder Schritt wird geplant, keiner gedrueckt.
    #[test]
    fn trockenlauf_plant_alles_und_drueckt_nichts() {
        let path = journal("trocken");
        let mut host = Attrappe::neu(vec![knopf("weiter")], Vec::new());
        let goals: Vec<String> = vec!["weiter".into(), "weiter".into(), "weiter".into()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, false));

        assert!(summary.ok());
        assert_eq!(summary.dry, 3);
        assert_eq!(summary.reports.len(), 3);
        assert!(
            host.gedrueckt.is_empty(),
            "im Trockenlauf wird nichts gedrueckt"
        );
    }

    /// Ein Ziel, das niemand findet, ist rot — und haelt die Kette an.
    #[test]
    fn nicht_gefundenes_ziel_ist_rot() {
        let path = journal("ziel");
        let mut host = Attrappe::neu(vec![knopf("weiter")], Vec::new());
        let goals = vec!["gibtsnicht".to_string(), "weiter".into()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(summary.stop, Stop::Rot);
        assert_eq!(summary.stopped_at, Some(1));
        assert_eq!(summary.reports.len(), 1);
        assert!(host.gedrueckt.is_empty());
    }

    /// Die gemeinsame Aufloesung muss denselben Knoten liefern wie vorher die
    /// Kopie in `run` — und dieselbe Zeile unter "Quelle". Der Text ist der
    /// Teil, den der Nutzer sieht; wenn er sich aendert, hat der Umbau etwas
    /// veraendert, was niemand wollte.
    #[test]
    fn gemeinsame_aufloesung_zeigt_denselben_text_wie_vorher() {
        let nodes = vec![knopf("Weiter"), knopf("Weiter zurueck"), knopf("Zurueck")];
        let choice = resolve(&nodes, "weiter zurueck", false).expect("muss finden");

        // So hat `run` die Zeile gebaut, bevor sie hierher wanderte.
        let alt = plan::rank(&nodes, "weiter zurueck");
        let erwartet = format!(
            "Pfad 1 · Score {} · {}",
            alt[0].score,
            alt[0].reasons.join(", ")
        );

        assert_eq!(choice.source(), erwartet);
        assert_eq!(choice.node.id, alt[0].node.id);
        assert_eq!(choice.risk, alt[0].risk);
        assert_eq!(choice.decision, decide(alt[0].risk));
    }

    /// Das Urteil des Gates gehoert zur Aufloesung, nicht zum Aufrufer: sonst
    /// muesste jeder Aufrufer `decide` noch einmal rufen und koennte es
    /// vergessen.
    #[test]
    fn aufloesung_traegt_das_gate_urteil_mit() {
        let nodes = vec![knopf("Alles loeschen")];
        let choice = resolve(&nodes, "loeschen", false).expect("muss finden");
        assert_eq!(choice.risk, Risk::Irreversible);
        assert_eq!(choice.decision, Decision::Preview);
    }

    /// Ein Ziel ohne Treffer ist keine Ausnahme, sondern ein `Miss` — die
    /// Aufrufer formulieren daraus ihren Satz.
    /// Ein Griff, der zwischen Aufloesung und Druck verschwindet, ist ein
    /// Fehlschlag und kein stilles Nichtstun: die Kette haelt bei Schritt 1,
    /// und `settle` wird gar nicht erst gefragt. Wer nicht gedrueckt hat, hat
    /// auch nichts nachzusehen — ein Blick auf einen unveraenderten Baum
    /// wuerde nur bestaetigen, dass nichts passiert ist.
    struct Verschwunden;

    impl Host for Verschwunden {
        fn capture(&mut self) -> Result<SceneSnapshot, String> {
            Ok(snapshot(vec![knopf("weiter")]))
        }

        fn front(&mut self) -> Option<i32> {
            Some(4711)
        }

        fn press(&mut self, _id: NodeId) -> Result<Press, String> {
            Err("Element ist zwischen Aufloesung und Druck verschwunden".into())
        }

        fn settle(
            &mut self,
            _before: &SceneSnapshot,
            _node: NodeId,
            _front_before: Option<i32>,
            _budget_ms: u64,
            _expect: Option<&Expect>,
        ) -> Result<Verdict, String> {
            unreachable!("ohne Druck gibt es nichts nachzusehen")
        }
    }

    #[test]
    fn verschwundenes_element_bricht_die_kette_ab_ohne_nachzusehen() {
        let path = journal("weg");
        let mut host = Verschwunden;
        let goals = vec!["weiter".to_string(), "weiter".into()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(summary.stop, Stop::Rot);
        assert_eq!(summary.stopped_at, Some(1), "Abbruch beim ersten Schritt");
        assert!(summary.reports.is_empty(), "kein Bericht ohne Druck");

        let text = std::fs::read_to_string(&path).expect("Journal muss da sein");
        assert!(
            text.contains("abbruch="),
            "der Abbruch steht im Journal: {text}"
        );
        assert!(
            text.contains("verschwunden"),
            "und zwar mit dem Grund: {text}"
        );
        assert!(
            !text.contains("gesendet="),
            "es wurde nichts gesendet: {text}"
        );
    }

    /// Ein Menuepunkt, wie ihn die Leiste liefert: Rolle, Titel, aktiviert.
    fn menue(label: &str, enabled: bool) -> Node {
        let mut n = knopf(label);
        n.role = "AXMenuItem".into();
        n.id = NodeId::derive("app", "menubar", "AXMenuItem", label, &[0, 0, 0]);
        n.enabled = enabled;
        n
    }

    /// Die Falle, an der jede Aehnlichkeit daneben greift: "Sichern" darf
    /// nicht "Sichern unter …" treffen. Ein Praefix ist ein anderer Befehl.
    #[test]
    fn menue_titel_genau_vor_praefix() {
        let nodes = vec![menue("Sichern unter …", true), menue("Sichern", true)];
        let choice = resolve(&nodes, "Sichern", false).expect("Sichern muss sich finden");
        assert_eq!(choice.node.label, "Sichern");
        assert!(
            matches!(choice.how, Found::Menu { disabled: false }),
            "aus der Leiste, nicht aus dem Fenster"
        );
    }

    /// Das Kuerzel steht oft im selben Feld. Es ist Anzeige, nicht Name.
    #[test]
    fn menue_titel_haelt_ein_kuerzel_aus() {
        let nodes = vec![menue("Sichern  Cmd-S", true)];
        let choice = resolve(&nodes, "Sichern", false).expect("Sichern trotz Kuerzel");
        assert_eq!(choice.node.label, "Sichern  Cmd-S");
    }

    /// Ein ausgegrauter Punkt ist erreichbar, aber nicht ausloesbar. Er wird
    /// gefunden und angehalten — und er gewinnt gegen den Praefix, damit nicht
    /// "Sichern unter …" gedrueckt wird, weil "Sichern" grau ist.
    #[test]
    fn ausgegrauter_menuepunkt_wird_angehalten_statt_gedrueckt() {
        let nodes = vec![menue("Sichern unter …", true), menue("Sichern", false)];
        let choice = resolve(&nodes, "Sichern", false).expect("gefunden, nur nicht ausloesbar");
        assert_eq!(choice.node.label, "Sichern");
        assert!(
            choice.decision == Decision::Ask,
            "ein stiller No-Op ist kein Durchwinken"
        );
        assert!(
            choice.source().contains("deaktiviert"),
            "die Quelle sagt, warum: {}",
            choice.source()
        );
    }

    /// Ein Host, in dessen Fenster es das Ziel nicht gibt — nur in der Leiste.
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

    /// Die Kette findet den Punkt in der Leiste und haelt beim Gate an: kein
    /// Druck, kein Nachsehen, und der Abbruch steht im Journal.
    #[test]
    fn kette_haelt_bei_einem_ausgegrauten_menuepunkt() {
        let path = journal("menue");
        let mut host = NurMenue {
            punkte: vec![menue("Sichern", false), menue("Sichern unter …", true)],
            gedrueckt: 0,
        };
        let goals = vec!["Sichern".to_string()];

        let summary = run_chain(&mut host, &goals, &einstellungen(&path, true));

        assert_eq!(
            host.gedrueckt, 0,
            "ein ausgegrauter Punkt wird nicht gedrueckt"
        );
        assert_eq!(summary.stop, Stop::Rot);
        assert_eq!(summary.stopped_at, Some(1));
        assert_eq!(summary.reports.len(), 1);
        assert_eq!(summary.reports[0].reason, "gate");

        let text = std::fs::read_to_string(&path).expect("Journal muss da sein");
        assert!(text.contains("abbruch=gate"), "{text}");
    }

    #[test]
    fn aufloesung_ohne_treffer_ist_ein_miss() {
        let nodes = vec![knopf("Weiter")];
        let miss = resolve(&nodes, "gibtsnicht", false).expect_err("darf nichts finden");
        assert!(matches!(miss, Miss::NotAsked));
    }
}
