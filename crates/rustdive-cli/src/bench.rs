//! `rustdive bench` — eine Zahl, die man zitieren kann.
//!
//! Der Unterschied zu `run` ist nicht die Ausgabe, sondern die Beweisfuehrung.
//! `run` sagt, ob eine Handlung gewirkt hat. `bench` sagt, wie lange jeder
//! Abschnitt gedauert hat, wie oft das Ergebnis belastbar war — und ob
//! dieselbe Nachbedingung auch dann gruen meldet, wenn gar nichts passiert
//! ist.
//!
//! Der letzte Punkt ist der Kern. Die Nachbedingung sieht vier Signale, und
//! drei davon loest der Alltag allein aus: ein Dialog schliesst sich, ein
//! Zeitstempel tickt, der Nutzer tippt daneben. Ein Messlauf, der das nicht
//! von einer Wirkung unterscheidet, misst die Aufmerksamkeit des Beobachters
//! und nennt es Geschwindigkeit. Deshalb zwei Betriebsarten mit demselben
//! Code:
//!
//!   * **handelnd** (Vorgabe): sehen, ranken, entscheiden, druecken,
//!     nachsehen.
//!   * **Kontrolle** (`--no-act`): dasselbe ohne den Druck. Was hier gruen
//!     wird, ist per Definition falsch — und dann ist nicht das System
//!     kaputt, sondern die Messung.
//!
//! Und eine Regel, die den Zustand der App schuetzt: ohne `--repeat` wird
//! hoechstens einmal gedrueckt. Fuenf Laeufe auf "Neues Dokument" sind fuenf
//! Dokumente; ein Messwerkzeug, das den Zustand veraendert, misst beim
//! zweiten Mal etwas anderes.
//!
//! Was hier bewusst *nicht* passiert:
//!
//! * **Kein Dienst.** `run` geht zuerst ueber den Dienst, weil er die
//!   Verbindung warm haelt und 3 bis 8 ms spart. Wer durch ihn hindurch
//!   misst, sieht seine Zahlen und nicht die des Wegs darunter. Gemessen wird
//!   deshalb der direkte Weg — der Dienst ist eine Abkuerzung, keine
//!   Voraussetzung, und seine Wirkung ist eine eigene Messung.
//! * **Kein Journal.** Ein Messlauf ist kein Akt des Nutzers. Was gedrueckt
//!   wurde, steht in der Ausgabe; die Kette in `task` fuehrt weiterhin Buch.
//! * **Kein Netz.** Keine Cloud, keine Datei nach aussen; die Zahl entsteht
//!   auf diesem Rechner und bleibt hier.
//!
//! Ein Aufwaermlauf geht der Messung voraus und wird nicht gezaehlt: der erste
//! Zugriff auf eine App legt Verbindung und Attribut-Caches an. Wer ihn
//! mitzaehlt, misst den Kaltstart und nennt es Latenz.

use std::time::Instant;

use rustdive_core::{Decision, Platform, SceneSnapshot};
use rustdive_mac::ax::AppHandle;

use crate::plan;
use crate::postcondition;
use crate::task;

/// Wie ein Lauf geendet hat.
///
/// Die Namen sind die Zaehlkategorien der Ausgabe und stehen dort woertlich.
/// `Timeout` heisst nicht "der Rechner war langsam", sondern "in der
/// Nachbedingung war bis zum Ablauf der Frist nichts Belastbares zu sehen".
/// Alle Kategorien ausser `Gruen` gehoeren in den Nenner: eine Quote, die nur
/// die geglueckten Laeufe kennt, ist keine Quote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ende {
    Gruen,
    Timeout,
    Gate,
    KeinZiel,
    Abgelehnt,
}

/// Die Zaehler eines Messlaufs.
///
/// Eine Struktur und kein Feld je Zaehler: die Summe ist die Bezugsgroesse
/// jeder Quote, und sie soll nicht an drei Stellen addiert werden.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Ausgaenge {
    gruen: usize,
    timeout: usize,
    gate: usize,
    kein_ziel: usize,
    abgelehnt: usize,
}

impl Ausgaenge {
    fn zaehle(&mut self, ende: Ende) {
        match ende {
            Ende::Gruen => self.gruen += 1,
            Ende::Timeout => self.timeout += 1,
            Ende::Gate => self.gate += 1,
            Ende::KeinZiel => self.kein_ziel += 1,
            Ende::Abgelehnt => self.abgelehnt += 1,
        }
    }

    /// Alle Laeufe, auch die ohne belastbares Signal.
    fn summe(&self) -> usize {
        self.gruen + self.timeout + self.gate + self.kein_ziel + self.abgelehnt
    }
}

/// Median, p50, p90, p95 und Maximum einer Stichprobe.
///
/// Median und p50 stehen beide in der Ausgabe, und sie sind nicht dasselbe:
/// der Median mittelt bei gerader Anzahl die beiden mittleren Werte, p50
/// nimmt den gerundeten Index. Bei ungerader Anzahl fallen sie zusammen. Zwei
/// Zahlen, weil zwei Fragen dahinterstehen — "was ist typisch" und "was steht
/// an der 50-Prozent-Marke".
///
/// Die Perzentile rechnen wie in `latency`: sortieren, Index runden, klemmen.
/// Eine zweite Definition im selben Werkzeug waere eine zweite Zahl, die
/// niemand mit der ersten vergleichen kann.
#[derive(Debug, Clone, Copy)]
struct Stats {
    n: usize,
    median: f64,
    p50: f64,
    p90: f64,
    p95: f64,
    max: f64,
}

impl Stats {
    fn of(mut v: Vec<f64>) -> Option<Stats> {
        if v.is_empty() {
            return None;
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = v.len();
        let at = |q: f64| -> f64 {
            let idx = ((n as f64 - 1.0) * q).round() as usize;
            v[idx.min(n - 1)]
        };
        let median = if n % 2 == 1 {
            v[n / 2]
        } else {
            (v[n / 2 - 1] + v[n / 2]) / 2.0
        };
        Some(Stats {
            n,
            median,
            p50: at(0.50),
            p90: at(0.90),
            p95: at(0.95),
            max: v[n - 1],
        })
    }
}

/// Eine Zeile der Tabelle.
///
/// Die Einheit ist ueberall Millisekunden; nur die Nachkommastellen richten
/// sich nach der Groesse der Stichprobe. Eine Ranker-Zeile mit 0.042 ms als
/// "0.0" auszugeben hiesse, den Ranker als Null zu melden — und genau dieser
/// Wert ist der Punkt, an dem die Architektur steht oder faellt.
fn zeile(name: &str, s: &Stats) {
    let stellen = if s.max < 1.0 { 3 } else { 1 };
    let f = |v: f64| format!("{:>9.prec$}", v, prec = stellen);
    println!(
        "{:<14} {:>4} {} {} {} {} {}",
        name,
        s.n,
        f(s.median),
        f(s.p50),
        f(s.p90),
        f(s.p95),
        f(s.max)
    );
}

/// Anteil als Prozent, ohne Division durch null.
///
/// Ein Lauf ohne Laeufe ist keine Quote von 0 Prozent, sondern keine Quote.
/// Die Funktion liefert trotzdem 0.0 und nicht NaN: eine Zahl mit "nan" in
/// der Ausgabe sieht wie ein Messfehler aus, den man wegdiskutieren kann.
fn anteil(teil: usize, ganz: usize) -> f64 {
    if ganz == 0 {
        return 0.0;
    }
    teil as f64 / ganz as f64 * 100.0
}

/// Ist die Messung ungueltig?
///
/// Jedes Gruen ohne eigene Handlung ist eines. Zwei Wege dahin: die Kontrolle
/// (`--no-act`) meldet gewirkt, oder das System hat einen Druck abgelehnt und
/// die Nachbedingung meldet trotzdem gewirkt. Beides heisst dasselbe — das
/// Signal entsteht ohne uns —, und beides macht jede Zahl dieses Laufs
/// wertlos, nicht nur die eine.
fn messung_kaputt(ohne_aktion_gruen: usize, abgelehnt_gruen: usize) -> bool {
    ohne_aktion_gruen > 0 || abgelehnt_gruen > 0
}

/// Der Aufgaben-Hash: was gemessen wurde, nicht wie oft.
///
/// Er deckt Ziel, App und den Anfangszustand des ersten Laufs — also die
/// Aufgabe, an der die Zahl haengt. Er deckt bewusst *nicht* `--runs` und
/// nicht `--no-act`: sonst waere die Kontrolle eine andere Aufgabe als der
/// gemessene Lauf, und der Vergleich zwischen beiden, auf dem die ganze
/// Beweisfuehrung steht, waere nicht mehr derselbe.
///
/// Genommen wird der Intent-Hash und nicht der exakte. Gemessen: drei Laeufe
/// auf einem unveraenderten Fenster mit 124 Knoten ergaben zwei verschiedene
/// exakte Hashes und einen konstanten Intent — der exakte Hash traegt Werte
/// wie Aenderungsdaten und wandert ohne Handlung. Eine Kennung, die sich
/// zwischen zwei gleichen Laeufen aendert, kennzeichnet nichts.
///
/// Bei `--repeat` beschreibt der Hash den Zustand vor dem ersten Druck. Jeder
/// weitere Lauf beginnt in einem veraenderten Zustand und ist damit eine
/// andere Aufgabe — das steht in der Ausgabe, nicht in dieser Zahl.
fn aufgaben_hash(app_id: &str, goal: &str, start: &[u8; 32]) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"rustdive-bench/1\n");
    h.update(Platform::current().tag().as_bytes());
    h.update(b"\n");
    h.update(app_id.as_bytes());
    h.update(b"\n");
    h.update(goal.as_bytes());
    h.update(b"\n");
    h.update(start);
    h.finalize().to_hex().to_string()[..16].to_string()
}

/// `rustdive bench --pid P ZIEL [--runs N] [--repeat] [--no-act] [--confirm]`.
///
/// `settle_ms` ist die Obergrenze der Nachbedingung — dieselbe Zahl, die auch
/// `run` benutzt. Sie ist Teil des Messaufbaus und steht deshalb in jeder
/// Ausgabe.
pub fn run(
    pid: i32,
    goal: &str,
    runs: usize,
    repeat: bool,
    no_act: bool,
    confirm: bool,
    settle_ms: u64,
) -> bool {
    if runs == 0 {
        eprintln!(
            "Aufruf: rustdive bench --pid N ZIEL [--runs N] [--repeat] [--no-act] [--confirm]"
        );
        return false;
    }

    // Die Zustandsregel. Ein zweiter Druck ist eine zweite Handlung, und die
    // soll niemand bekommen, weil er eine Stichprobe wollte.
    if runs > 1 && !repeat && !no_act {
        eprintln!("{runs} Laeufe mit Handlung sind {runs} Klicks.");
        eprintln!("Ohne --repeat wird hoechstens einmal gedrueckt. Fuer eine");
        eprintln!("Stichprobe ohne Zustandsaenderung: --no-act.");
        return false;
    }

    // Ohne --confirm passiert nichts — wie bei `run`. Dann kann die
    // Nachbedingung aber kein einziges Gruen liefern, und eine 0, die wie ein
    // Befund aussieht, ist schlimmer als eine abgelehnte Messung.
    if !no_act && !confirm {
        eprintln!("Ohne --confirm wird nicht gedrueckt, und ohne Druck kann die");
        eprintln!("Nachbedingung nichts bestaetigen. Zum Messen ohne Handlung:");
        eprintln!("    rustdive bench --pid {pid} {goal:?} --no-act");
        return false;
    }

    let display = rustdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    let Ok(handle) = AppHandle::attach(pid, scale) else {
        eprintln!("Verbindung zur App {pid} fehlgeschlagen");
        return false;
    };
    let app_id = handle.app_id().to_string();

    // Aufwaermlauf. Er veraendert nichts — er liest. Was er anlegt, sind
    // Verbindung und Caches, und die gehoeren nicht in die erste Stichprobe.
    if let Err(e) = handle.capture() {
        eprintln!("Baum nicht lesbar: {e}");
        return false;
    }

    println!("Messung   Programm {pid} ({app_id})");
    println!("Aufgabe   {goal:?}");
    let wieviele = if runs == 1 {
        "1 Lauf".to_string()
    } else {
        format!("{runs} Laeufe")
    };
    let art = match (no_act, repeat) {
        (true, _) => "Kontrolle ohne Aktion",
        (false, true) => "handelnd mit --repeat",
        (false, false) => "handelnd",
    };
    println!("Modus     {art} · {wieviele} · Nachbedingung bis {settle_ms} ms");
    println!();

    let mut see: Vec<f64> = Vec::new();
    let mut rank: Vec<f64> = Vec::new();
    let mut decide: Vec<f64> = Vec::new();
    let mut act: Vec<f64> = Vec::new();
    let mut check: Vec<f64> = Vec::new();
    let mut gesamt: Vec<f64> = Vec::new();
    let mut gesamt_gruen: Vec<f64> = Vec::new();
    let mut aus = Ausgaenge::default();
    let mut abgelehnt_gruen = 0usize;
    let mut unvollstaendig = 0usize;
    let mut start: Option<[u8; 32]> = None;

    for i in 1..=runs {
        let t_all = Instant::now();

        // ---- 1. Sehen
        let t_see = Instant::now();
        let tree = match handle.capture() {
            Ok(t) => t,
            Err(e) => {
                eprintln!("Baum nicht lesbar: {e}");
                return false;
            }
        };
        see.push(t_see.elapsed().as_secs_f64() * 1000.0);

        let luecke = tree.degraded || tree.truncated;
        if luecke {
            unvollstaendig += 1;
        }
        // Geklont wie in `run`: die Stufe "Sehen" endet mit dem Baumlesen,
        // das Versiegeln gehoert zum Gesamtweg. Wer hier klont, misst einen
        // anderen Pfad als den, den das Werkzeug geht.
        let snap = SceneSnapshot::seal_with(Platform::MacOs, display, tree.nodes.clone(), luecke);
        if start.is_none() {
            start = Some(snap.intent);
        }

        // ---- 2. Ranken
        //
        // Pfad 1 allein, damit die Stufe zeigt, was der Ranker kostet, und
        // nicht, was die ganze Entscheidung kostet. `resolve` ruft ihn gleich
        // noch einmal; die Doppelarbeit liegt im Mikrosekundenbereich und
        // steht in "Entscheiden" mit drin.
        //
        // `black_box`: ohne diese Wand darf der Optimierer einen Aufruf
        // entfernen, dessen Ergebnis niemand liest. Die Wand kostet ein
        // bisschen — der Wert ist damit eine obere Grenze und keine
        // gefaellige Zahl. Die Stufe war vorher schneller als die
        // Entscheidung, die sie enthaelt; das war der Hinweis.
        let t_rank = Instant::now();
        let kandidaten = std::hint::black_box(plan::rank(&snap.nodes, goal));
        rank.push(t_rank.elapsed().as_secs_f64() * 1000.0);
        drop(kandidaten);

        // ---- 3. Entscheiden
        let t_decide = Instant::now();
        let resolved = task::resolve(&snap.nodes, goal, true);
        decide.push(t_decide.elapsed().as_secs_f64() * 1000.0);

        let choice = match resolved {
            Ok(c) => c,
            Err(miss) => {
                aus.zaehle(Ende::KeinZiel);
                gesamt.push(t_all.elapsed().as_secs_f64() * 1000.0);
                println!("  {i:>2}. kein Ziel — {miss}");
                continue;
            }
        };

        if matches!(choice.decision, Decision::Preview | Decision::Ask) {
            aus.zaehle(Ende::Gate);
            gesamt.push(t_all.elapsed().as_secs_f64() * 1000.0);
            println!(
                "  {i:>2}. Gate — {}({}) auf {:?}",
                choice.risk.tag(),
                choice.decision.tag(),
                choice.node.label
            );
            continue;
        }

        // ---- 4. Handeln
        //
        // `front_before` steht vor der Handlung, nicht danach: der Fokus vor
        // dem Druck ist die Vergleichsgroesse der Nachbedingung.
        let front_before = rustdive_mac::ax::frontmost_pid();
        let mut ende = Ende::Gruen;
        if !no_act {
            let t_act = Instant::now();
            match handle.press(choice.node.id) {
                Ok(o) => {
                    act.push(t_act.elapsed().as_secs_f64() * 1000.0);
                    if !o.performed {
                        ende = Ende::Abgelehnt;
                    }
                }
                Err(e) => {
                    // Nicht abbrechen: ein abgelehnter Druck ist ein Datum,
                    // und ein Messlauf, der beim ersten Fehler aussteigt,
                    // verschweigt genau die Faelle, wegen derer man misst.
                    act.push(t_act.elapsed().as_secs_f64() * 1000.0);
                    eprintln!("  {i:>2}. Aktion fehlgeschlagen: {e}");
                    ende = Ende::Abgelehnt;
                }
            }
        }

        // ---- 5. Nachbedingung
        //
        // Sie laeuft auch in der Kontrolle und auch nach einem abgelehnten
        // Druck. Genau darum geht es: was meldet dasselbe Urteil, wenn nichts
        // geschehen ist?
        let t_check = Instant::now();
        let verdict = match postcondition::check(
            &handle,
            &snap,
            choice.node.id,
            front_before,
            settle_ms,
            None,
        ) {
            Ok(v) => v,
            Err(e) => {
                check.push(t_check.elapsed().as_secs_f64() * 1000.0);
                aus.zaehle(Ende::Timeout);
                gesamt.push(t_all.elapsed().as_secs_f64() * 1000.0);
                println!("  {i:>2}. Nachbedingung nicht messbar: {e}");
                continue;
            }
        };
        check.push(t_check.elapsed().as_secs_f64() * 1000.0);

        let gruen = verdict.ok();
        if gruen && ende == Ende::Abgelehnt {
            abgelehnt_gruen += 1;
        }
        if !gruen && ende == Ende::Gruen {
            ende = Ende::Timeout;
        }
        aus.zaehle(ende);

        let total_ms = t_all.elapsed().as_secs_f64() * 1000.0;
        gesamt.push(total_ms);
        if gruen {
            gesamt_gruen.push(total_ms);
        }

        // Nur was auffaellt, bekommt eine Zeile. Eine Stichprobe, die jeden
        // Erfolg ausdruckt, verdeckt den einen Ausreisser, auf den es ankommt.
        if !gruen {
            println!(
                "  {i:>2}. rot — Intent {} · Zielknoten {} · Fokus {} · {:.0} ms Lesen in {} Zugriff(en)",
                if verdict.intent_changed {
                    "geaendert"
                } else {
                    "gleich"
                },
                if verdict.node_gone { "weg" } else { "noch da" },
                if verdict.focus_changed {
                    "gewechselt"
                } else {
                    "gleich"
                },
                verdict.read_ms,
                verdict.attempts
            );
        }
    }

    // ---- Bericht
    println!();
    println!(
        "{:<14} {:>4} {:>9} {:>9} {:>9} {:>9} {:>9}",
        "Stufe", "n", "Median", "p50", "p90", "p95", "max"
    );
    let stufen: [(&str, &Vec<f64>); 7] = [
        ("Sehen", &see),
        ("Ranken", &rank),
        ("Entscheiden", &decide),
        ("Aktion", &act),
        ("Nachbedingung", &check),
        ("Gesamt", &gesamt),
        ("Gesamt gruen", &gesamt_gruen),
    ];
    for (name, v) in stufen {
        if let Some(s) = Stats::of(v.clone()) {
            zeile(name, &s);
        }
    }
    println!("  alle Zahlen in ms · Perzentile: sortierter Index, wie `latency`");
    if act.is_empty() {
        println!("  ohne Aktion: es gibt keine Stufe \"Aktion\" — das ist der Punkt");
    } else {
        println!("  \"Aktion\" ist `press`: Knoten im Baum suchen und druecken. Die");
        println!("  Suche steckt darin, weil `run` sie an derselben Stelle bezahlt.");
    }

    println!();
    println!(
        "Ausgaenge  gruen {} · Timeout {} · Gate {} · kein Ziel {} · nicht angenommen {}",
        aus.gruen, aus.timeout, aus.gate, aus.kein_ziel, aus.abgelehnt
    );
    if no_act {
        println!(
            "Kontrolle   {} von {} ohne Handlung gruen — erwartet sind 0",
            aus.gruen,
            aus.summe()
        );
    }

    // ---- Die Zeile zum Zitieren
    let n = aus.summe();
    let hash = start
        .as_ref()
        .map(|s| aufgaben_hash(&app_id, goal, s))
        .unwrap_or_else(|| "—".to_string());
    let (med, p95) = match Stats::of(gesamt.clone()) {
        Some(s) => (s.median, s.p95),
        None => (0.0, 0.0),
    };
    println!();
    println!(
        "Zitat      n={n} · Median {med:.1} ms · p95 {p95:.1} ms · gruen {}/{} ({:.1}%) · \
         Timeout {}/{} ({:.1}%) · Aufgabe {hash}",
        aus.gruen,
        n,
        anteil(aus.gruen, n),
        aus.timeout,
        n,
        anteil(aus.timeout, n)
    );

    // ---- Was die Zahl traegt, und was nicht
    println!();
    println!("Die Zahl gilt fuer diesen Rechner, diesen Baum und diesen Augenblick.");
    println!("Sie traegt keinen Vergleich mit einem anderen Programm: dafuer muesste");
    println!("dasselbe Ziel auf demselben Schirm von beiden gemessen werden.");

    if unvollstaendig > 0 {
        println!();
        println!("!! {unvollstaendig} von {n} Baeumen waren unvollstaendig. Ein Hash ueber");
        println!("   eine halbe Oberflaeche meldet gruen, ohne sie gesehen zu haben.");
    }

    // ---- Das Urteil, in beide Richtungen
    if messung_kaputt(if no_act { aus.gruen } else { 0 }, abgelehnt_gruen) {
        println!();
        println!("!! KONTROLLE GRUEN — DIE MESSUNG IST KAPUTT, NICHT DAS SYSTEM.");
        if no_act {
            println!(
                "   {} von {n} Laeufen ohne Handlung meldeten \"gewirkt\".",
                aus.gruen
            );
        }
        if abgelehnt_gruen > 0 {
            println!(
                "   {abgelehnt_gruen} Laeufe meldeten \"gewirkt\", nachdem der Druck \
                 abgelehnt wurde."
            );
        }
        println!("   Damit ist jedes Gruen dieses Laufs wertlos: das Signal entsteht");
        println!("   ohne Handlung. Erst die Nachbedingung reparieren, dann messen.");
        return false;
    }

    // Ein Urteil ueber die Kontrolle setzt voraus, dass die Kontrolle
    // ueberhaupt bis zur Nachbedingung kam. Sonst waere "haelt" die Aussage
    // ueber einen Lauf, der nichts geprueft hat.
    if aus.gruen == 0 && aus.timeout == 0 {
        println!();
        println!("Nichts gemessen: kein Lauf kam bis zur Nachbedingung.");
        if aus.gate > 0 {
            println!(
                "Das Gate hat {} Laeufe angehalten — das ist ein Befund ueber",
                aus.gate
            );
            println!("das Gate, nicht ueber die Latenz.");
        }
        if aus.kein_ziel > 0 {
            println!(
                "{} Laeufe fanden kein Ziel — das ist ein Befund ueber den",
                aus.kein_ziel
            );
            println!("Ranker, nicht ueber die Latenz.");
        }
        return false;
    }

    if no_act {
        println!();
        println!("Kontrolle haelt: {wieviele} ohne Handlung, kein falsches Gruen.");
        println!("Erst damit ist ein handelnder Lauf eine Messung und kein Zufall.");
        return true;
    }

    true
}

#[cfg(test)]
mod tests {
    use super::{Ausgaenge, Ende, Stats, anteil, messung_kaputt};

    /// Der Grund, warum beide Spalten dastehen: bei gerader Anzahl ist der
    /// Median ein Mittel und p50 ein Index. Wer nur eine Zahl druckt, hat
    /// stillschweigend eine Definition gewaehlt.
    #[test]
    fn median_und_p50_sind_bei_gerader_zahl_verschieden() {
        let s = Stats::of(vec![1.0, 2.0, 3.0, 4.0]).expect("vier Werte");
        assert_eq!(s.n, 4);
        assert_eq!(s.median, 2.5);
        assert_eq!(s.p50, 3.0);
    }

    #[test]
    fn bei_ungerader_zahl_fallen_sie_zusammen() {
        let s = Stats::of(vec![4.0, 1.0, 3.0, 2.0, 5.0]).expect("fuenf Werte");
        assert_eq!(s.median, 3.0);
        assert_eq!(s.p50, 3.0);
        assert_eq!(s.max, 5.0);
    }

    /// Eine leere Stichprobe ist keine Stichprobe. Sie still als 0.0 zu
    /// melden waere die schlimmste Form von "misst sich selbst schoen".
    #[test]
    fn leere_stichprobe_hat_keine_zahl() {
        assert!(Stats::of(Vec::new()).is_none());
    }

    #[test]
    fn ein_wert_ist_jedes_perzentil() {
        let s = Stats::of(vec![7.0]).expect("ein Wert");
        assert_eq!(s.n, 1);
        assert_eq!(s.median, 7.0);
        assert_eq!(s.p95, 7.0);
        assert_eq!(s.max, 7.0);
    }

    /// Die Kontrolle ist bestanden, wenn nichts gruen wurde — und nur dann.
    #[test]
    fn jedes_gruen_ohne_handlung_macht_die_messung_kaputt() {
        assert!(!messung_kaputt(0, 0));
        assert!(messung_kaputt(1, 0));
        assert!(messung_kaputt(0, 1));
        assert!(messung_kaputt(2, 3));
    }

    /// Timeouts gehoeren in den Nenner. Eine Quote ueber die geglueckten
    /// Laeufe allein ist keine Quote.
    #[test]
    fn ausgaenge_zaehlen_auch_die_ohne_signal() {
        let mut a = Ausgaenge::default();
        a.zaehle(Ende::Gruen);
        a.zaehle(Ende::Timeout);
        a.zaehle(Ende::Gate);
        a.zaehle(Ende::KeinZiel);
        a.zaehle(Ende::Abgelehnt);
        assert_eq!(a.summe(), 5);
        assert_eq!(anteil(a.gruen, a.summe()), 20.0);
    }

    #[test]
    fn quote_ohne_laeufe_ist_null_und_nicht_nan() {
        assert_eq!(anteil(0, 0), 0.0);
    }

    /// Derselbe Aufgabenhash fuer dieselbe Aufgabe, ein anderer fuer ein
    /// anderes Ziel — sonst waere der Hash eine Verzierung.
    #[test]
    fn aufgaben_hash_haengt_am_ziel_und_am_anfangszustand() {
        let h = super::aufgaben_hash;
        let a = [1u8; 32];
        let b = [2u8; 32];
        assert_eq!(
            h("com.apple.TextEdit", "Neu", &a),
            h("com.apple.TextEdit", "Neu", &a)
        );
        assert_ne!(
            h("com.apple.TextEdit", "Neu", &a),
            h("com.apple.TextEdit", "Oeffnen", &a)
        );
        assert_ne!(
            h("com.apple.TextEdit", "Neu", &a),
            h("com.apple.TextEdit", "Neu", &b)
        );
        assert_eq!(h("com.apple.TextEdit", "Neu", &a).len(), 16);
    }
}
