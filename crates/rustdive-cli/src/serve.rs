//! `rustdive serve` — der Dienst hinter dem Werkzeug.
//!
//! Der Grund ist gemessen und war der Ausloeser fuer dieses Modul: eine
//! Momentaufnahme im selben Prozess kostet 5,3 ms (p50), aus einem frisch
//! gestarteten CLI 159,4 ms. Der Unterschied ist nicht der Baum, sondern der
//! Aufbau der Mach-Verbindung zu jeder App — rund 34 ms pro App und Prozess.
//! Ein CLI zahlt das bei jedem Aufruf, ein Dienst einmal.
//!
//! Dasselbe gilt fuer Pfad 2: der Modellaufruf mit 24 Texten kostet 291 ms,
//! derselbe Aufruf mit warmem Cache 0,1 ms.
//!
//! Deshalb: ein Unix-Socket, ein Prozess, ein `AppHandle` je PID, eine
//! gehaltene HTTP-Verbindung, ein Cache im Speicher.
//!
//! Bewusst nicht gebaut: Nebenlaeufigkeit. Der Dienst arbeitet Anfragen
//! nacheinander ab. Ein Agent, der auf einem Rechner auf einen Schirm
//! reagiert, hat keinen Nutzen aus parallelen Zugriffen — aber viel Schaden
//! aus zwei gleichzeitigen Klicks, deren Nachbedingungen sich vermischen.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustdive_core::{Journal, Kind, Platform, SceneSnapshot};
use rustdive_mac::ax::AppHandle;
use serde_json::{Value, json};

use crate::embed::{Embedder, Endpoint};
use crate::plan;

/// Fassung des Dienstprotokolls.
///
/// Erhoehen, wenn eine Op verschwindet, umbenannt wird oder ihren Typ aendert.
/// Ein zusaetzliches Feld erhoeht sie NICHT — das ist additiv und stoert keinen.
///
/// Warum es diese Zahl gibt: der Fehler ist schon zweimal aufgetreten. Nach
/// einem Neubau des Bundles lief noch der alte Dienst, die neue Kommandozeile
/// schickte eine Op, die er nicht kannte, und die Antwort war "unbekannte
/// Operation" — eine Meldung, die nach einem Tippfehler klingt und in
/// Wahrheit nach einem Dienst von gestern.
pub const PROTO: u32 = 1;

/// Alles, was der Dienst beantwortet. Eine Stelle, damit `hello` und der
/// Rueckfall im Match nicht auseinanderlaufen koennen. Sortiert, und ein Test
/// haelt die Sortierung fest.
pub const OPS: &[&str] = &[
    "capture", "hello", "ping", "plan", "press", "resolve", "speech", "trust", "type",
];

/// Wo der Socket liegt.
///
/// In `TMPDIR`, nicht in `/tmp`: auf macOS ist das ein Verzeichnis je Benutzer.
/// Ein fester Pfad in `/tmp` waere von anderen Konten erreichbar, und ein
/// Socket, ueber den sich Klicks ausloesen lassen, gehoert niemandem sonst.
pub fn socket_path() -> PathBuf {
    // TMPDIR ist auf macOS ein Verzeichnis je Benutzer unter /var/folders.
    // Fehlt sie, ist `std::env::temp_dir()` einfach "/tmp" — und dort kann
    // jedes Konto den Socket lesen und, im Fenster zwischen bind und chmod,
    // auch beschreiben. Deshalb in diesem Fall lieber ins eigene
    // Cache-Verzeichnis, das wir selbst mit 0700 anlegen.
    if let Some(dir) = std::env::var_os("TMPDIR") {
        let dir = PathBuf::from(dir);
        if !dir.as_os_str().is_empty() {
            return dir.join("rustdive.sock");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let dir = PathBuf::from(home).join("Library/Caches/rustdive");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700));
        return dir.join("rustdive.sock");
    }
    PathBuf::from("/tmp/rustdive.sock")
}

/// Ein festgehaltener Griff auf eine App, mit dem Nachweis, WELCHE Instanz
/// gemeint ist.
///
/// Der Griff ist der teure Teil: 85 ms fuer einen Baum, den der naechste Druck
/// sonst nochmal liest. Ihn zu halten ist verdient. Ihn an einer pid
/// festzumachen ist es nicht — macOS vergibt Nummern wieder, und dann zeigt der
/// Griff in ein fremdes Programm, mit unseren Rechten. Die Startzeit des
/// Prozesses macht daraus eine Identitaet.
struct Griff {
    handle: AppHandle,
    start: (u64, u64),
    /// Zaehler, wann dieser Griff zuletzt gebraucht wurde. Nur fuer die
    /// Obergrenze unten.
    used: u64,
}

/// Wie viele fremde Programme der Dienst gleichzeitig festhalten darf.
///
/// Ohne Grenze waechst die Karte mit jedem Programm, das je angefragt wurde,
/// und gibt nichts zurueck: jeder Griff haelt einen AX-Verweis je Knoten.
/// Sechzehn deckt jeden Ablauf ab, den ein Mensch in einer Sitzung hat
/// (Dateien, Editor, Browser, Mail, Terminal), und ist klein genug, dass die
/// Karte nicht zur Halde wird.
const MAX_HANDLES: usize = 16;

// Eine Obergrenze von 0 wuerde den Griff bei jedem Aufruf verwerfen und die
// 85 ms wieder einziehen, die er spart; eine sehr grosse waere keine Grenze.
// Als Zusicherung zur Uebersetzungszeit, nicht als Test: ein Testlauf, der
// eine Konstante prueft, prueft den Quelltext von gestern.
const _: () = assert!(MAX_HANDLES >= 4 && MAX_HANDLES <= 64);

/// Der Zustand des Dienstes.
struct State {
    handles: HashMap<i32, Griff>,
    /// Zaehlt Anfragen, damit "zuletzt gebraucht" ohne Uhr messbar ist.
    tick: u64,
    embedder: Option<Embedder>,
    scale: rustdive_core::Scale,
    captures: u64,
    /// Was der Dienst getan hat, als pruefbare Kette.
    journal: Journal,
    journal_path: PathBuf,
    /// "ok" oder "rotated", wenn beim Start eine kaputte Kette beiseitegelegt wurde.
    journal_state: String,
    /// Ergebnis des Warmlaufs von Pfad 2. Leer heisst: er laeuft noch.
    ///
    /// Ein eigener Zustand und kein `Option<Embedder>`, weil die drei Faelle
    /// auseinandergehalten werden muessen: warm, uebersprungen (entferntes
    /// Ziel) und fehlgeschlagen (kein Modell, keine Verbindung). Wer sie
    /// zusammenwirft, sucht beim naechsten kalten Rang an der falschen Stelle.
    warm_state: String,
}

/// Wo das Journal liegt.
///
/// Application Support, nicht Logs: das hier ist kein Protokoll zum
/// Wegwerfen, sondern der Nachweis, was auf dem Schreibtisch passiert ist.
pub fn journal_path() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        let dir = PathBuf::from(home).join("Library/Application Support/rustdive");
        let _ = std::fs::create_dir_all(&dir);
        return dir.join("journal.jsonl");
    }
    std::env::temp_dir().join("rustdive-journal.jsonl")
}

/// Haengt einen Eintrag an die Kette und an die Datei.
///
/// Bewusst nur anhaengen, nicht neu schreiben: eine Datei, die bei jedem
/// Schritt komplett ersetzt wird, ist genau dann halb geschrieben, wenn der
/// Strom ausgeht — und ein halber Eintrag ist ein gebrochener Nachweis.
fn record(state: &mut State, kind: Kind, payload: String) -> Result<(), String> {
    let entry = state
        .journal
        .append(kind, payload)
        .map_err(|b| format!("Kette gebrochen: {b}"))?;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&state.journal_path)
    {
        let line = serde_json::to_string(&entry).map_err(|e| e.to_string())?;
        writeln!(f, "{line}").map_err(|e| format!("Journal nicht schreibbar: {e}"))?;
        Ok(())
    } else {
        Err(format!(
            "Journal {} nicht schreibbar",
            state.journal_path.display()
        ))
    }
}

impl State {
    fn handle(&mut self, pid: i32) -> Result<&AppHandle, String> {
        self.tick += 1;
        let tick = self.tick;

        // Ein Griff auf eine wiederbenutzte pid ist schlimmer als kein Griff:
        // er zeigt auf ein fremdes Programm und traegt unsere Freigabe.
        let veraltet = self
            .handles
            .get(&pid)
            .is_some_and(|g| !rustdive_mac::proc::is_same_instance(pid, g.start));
        if veraltet {
            self.handles.remove(&pid);
        }

        if !self.handles.contains_key(&pid) {
            // Erst die Instanz, dann der Griff. Wer den Griff zuerst holt und
            // die Startzeit danach, haelt im Fehlerfall das Falsche.
            let start = rustdive_mac::proc::start_time(pid)
                .ok_or_else(|| format!("Prozess {pid} laeuft nicht"))?;
            let handle = AppHandle::attach(pid, self.scale).map_err(|e| e.to_string())?;
            self.handles.insert(
                pid,
                Griff {
                    handle,
                    start,
                    used: tick,
                },
            );
            self.evict();
        }

        let g = self.handles.get_mut(&pid).expect("gerade eingefuegt");
        g.used = tick;
        Ok(&g.handle)
    }

    /// Tote Griffe raus, Obergrenze halten.
    fn evict(&mut self) {
        self.handles
            .retain(|pid, g| rustdive_mac::proc::is_same_instance(*pid, g.start));
        while self.handles.len() > MAX_HANDLES {
            let Some((&alt, _)) = self.handles.iter().min_by_key(|(_, g)| g.used) else {
                break;
            };
            self.handles.remove(&alt);
        }
    }

    fn embedder(&mut self) -> Result<&mut Embedder, String> {
        if self.embedder.is_none() {
            let ep = Endpoint::from_env();
            self.embedder = Some(Embedder::connect(ep).map_err(|e| e.to_string())?);
        }
        Ok(self.embedder.as_mut().expect("gerade gesetzt"))
    }
}

/// Startet den Dienst und kehrt nicht zurueck, solange er laeuft.
pub fn serve() -> bool {
    let path = socket_path();

    // Ein liegengebliebener Socket von einem abgestuerzten Dienst sieht wie
    // ein laufender aus. Deshalb: erst verbinden. Klappt das, laeuft schon
    // einer, und wir starten keinen zweiten.
    if UnixStream::connect(&path).is_ok() {
        eprintln!("Es laeuft bereits ein Dienst auf {}", path.display());
        return false;
    }
    let _ = std::fs::remove_file(&path);

    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Socket {} nicht anlegbar: {e}", path.display());
            return false;
        }
    };

    // Nur der eigene Benutzer darf klicken lassen. Schlaegt das fehl, wird
    // der Dienst nicht gestartet: ein Socket, der Anfragen zum Druecken
    // annimmt und dessen Rechte niemandem aufgefallen sind, ist schlimmer
    // als ein Dienst, der nicht laeuft.
    if let Err(e) =
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
    {
        eprintln!("Rechte auf {} nicht setzbar: {e}", path.display());
        eprintln!("Der Dienst startet nicht, weil sonst jeder den Socket nutzen koennte.");
        let _ = std::fs::remove_file(&path);
        return false;
    }

    let display = rustdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    println!("rustdive {} laeuft", env!("CARGO_PKG_VERSION"));
    println!("Socket   {}", path.display());
    println!("Beenden  Strg-C oder: rm {}", path.display());
    println!();

    // Die Kette darf nicht still kaputtgehen.
    //
    // Vorher: war die Datei gebrochen, wurde sie samt kaputten Eintraegen
    // geladen, `append` verweigerte danach jeden Eintrag, `record` schluckte
    // den Fehler — und der Dienst handelte weiter, ohne einen einzigen
    // Beweis. War die Datei gar nicht lesbar, wurde bei seq 0 neu begonnen
    // und an die alte Datei angehaengt, womit sie dauerhaft gebrochen war.
    // Ein Nachweis, der bei Stoerung einfach aufhoert, ist keiner.
    let journal_path = journal_path();
    let loaded = std::fs::read_to_string(&journal_path).ok();
    let mut journal = Journal::new();
    let mut journal_state = "ok".to_string();

    if let Some(text) = loaded {
        match Journal::from_jsonl(&text) {
            Ok(j) if j.verify().is_ok() => journal = j,
            other => {
                // Nicht weiterverwenden, sondern beiseitelegen. Eine alte
                // Kette bleibt als Beweis erhalten, eine neue beginnt sauber.
                let aside = journal_path.with_extension(format!(
                    "broken-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0)
                ));
                let _ = std::fs::rename(&journal_path, &aside);
                let reason = match other {
                    Ok(j) => match j.verify() {
                        Err(b) => b.to_string(),
                        Ok(()) => "unbekannt".into(),
                    },
                    Err(e) => e,
                };
                eprintln!("WARNUNG  Das Journal war nicht in Ordnung: {reason}");
                eprintln!("         Beiseitegelegt als {}", aside.display());
                eprintln!("         Eine neue Kette beginnt leer. Die alte bleibt lesbar.");
                journal_state = "rotated".to_string();
            }
        }
    }

    let state = Arc::new(Mutex::new(State {
        handles: HashMap::new(),
        tick: 0,
        embedder: None,
        scale,
        captures: 0,
        journal,
        journal_path,
        journal_state,
        warm_state: String::new(),
    }));

    // Pfad 2 vorwaermen, aber nicht im Startpfad.
    //
    // Der Dienst laeuft ohnehin, also ist er der richtige Ort dafuer. Er darf
    // nur nicht darauf warten: der kalte Aufruf kostet gemessen 618,6 ms mehr
    // als der warme Nachfolger, und ein Dienst, der eine halbe Sekunde keine
    // Verbindung annimmt, ist fuer den Aufrufer dasselbe wie kein Dienst.
    {
        let shared = Arc::clone(&state);
        std::thread::spawn(move || warm_embedder(shared));
    }

    // Eine Verbindung je Thread, der Zustand hinter einem Mutex.
    //
    // Vorher nahm der Dienst Verbindungen nacheinander an und las bis zum
    // Zeilenende mit 120 s Zeitlimit. Ein Client, der sich verbindet und
    // nichts schickt, legte damit den ganzen Dienst zwei Minuten still —
    // `rustdive status` haette "keine Antwort" gemeldet, obwohl nichts kaputt
    // war. Die Arbeit selbst bleibt serialisiert: zwei gleichzeitige Klicks,
    // deren Nachbedingungen sich vermischen, waeren schlimmer als Warten.
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                let shared = Arc::clone(&state);
                std::thread::spawn(move || {
                    if let Err(e) = handle_connection(stream, shared) {
                        eprintln!("Anfrage fehlgeschlagen: {e}");
                    }
                });
            }
            Err(e) => eprintln!("Verbindung nicht angenommen: {e}"),
        }
    }

    let _ = std::fs::remove_file(&path);
    true
}

/// Waermt Pfad 2 im Hintergrund und macht das Ergebnis sichtbar.
///
/// Drei Regeln, alle drei aus dem Abnahmelauf:
///
/// - nicht blockieren: eigener Thread, der Dienst nimmt weiter an.
/// - kein Netz: nur ein Endpunkt auf diesem Rechner wird gewaermt.
/// - kein stiller Fehlschlag: das Ergebnis steht in `status`, ein Fehler
///   zusaetzlich auf stderr. Der Dienst laeuft weiter, ohne vorgewaermten
///   Pfad 2 — aber niemand muss raten, warum das erste Ziel 800 ms kostet.
///
/// Was der Warmlauf nicht kann: Ollama entlaedt das Modell nach seiner
/// eigenen Frist wieder. Das hier deckt den Start des Dienstes ab, nicht
/// eine Stunde Leerlauf. Wer das schliessen will, muss eine Frist setzen und
/// damit Speicher halten — eine Entscheidung, die nicht hier faellt.
fn warm_embedder(state: Arc<Mutex<State>>) {
    let endpoint = Endpoint::from_env();

    let outcome = if !endpoint.is_local() {
        format!(
            "uebersprungen: {} liegt nicht auf diesem Rechner",
            endpoint.label()
        )
    } else {
        let started = std::time::Instant::now();
        let ms = |t: &std::time::Instant| t.elapsed().as_secs_f64() * 1000.0;
        match Embedder::connect(endpoint) {
            Ok(mut embedder) => match embedder.warm() {
                Ok(dim) => format!("warm · {dim} Dimensionen · {:.0} ms", ms(&started)),
                Err(e) => format!("fehlgeschlagen: {e}"),
            },
            Err(e) => format!("fehlgeschlagen: {e}"),
        }
    };

    if outcome.starts_with("fehlgeschlagen") {
        eprintln!("WARNUNG  Pfad 2 nicht vorgewaermt: {outcome}");
        eprintln!("         Das erste Ziel wird kalt gerankt. Der Dienst laeuft.");
    }

    if let Ok(mut s) = state.lock() {
        s.warm_state = outcome;
    }
}

fn handle_connection(stream: UnixStream, state: Arc<Mutex<State>>) -> Result<(), String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(120)))
        .map_err(|e| e.to_string())?;

    let mut writer = stream.try_clone().map_err(|e| e.to_string())?;
    let reader = BufReader::new(stream);

    for line in reader.lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }

        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(req) => {
                // Eine Panik in einer Anfrage darf den Dienst nicht mitnehmen:
                // sonst sind Cache, AppHandles und Socket weg, und der Socket
                // bleibt als Leiche liegen, weil das Aufraeumen am Ende von
                // `serve()` beim Unwind nicht mehr laeuft.
                let mut guard = match state.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    dispatch(&req, &mut guard)
                })) {
                    Ok(v) => v,
                    Err(_) => json!({
                        "ok": false,
                        "error": "interner Fehler in dieser Anfrage — der Dienst laeuft weiter",
                    }),
                }
            }
            Err(e) => json!({"ok": false, "error": format!("kein JSON: {e}")}),
        };

        let mut text = reply.to_string();
        text.push('\n');
        writer
            .write_all(text.as_bytes())
            .map_err(|e| format!("Antwort nicht schreibbar: {e}"))?;
        writer.flush().map_err(|e| e.to_string())?;
    }

    Ok(())
}

/// Risiko eines Knotens im Kontext seines Baums.
fn fastdive_risk(nodes: &[rustdive_core::Node], n: &rustdive_core::Node) -> &'static str {
    let context = rustdive_core::tree_context(nodes);
    rustdive_core::classify(&rustdive_core::risk_input(n, context)).tag()
}

/// Das umgebende App-Bundle, falls es eins gibt.
///
/// Die Unterscheidung ist nicht kosmetisch. Ein Prozess in einem Bundle hat
/// eine Identitaet, die das System kennt: er erscheint in den
/// Systemeinstellungen, er kann Freigaben halten, und die Nutzungs-
/// beschreibungen aus seiner Info.plist gelten. Ein loses Programm hat davon
/// nichts — es erbt, was das Terminal hat, und verliert es, sobald es anders
/// gestartet wird.
pub fn bundle_root(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    exe.ancestors()
        .find(|a| a.extension().and_then(|e| e.to_str()) == Some("app"))
        .map(|a| a.to_path_buf())
}

fn dispatch(req: &Value, state: &mut State) -> Value {
    let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");

    match op {
        "hello" => {
            // Die einzige Op, die nichts tut ausser sich zu erklaeren. Sie
            // dient der Frage "welcher Dienst antwortet mir hier eigentlich",
            // und sie ist billig genug, um sie in `doctor` zu stellen.
            json!({
                "ok": true,
                "proto": PROTO,
                "ops": OPS,
                "version": env!("CARGO_PKG_VERSION"),
                "pid": std::process::id(),
                "socket": socket_path().display().to_string(),
            })
        }

        "ping" => {
            let (hits, misses) = state
                .embedder
                .as_ref()
                .map(|e| e.cache_stats())
                .unwrap_or((0, 0));
            json!({
                "ok": true,
                "version": env!("CARGO_PKG_VERSION"),
                "captures": state.captures,
                "apps": state.handles.len(),
                "cache": {"hits": hits, "misses": misses},
                "model": state.embedder.as_ref().map(|e| e.endpoint.label()),
                "warm": &state.warm_state,
            })
        }

        // Der Freigabestand, den *dieser* Prozess hat — nicht der des Aufrufers.
        //
        // Das ist der ganze Grund fuer diesen Zweig. `rustdive doctor` aus dem
        // Terminal heraus meldet die Freigabe des Terminals, denn die haengt an
        // der Signatur des aufrufenden Programms. Fuer den Dienst gilt das
        // nicht: er ist ein eigenes Programm mit eigener Signatur und eigener
        // Freigabe. Wer beim Nutzer nachsieht, muss ihn fragen, nicht sich.
        "trust" => {
            let prompt = req.get("prompt").and_then(|v| v.as_bool()).unwrap_or(false);
            let status = rustdive_mac::tcc_status();
            let accessibility = if prompt {
                rustdive_mac::request_accessibility()
            } else {
                status.accessibility
            };
            // Beide Dialoge, nicht nur einer. Der Nutzer soll einmal klicken
            // und nicht dreimal hintereinander gefragt werden.
            let screen_recording = if prompt && !status.screen_recording {
                rustdive_mac::request_screen_capture()
            } else {
                status.screen_recording
            };
            let exe = std::env::current_exe().ok();
            json!({
                "ok": true,
                "accessibility": accessibility,
                "screen_recording": screen_recording,
                "pid": std::process::id(),
                "path": exe.as_ref().map(|p| p.display().to_string()),
                "bundle": exe.as_deref().and_then(bundle_root).map(|b| b.display().to_string()),
            })
        }

        // Sprache laeuft ueber den Dienst und nicht ueber den Aufrufer.
        //
        // Nicht aus Ordnungsliebe: ein Programm, das aus einer Shell heraus
        // gestartet wird, haftet unter dem Terminal. TCC fragt dann das
        // Terminal nach einer Spracherkennungs-Freigabe, und das Terminal hat
        // keine Nutzungsbeschreibung dafuer — also beendet macOS den Prozess,
        // mit Signal 6 und ohne Dialog. Der Dienst dagegen wurde ueber
        // LaunchServices gestartet, ist RustDive.app, und seine Info.plist
        // nennt beide Gruende. Nur von hier aus funktioniert es.
        "speech" => {
            let file = req.get("file").and_then(|v| v.as_str()).unwrap_or("");
            let locale = req
                .get("locale")
                .and_then(|v| v.as_str())
                .unwrap_or("de-DE");

            let Some(helper) = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("rustdive-speech")))
            else {
                return json!({"ok": false, "error": "eigener Pfad nicht bestimmbar"});
            };
            if !helper.exists() {
                return json!({
                    "ok": false,
                    "error": "rustdive-speech fehlt im Bundle",
                    "path": helper.display().to_string()
                });
            }

            let started = std::time::Instant::now();
            match std::process::Command::new(&helper)
                .arg(file)
                .arg(locale)
                .output()
            {
                Ok(out) => {
                    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    json!({
                        "ok": out.status.success(),
                        "code": out.status.code(),
                        "raw": text,
                        "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                        "stderr": String::from_utf8_lossy(&out.stderr).trim().to_string(),
                    })
                }
                Err(e) => json!({"ok": false, "error": e.to_string()}),
            }
        }

        // Tippen laeuft ueber den Dienst, aus demselben Grund wie Sprache.
        //
        // Ein CGEvent ist eine Eingabe an das System, und das System fragt
        // dafuer nach der Bedienungshilfen-Freigabe — der des *absetzenden*
        // Programms. Ein aus einer Shell gestartetes rustdive setzt das
        // Ereignis ab und hoert nie etwas davon: `CGEventPost` gibt nichts
        // zurueck, das Ereignis landet im Nichts, und der Aufruf meldet
        // Erfolg. Genau das ist beim ersten Versuch passiert. Der Dienst ist
        // RustDive.app mit eigener Signatur und eigener Freigabe; von dort
        // kommt das Ereignis an.
        "type" => {
            if let Some(text) = req.get("text").and_then(|v| v.as_str()) {
                let t0 = std::time::Instant::now();
                let ok = rustdive_mac::input::type_text(text);
                return json!({
                    "ok": ok,
                    "chars": text.chars().count(),
                    "ms": t0.elapsed().as_secs_f64() * 1000.0,
                });
            }
            if let Some(name) = req.get("key").and_then(|v| v.as_str()) {
                let Some(key) = rustdive_mac::input::Key::from_name(name) else {
                    return json!({"ok": false, "error": format!("unbekannte Taste: {name}")});
                };
                let t0 = std::time::Instant::now();
                let ok = rustdive_mac::input::press_key(key);
                return json!({
                    "ok": ok,
                    "key": name,
                    "ms": t0.elapsed().as_secs_f64() * 1000.0,
                });
            }
            json!({"ok": false, "error": "weder text noch key"})
        }

        "capture" => {
            let Some(pid) = req.get("pid").and_then(|v| v.as_i64()).map(|v| v as i32) else {
                return json!({"ok": false, "error": "pid fehlt"});
            };

            let t0 = std::time::Instant::now();
            let tree = match state.handle(pid) {
                Ok(h) => h.capture(),
                Err(e) => return json!({"ok": false, "error": e}),
            };
            let ms = t0.elapsed().as_secs_f64() * 1000.0;

            match tree {
                Ok(t) => {
                    state.captures += 1;
                    let snap = SceneSnapshot::seal_with(
                        Platform::MacOs,
                        rustdive_mac::display_info(),
                        t.nodes.clone(),
                        t.degraded || t.truncated,
                    );
                    json!({
                        "ok": true,
                        "nodes": t.nodes.len(),
                        "targets": t.nodes.iter().filter(|n| n.is_target()).count(),
                        "app": t.app_id,
                        "hash": snap.hash_hex(),
                        "intent": snap.intent_hex(),
                        "degraded": t.degraded || t.truncated,
                        "ms": ms,
                        "walk_ms": t.timings.walk_ms,
                        "windows_ms": t.timings.windows_ms,
                    })
                }
                Err(e) => json!({"ok": false, "error": e.to_string()}),
            }
        }

        "plan" => {
            let Some(pid) = req.get("pid").and_then(|v| v.as_i64()).map(|v| v as i32) else {
                return json!({"ok": false, "error": "pid fehlt"});
            };
            let goal = req.get("goal").and_then(|v| v.as_str()).unwrap_or("");
            let top = req.get("top").and_then(|v| v.as_u64()).unwrap_or(3) as usize;
            // Zwei Arten, Pfad 2 zu wollen:
            //   semantic             = immer (fuer die Anzeige in `ask`)
            //   semantic_if_needed   = nur wenn Pfad 1 nichts findet
            // Der Unterschied ist nicht kosmetisch: Pfad 2 kostet kalt 290 ms,
            // und `run` fragte ihn zuerst immer mit, auch wenn Pfad 1 den
            // Knoten laengst gefunden hatte.
            let semantic_always = req
                .get("semantic")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let semantic_if_needed = req
                .get("semantic_if_needed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let t0 = std::time::Instant::now();
            let nodes = match state
                .handle(pid)
                .and_then(|h| h.capture().map_err(|e| e.to_string()))
            {
                Ok(t) => t.nodes,
                Err(e) => return json!({"ok": false, "error": e}),
            };
            let capture_ms = t0.elapsed().as_secs_f64() * 1000.0;
            state.captures += 1;

            let t1 = std::time::Instant::now();
            let ranked = plan::rank(&nodes, goal);
            let rank_us = t1.elapsed().as_secs_f64() * 1_000_000.0;
            let path1_empty = ranked.is_empty();

            let mut out = json!({
                "ok": true,
                "capture_ms": capture_ms,
                "rank_us": rank_us,
                "path1": ranked.iter().take(top).map(|c| json!({
                    "id": c.node.id.0,
                    "role": c.node.role,
                    "label": c.node.label,
                    "score": c.score,
                    "risk": c.risk.tag(),
                    "reasons": c.reasons,
                })).collect::<Vec<_>>(),
            });

            let semantic = semantic_always || (semantic_if_needed && path1_empty);

            if semantic {
                let t2 = std::time::Instant::now();
                match state.embedder() {
                    Ok(emb) => {
                        let pool = plan::semantic_pool(&nodes, 48);
                        let texts: Vec<String> = pool.iter().map(|p| p.text.clone()).collect();
                        if texts.is_empty() {
                            out["path2"] = json!({"ok": false, "error": "kein Kandidat mit Text"});
                        } else {
                            let pool_len = texts.len();
                            match emb.rank_against(goal, &texts, Default::default()) {
                                Ok(r) => {
                                    let hits: Vec<Value> = r
                                        .ranked
                                        .iter()
                                        .take(top)
                                        .map(|s| {
                                            let n = &nodes[pool[s.index].node_index];
                                            json!({
                                                "id": n.id.0,
                                                "role": n.role,
                                                "label": n.label,
                                                "text": pool[s.index].text,
                                                "score": s.score,
                                                // Ohne Risiko muesste der Client raten,
                                                // und der Trockenlauf eines
                                                // irreversiblen Ziels saehe aus wie
                                                // der eines harmlosen.
                                                "risk": fastdive_risk(&nodes, n),
                                            })
                                        })
                                        .collect();
                                    out["path2"] = json!({
                                        "ok": true,
                                        "hits": hits,
                                        "best": r.confidence.best,
                                        "margin": r.confidence.margin,
                                        "confident": r.confidence.confident,
                                        "dim": r.dim,
                                        "pool": pool_len,
                                        "call_ms": r.call_ms,
                                    });
                                }
                                Err(e) => {
                                    out["path2"] = json!({"ok": false, "error": e.to_string()})
                                }
                            }
                        }
                    }
                    Err(e) => out["path2"] = json!({"ok": false, "error": e}),
                }
                out["semantic_total_ms"] = json!(t2.elapsed().as_secs_f64() * 1000.0);
            }

            out
        }

        // Ein Ziel hinein, ein Knoten heraus — dieselbe Funktion, die `run`
        // und die Kette benutzen. Der Aufrufer bekommt das Ergebnis und nicht
        // die Rangfolge: sonst entschiede er ein zweites Mal, wer gewinnt, und
        // genau das stand vorher in `run_via_daemon`.
        "resolve" => {
            let Some(pid) = req.get("pid").and_then(|v| v.as_i64()).map(|v| v as i32) else {
                return json!({"ok": false, "error": "pid fehlt"});
            };
            let goal = req.get("goal").and_then(|v| v.as_str()).unwrap_or("");

            let t0 = std::time::Instant::now();
            let nodes = match state
                .handle(pid)
                .and_then(|h| h.capture().map_err(|e| e.to_string()))
            {
                Ok(t) => t.nodes,
                Err(e) => return json!({"ok": false, "error": e}),
            };
            let capture_ms = t0.elapsed().as_secs_f64() * 1000.0;
            state.captures += 1;

            let t1 = std::time::Instant::now();
            let resolved = crate::task::resolve(&nodes, goal, true);
            let rank_us = t1.elapsed().as_secs_f64() * 1_000_000.0;

            match resolved {
                Ok(c) => json!({
                    "ok": true,
                    "capture_ms": capture_ms,
                    "rank_us": rank_us,
                    "target": {
                        "id": c.node.id.0,
                        "role": c.node.role_short(),
                        "label": c.node.label,
                        "source": c.source(),
                        "risk": c.risk.tag(),
                        "decision": c.decision.tag(),
                    },
                }),
                Err(miss) => json!({
                    "ok": true,
                    "capture_ms": capture_ms,
                    "rank_us": rank_us,
                    "target": null,
                    "miss": miss_json(&miss),
                }),
            }
        }

        "press" => {
            let Some(pid) = req.get("pid").and_then(|v| v.as_i64()).map(|v| v as i32) else {
                return json!({"ok": false, "error": "pid fehlt"});
            };
            let Some(id) = req.get("id").and_then(|v| v.as_u64()) else {
                return json!({"ok": false, "error": "id fehlt"});
            };

            // Das Gate gehoert in den Dienst, nicht nur in den Client.
            //
            // Diese Pruefung fehlte zuerst, und das war ein echtes Loch:
            // `rustdive press` verweigert ohne --confirm und fragt das Gate,
            // der Socket kannte aber beides nicht. Wer den Socket erreichte,
            // konnte jeden Knoten druecken — auch "Alle loeschen". Eine
            // Sicherheitsentscheidung, die nur im Aufrufer steht, ist keine.
            if req.get("confirm").and_then(|v| v.as_bool()) != Some(true) {
                return json!({
                    "ok": false,
                    "error": "press braucht \"confirm\": true — ohne Bestaetigung wird nichts gedrueckt",
                });
            }

            // Nachbedingung: der Dienst nimmt den Hash vorher und nachher
            // selbst ab. Das ist der einzige Weg, "hat gewirkt" zu belegen,
            // ohne dass der Aufrufer dem Aufrufer glaubt.
            let before = match state
                .handle(pid)
                .and_then(|h| h.capture().map_err(|e| e.to_string()))
            {
                Ok(t) => t,
                Err(e) => return json!({"ok": false, "error": e}),
            };

            // Ohne den Knoten im Baum gibt es nichts zu klassifizieren. Dann
            // wird auch nicht gedrueckt: eine ID, die niemand mehr sieht,
            // koennte inzwischen auf etwas anderes zeigen.
            let Some(node) = before.nodes.iter().find(|n| n.id.0 == id) else {
                return json!({
                    "ok": false,
                    "error": "Knoten nicht im aktuellen Baum — nichts gedrueckt",
                });
            };

            // Eine Klassifikation fuer alle: wer einen Knoten druecken will,
            // fragt `task::assess`. Vorher stand dieselbe Zeile hier, in `run`
            // und in der Kette — drei Stellen, die sich einig sein mussten.
            let (risk, decision) = crate::task::assess(node, &before.nodes);
            if !node.enabled {
                return json!({
                    "ok": false,
                    "performed": false,
                    "error": "Knoten ist deaktiviert — AXPress waere ein stiller No-Op",
                });
            }

            // Zwei Fenster derselben App mit gleichem Titel ergeben gleiche
            // Node-IDs. `find` naehme dann das erste Vorkommen, nicht
            // unbedingt das, was der Ranker gesehen hat.
            let matches = before.nodes.iter().filter(|n| n.id.0 == id).count();
            if matches > 1 {
                return json!({
                    "ok": false,
                    "performed": false,
                    "matches": matches,
                    "error": format!(
                        "{matches} Knoten tragen diese ID (gleichnamige Fenster) — \
                         ich druecke keinen davon"
                    ),
                });
            }

            // `Preview` und `Ask` halten beide an. `Ask` ist die Frage an den
            // Menschen, wenn die Heuristik den Knoten nicht versteht; sie ueber
            // `"confirm": true` zu beantworten waere derselbe Freibrief wie
            // `--confirm` auf der Kommandozeile.
            if decision == rustdive_core::Decision::Preview
                || decision == rustdive_core::Decision::Ask
            {
                let frage = decision == rustdive_core::Decision::Ask;
                return json!({
                    "ok": false,
                    "risk": risk.tag(),
                    "asked": frage,
                    "error": if frage {
                        format!(
                            "Gate: {} ist unbekannt — ich frage statt zu raten",
                            risk.tag()
                        )
                    } else {
                        format!(
                            "Gate: {} ist nicht spekulationsfaehig — nichts gedrueckt",
                            risk.tag()
                        )
                    },
                });
            }
            let snap_before = SceneSnapshot::seal_with(
                Platform::MacOs,
                rustdive_mac::display_info(),
                before.nodes.clone(),
                before.degraded || before.truncated,
            );

            let front_before = rustdive_mac::ax::frontmost_pid();

            // Derselbe Griff wie in `run`: der Baum wurde fuer diese Anfrage
            // gelesen, das Element liegt darin. Ihn hier noch einmal zu
            // suchen waere der zweite Walk.
            let Some(element) = state
                .handle(pid)
                .ok()
                .and_then(|h| h.element(rustdive_core::NodeId(id)))
            else {
                return json!({"ok": false, "error": "Element nicht mehr im Baum — nichts gedrueckt"});
            };

            let t0 = std::time::Instant::now();
            let outcome = match state.handle(pid).and_then(|h| {
                h.press_resolved(&before.nodes, node, &element)
                    .map_err(|e| e.to_string())
            }) {
                Ok(o) => o,
                Err(e) => return json!({"ok": false, "error": e}),
            };
            let act_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let settle = req
                .get("settle_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(180)
                .min(3000);

            // Dieselbe Nachbedingung wie im direkten Weg — eine Definition,
            // zwei Aufrufer. Vorher stand sie hier ein zweites Mal, und der
            // Kommentar darunter warnte schon davor, dass derselbe Klick auf
            // beiden Wegen verschieden ausfallen kann. Eine Nachbedingung, die
            // vom Aufrufpfad abhaengt, ist keine.
            let verdict = {
                let handle = match state.handle(pid) {
                    Ok(h) => h,
                    Err(e) => {
                        return json!({
                            "ok": false, "error": e, "performed": outcome.performed
                        });
                    }
                };
                // Ohne Erwartung: der Dienst bekommt eine freie Ziel-ID und
                // keinen Zielzustand. Welcher Zustand haette eintreten
                // muessen, weiss nur ein Plan — und den gibt es hier nicht.
                match crate::postcondition::check(
                    handle,
                    &snap_before,
                    rustdive_core::NodeId(id),
                    front_before,
                    settle,
                    None,
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        return json!({
                            "ok": false, "error": e, "performed": outcome.performed
                        });
                    }
                }
            };

            let intent_changed = verdict.intent_changed;
            let exact_changed = verdict.exact_changed;
            let node_gone = verdict.node_gone;
            let focus_changed = verdict.focus_changed;
            let changed = verdict.ok();

            // Der Nachweis: was gesehen, was gedrueckt, was danach gemessen.
            // Drei Eintraege, weil drei verschiedene Aussagen — eine
            // zusammengefasste Zeile liesse sich nicht mehr auseinandernehmen.
            let mut journal_problem: Option<String> = None;
            // Ein Fehler wird gemerkt, ein Erfolg nicht.
            //
            // Vorher stand hier `Some(r.err().unwrap_or_default())`: bei einem
            // Erfolg ist `err()` None, `unwrap_or_default()` daraus wird der
            // leere String, und der erste gelungene Eintrag meldete damit
            // "Journal: fehlt:" mit leerem Grund. Der Nachweis war da und
            // wurde als fehlend angezeigt — der schlimmste Fall fuer ein
            // Journal, weil man ihm danach nicht mehr glaubt.
            let mut merke = |r: Result<(), String>| {
                if journal_problem.is_none() {
                    if let Err(e) = r {
                        journal_problem = Some(e);
                    }
                }
            };
            merke(record(
                state,
                Kind::Capture,
                format!(
                    "pid={pid} knoten={} hash={} intent={}",
                    before.nodes.len(),
                    snap_before.hash_hex(),
                    snap_before.intent_hex()
                ),
            ));
            merke(record(
                state,
                Kind::Act,
                format!(
                    "pid={pid} id={id} aktion={} gesendet={}",
                    outcome.action, outcome.performed
                ),
            ));
            merke(record(
                state,
                Kind::Verify,
                format!(
                    "pid={pid} intent={intent_changed} exakt={exact_changed} weg={node_gone} gruen={changed} zugriffe={} lesen={:.1}ms",
                    verdict.attempts, verdict.read_ms
                ),
            ));
            let head = state.journal.head();
            json!({
                "ok": outcome.performed && changed,
                "performed": outcome.performed,
                "action": outcome.action,
                "act_ms": act_ms,
                "intent_changed": intent_changed,
                "exact_changed": exact_changed,
                "node_gone": node_gone,
                "focus_changed": focus_changed,
                "verify_attempts": verdict.attempts,
                "verify_read_ms": verdict.read_ms,
                "verify_waited_ms": verdict.waited_ms,
                "green": outcome.performed && changed,
                "journal_head": head,
                "journal": match &journal_problem {
                    None => state.journal_state.clone(),
                    Some(e) => format!("fehlt: {e}"),
                },
            })
        }

        other => json!({
            "ok": false,
            "error": format!("unbekannte Operation: {other}"),
            // Der Fehler traegt die Antwort auf die Frage, die man sich danach
            // stellt: welcher Dienst laeuft hier, und was kann er? Vorher stand
            // hier nur der Name der Op — das klingt nach einem Tippfehler und
            // war in Wahrheit ein Dienst von gestern.
            "err": "unknown_op",
            "op": other,
            "proto": PROTO,
            "ops": OPS,
            "pid": std::process::id(),
        }),
    }
}

/// Warum kein Knoten gewaehlt wurde, als Daten.
///
/// Nicht als fertiger Satz: den Satz baut der Aufrufer, und `run` sagt
/// dieselbe Sache anders als `run_via_daemon`. Geteilt ist die Entscheidung.
fn miss_json(miss: &crate::task::Miss) -> Value {
    use crate::task::Miss;

    match miss {
        Miss::NotAsked => json!({"kind": "not_asked"}),
        Miss::Nothing => json!({"kind": "nothing"}),
        Miss::Unavailable(e) => json!({"kind": "unavailable", "error": e}),
        Miss::Insecure {
            best,
            score,
            margin,
            hits,
        } => json!({
            "kind": "insecure",
            "best": best,
            "score": score,
            "margin": margin,
            "hits": hits
                .iter()
                .map(|(label, score)| json!({"label": label, "score": score}))
                .collect::<Vec<_>>(),
        }),
    }
}

/// Der Grund in der Formulierung, die `run` ueber den Dienst zeigt.
fn miss_note(miss: &Value) -> String {
    match miss.get("kind").and_then(|v| v.as_str()).unwrap_or("") {
        "insecure" => {
            let namen: Vec<String> = miss["hits"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|h| {
                            format!(
                                "{}={:.3}",
                                h["label"].as_str().unwrap_or(""),
                                h["score"].as_f64().unwrap_or(0.0)
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            format!(
                "Pfad 2 war unsicher: Abstand {:.3} — ich handle nicht. Kandidaten: {}",
                miss["margin"].as_f64().unwrap_or(0.0),
                namen.join(", ")
            )
        }
        "unavailable" => format!(
            "Pfad 2 nicht verfuegbar: {}",
            miss["error"].as_str().unwrap_or("unbekannt")
        ),
        "nothing" => "Pfad 2 lieferte keinen Kandidaten.".to_string(),
        _ => "Pfad 2 wurde nicht befragt.".to_string(),
    }
}

// ------------------------------------------------------------------ Client

/// Eine Anfrage an den Dienst, oder `None`, wenn keiner laeuft.
pub fn request(req: &Value) -> Option<Value> {
    let path = socket_path();
    let mut stream = UnixStream::connect(&path).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(120)))
        .ok()?;

    let mut text = req.to_string();
    text.push('\n');
    stream.write_all(text.as_bytes()).ok()?;
    stream.flush().ok()?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}

/// Laeuft ein Dienst?
pub fn status() -> Option<Value> {
    request(&json!({"op": "ping"}))
}

/// Tippen ueber den Dienst.
pub fn type_text(text: &str) -> Option<Value> {
    request(&json!({"op": "type", "text": text}))
}

/// Eine Taste ueber den Dienst.
pub fn press_key(name: &str) -> Option<Value> {
    request(&json!({"op": "type", "key": name}))
}

/// Spracherkennung ueber den Dienst.
pub fn speech(file: &str, locale: &str) -> Option<Value> {
    request(&json!({"op": "speech", "file": file, "locale": locale}))
}

/// `rustdive speech` — eine Audiodatei lokal in Text, mit Zeit.
pub fn speech_cmd(file: &str, locale: &str) -> bool {
    match speech(file, locale) {
        Some(v) => {
            let ok = v.get("ok").and_then(Value::as_bool).unwrap_or(false);
            if let Some(raw) = v.get("raw").and_then(Value::as_str) {
                println!("{raw}");
            }
            if let Some(err) = v.get("stderr").and_then(Value::as_str) {
                if !err.is_empty() {
                    eprintln!("{err}");
                }
            }
            ok
        }
        None => {
            eprintln!("Kein Dienst erreichbar.");
            eprintln!("Sprache geht nur ueber den Dienst — er ist das Programm mit");
            eprintln!("der Identitaet, die macOS fuer Mikrofon und Erkennung fragt.");
            eprintln!("    open -a RustDive.app");
            false
        }
    }
}

/// Der Freigabestand des Dienstes, nicht der eigene.
pub fn trust(prompt: bool) -> Option<Value> {
    request(&json!({"op": "trust", "prompt": prompt}))
}

/// `rustdive trust` — was der Dienst darf, und was ihm fehlt.
///
/// Der Befehl heisst `trust` und nicht `permissions`, weil die Frage nicht
/// lautet, welche Rechte es gibt, sondern ob man diesem Programm traut. Die
/// Antwort steht im System, nicht hier — dieser Befehl liest sie nur ab und
/// sagt, was zu tun ist, wenn sie fehlt.
pub fn trust_cmd(prompt: bool) -> bool {
    let Some(v) = trust(prompt) else {
        eprintln!("Kein Dienst erreichbar.");
        eprintln!("Starten:   open -a RustDive.app");
        eprintln!("Ohne Bundle: rustdive serve &");
        return false;
    };

    let ax = v
        .get("accessibility")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let screen = v
        .get("screen_recording")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let path = v.get("path").and_then(Value::as_str).unwrap_or("?");
    let pid = v.get("pid").and_then(Value::as_i64).unwrap_or(0);
    let bundle = v.get("bundle").and_then(Value::as_str);

    match bundle {
        Some(b) => println!("Dienst  {b}  (pid {pid})"),
        None => println!("Dienst  {path}  (pid {pid}, kein Bundle)"),
    }
    println!();
    println!(
        "Bedienungshilfen   {}",
        if ax { "erteilt" } else { "fehlt" }
    );
    println!(
        "Bildschirmaufnahme {}",
        if screen { "erteilt" } else { "fehlt" }
    );

    if ax && screen {
        return true;
    }

    println!();
    if bundle.is_some() && !prompt {
        println!("Der Dienst laeuft in einem Bundle. Also fragt er selbst:");
        println!("    rustdive trust --ask");
        println!("Das zeigt den Systemdialog. Ohne ihn wartet das Programm auf eine");
        println!("Freigabe, die nie erfragt wurde.");
    } else if bundle.is_none() {
        println!("Der Dienst laeuft ohne Bundle. Dann haengt seine Freigabe an dem");
        println!("Programm, das ihn gestartet hat — beim Terminal also am Terminal,");
        println!("und nicht an RustDive. Fuer eine eigene Freigabe braucht es das Bundle:");
        println!("    scripts/package.sh");
        println!("    open -a RustDive.app");
    } else {
        println!("Der Dialog war zu sehen. Wenn die Freigabe noch fehlt, ist sie");
        println!("jetzt in den Systemeinstellungen zu erteilen:");
        println!("    Datenschutz & Sicherheit > Bedienungshilfen > RustDive");
        println!();
        println!("Danach den Dienst neu starten — ein laufender Prozess merkt die");
        println!("Freigabe nicht von selbst:");
        println!("    pkill -f 'RustDive.app/Contents/MacOS/RustDive' && open -a RustDive.app");
    }

    false
}

/// `rustdive ask` — eine Anfrage an den Dienst, mit gemessener Rundreise.
///
/// Dieser Befehl ist der Beleg, dass der Dienst etwas bringt: er macht
/// genau das, was `plan` auch kann, aber ohne Prozessstart und ohne neuen
/// Verbindungsaufbau. Die Zeit, die hier steht, ist die, die im Betrieb
/// zaehlt.
pub fn ask(pid: i32, goal: &str, semantic: bool, top: usize) -> bool {
    if status().is_none() {
        eprintln!("Kein Dienst. Starte: rustdive serve");
        eprintln!("(Ohne Dienst geht auch: rustdive plan --pid {pid} {goal:?})");
        return false;
    }

    let t0 = std::time::Instant::now();
    let reply = request(&json!({
        "op": "plan", "pid": pid, "goal": goal, "semantic": semantic, "top": top
    }));
    let round_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let Some(reply) = reply else {
        eprintln!("Der Dienst hat nicht geantwortet.");
        return false;
    };
    if reply.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        eprintln!(
            "Dienst meldet: {}",
            reply
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("unbekannt")
        );
        return false;
    }

    println!(
        "Rundreise {round_ms:.1} ms · davon Sehen {:.1} ms · Ranking {:.0} µs",
        reply["capture_ms"].as_f64().unwrap_or(0.0),
        reply["rank_us"].as_f64().unwrap_or(0.0)
    );
    println!();

    if let Some(p1) = reply.get("path1").and_then(|v| v.as_array()) {
        if p1.is_empty() {
            println!("Pfad 1   kein woertlicher Treffer");
        } else {
            println!("Pfad 1   Heuristik");
            for (i, c) in p1.iter().enumerate() {
                println!(
                    "{}. [{:>3}] {} {:?} · {}",
                    i + 1,
                    c["score"].as_i64().unwrap_or(0),
                    c["role"].as_str().unwrap_or("").trim_start_matches("AX"),
                    c["label"].as_str().unwrap_or(""),
                    c["risk"].as_str().unwrap_or("")
                );
                println!("        id {}", c["id"].as_u64().unwrap_or(0));
            }
        }
    }

    if let Some(p2) = reply.get("path2") {
        println!();
        if p2["ok"].as_bool() == Some(true) {
            println!(
                "Pfad 2   {} Kandidaten · {:.1} ms · Dimension {}",
                p2["pool"].as_u64().unwrap_or(0),
                p2["call_ms"].as_f64().unwrap_or(0.0),
                p2["dim"].as_u64().unwrap_or(0)
            );
            for (i, h) in p2["hits"].as_array().into_iter().flatten().enumerate() {
                println!(
                    "{}. [{:.3}] {} {:?}",
                    i + 1,
                    h["score"].as_f64().unwrap_or(0.0),
                    h["role"].as_str().unwrap_or("").trim_start_matches("AX"),
                    h["label"].as_str().unwrap_or("")
                );
                println!("        id {}", h["id"].as_u64().unwrap_or(0));
            }
            println!(
                "Konfidenz Abstand {:.3} · {}",
                p2["margin"].as_f64().unwrap_or(0.0),
                if p2["confident"].as_bool() == Some(true) {
                    "sicher"
                } else {
                    "zu knapp — ich handle nicht"
                }
            );
        } else {
            println!(
                "Pfad 2   nicht verfuegbar: {}",
                p2["error"].as_str().unwrap_or("unbekannt")
            );
        }
    }

    true
}

/// `rustdive status` — laeuft der Dienst, und was weiss er.
pub fn status_cmd() -> bool {
    match status() {
        Some(v) => {
            println!(
                "Dienst   laeuft · Version {}",
                v["version"].as_str().unwrap_or("?")
            );
            println!("Socket   {}", socket_path().display());
            println!("Apps     {} verbunden", v["apps"].as_u64().unwrap_or(0));
            println!(
                "Captures {} seit Start",
                v["captures"].as_u64().unwrap_or(0)
            );
            match v.get("model").and_then(|m| m.as_str()) {
                Some(m) => println!("Modell   {m}"),
                None => println!("Modell   noch keins geladen"),
            }
            // Der Warmlauf ist ein Zustand, keine Erfolgsmeldung. "waermt
            // noch" ist etwas anderes als "warm" und beides ist etwas
            // anderes als "uebersprungen".
            let warm = v.get("warm").and_then(|w| w.as_str()).unwrap_or("");
            println!(
                "Pfad 2   {}",
                if warm.is_empty() { "waermt noch" } else { warm }
            );
            if let Some(c) = v.get("cache") {
                println!(
                    "Cache    {} Treffer · {} Fehlgriffe",
                    c["hits"].as_u64().unwrap_or(0),
                    c["misses"].as_u64().unwrap_or(0)
                );
            }
            true
        }
        None => {
            println!("Dienst   laeuft nicht ({})", socket_path().display());
            println!();
            println!("Starten: rustdive serve");
            println!("Ohne Dienst funktionieren dump, plan, press und run weiter,");
            println!("nur mit einem Verbindungsaufbau pro Aufruf statt einmal.");
            false
        }
    }
}

/// Druecken ueber den Dienst, mit Gate.
///
/// Getrennt von `ask`, weil das eine fragt und das andere handelt. Wer
/// versehentlich `ask` statt `press` aufruft, hat nichts kaputt gemacht.
pub fn press(pid: i32, id: u64, confirm: bool) -> Option<Value> {
    request(&json!({
        "op": "press", "pid": pid, "id": id, "confirm": confirm
    }))
}

// ------------------------------------------------- run ueber den Dienst

/// Fuehrt `run` ueber den Dienst aus.
///
/// `None` heisst: kein Dienst erreichbar, der Aufrufer soll den direkten Weg
/// nehmen. `Some(ergebnis)` heisst: erledigt, mit Gruen oder Rot.
///
/// Warum das noetig ist: `run` ist der einzige Befehl, der eine Aufgabe
/// abschliesst, und er ging als einziger am Dienst vorbei. Gemessen kostet
/// eine Momentaufnahme im Dienst 3 bis 8 ms und aus dem CLI heraus 37 ms —
/// der Unterschied ist der Verbindungsaufbau zu jeder App, den der Dienst
/// einmal zahlt. Ein Beleg, der nur fuer `ask` gilt, gilt nicht fuer das
/// Werkzeug.
pub fn run_via_daemon(pid: i32, goal: &str, confirm: bool, settle_ms: u64) -> Option<bool> {
    // Transport, keine eigene Rangfolge: der Dienst loest auf, der Aufrufer
    // zeigt an. Vorher stand hier eine zweite Auswahl (erster Pfad-1-Treffer,
    // sonst Pfad 2 bei Konfidenz) — dieselbe Regel wie in `run`, nur ein
    // zweites Mal geschrieben und ueber JSON statt ueber Knoten.
    let t0 = std::time::Instant::now();
    let antwort = request(&json!({
        "op": "resolve",
        "pid": pid,
        "goal": goal,
    }))?;
    let round_ms = t0.elapsed().as_secs_f64() * 1000.0;

    if antwort.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        eprintln!(
            "Dienst meldet: {}",
            antwort
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("unbekannt")
        );
        return Some(false);
    }

    println!(
        "Sehen   {:.1} ms (Dienst) · Ranken {:.0} µs · Rundreise {round_ms:.1} ms",
        antwort["capture_ms"].as_f64().unwrap_or(0.0),
        antwort["rank_us"].as_f64().unwrap_or(0.0),
    );

    let ziel = antwort.get("target").filter(|t| !t.is_null());

    let Some(target) = ziel else {
        println!("Ziel nicht gefunden: {goal:?}");
        match antwort.get("miss") {
            Some(miss) => println!("{}", miss_note(miss)),
            None => println!("Pfad 2 wurde nicht befragt."),
        }
        return Some(false);
    };

    let id = target["id"].as_u64().unwrap_or(0);
    let risk = target["risk"].as_str().unwrap_or("unbekannt");
    let decision = target["decision"].as_str().unwrap_or("frage");

    println!(
        "Ziel     {} {:?}",
        target["role"].as_str().unwrap_or(""),
        target["label"].as_str().unwrap_or("")
    );
    println!("Quelle   {}", target["source"].as_str().unwrap_or(""));
    println!("Risiko   {risk}");

    // Das Gate steht vor dem Trockenlauf, nicht dahinter. Vorher endete
    // derselbe Befehl direkt mit Exit 1 und ueber den Dienst mit Exit 0 —
    // eine Automation, die auf den Exitcode schaut, haette den Unterschied
    // nie bemerkt.
    //
    // Entschieden wird ueber das Urteil, nicht ueber den Text: hier stand
    // `risk == "irreversible"` gegen ein Tag, das "irreversibel" heisst — die
    // Bedingung war fuer irreversible Ziele nie wahr, aufgehalten hat sie
    // erst der Dienst eine Ebene tiefer. Das Urteil kommt jetzt fertig aus
    // `task::resolve` und ist in beiden Wegen dasselbe.
    if decision == "vorschau" || decision == "frage" {
        eprintln!("Gate: Vorschau — {risk} ist nicht spekulationsfaehig.");
        if confirm {
            eprintln!("--confirm gesetzt: irreversible Aktion wird trotzdem verweigert.");
        } else {
            eprintln!("Ohne --confirm passiert nichts.");
        }
        return Some(false);
    }

    if !confirm {
        println!();
        println!("Trockenlauf. Mit --confirm wird gedrueckt.");
        return Some(true);
    }

    // ---- Handeln, mit Nachbedingung im Dienst
    let t1 = std::time::Instant::now();
    let reply = request(&json!({
        "op": "press",
        "pid": pid,
        "id": id,
        "confirm": true,
        "settle_ms": settle_ms,
    }));
    let total_ms = t1.elapsed().as_secs_f64() * 1000.0;

    // Wenn die Antwort verloren geht, ist der Ausgang unbekannt — und dann
    // darf NICHT auf den direkten Weg zurueckgefallen werden. Der Dienst hat
    // zu diesem Zeitpunkt schon gedrueckt; ein zweiter Versuch waere eine
    // zweite Nachricht, zweimal gesendet. Lieber ein ehrliches "weiss nicht"
    // als eine doppelte Wirkung.
    let Some(done) = reply else {
        eprintln!("Der Dienst hat den Auftrag bekommen und dann nicht geantwortet.");
        eprintln!("Ob gedrueckt wurde, ist unbekannt. Ich wiederhole es nicht,");
        eprintln!("weil ein zweiter Druck eine zweite Wirkung waere.");
        eprintln!("Nachsehen mit: rustdive replay");
        return Some(false);
    };

    // `ok` heisst "hat gewirkt". Eine Aktion, die gesendet wurde und nichts
    // geaendert hat, ist nicht dasselbe wie eine, die nie rausging — und
    // beides ist nicht dasselbe wie eine, die das Gate verweigert hat. Wer
    // die drei als "Fehler" zusammenfasst, hat den interessanten Fall
    // verloren.
    if let Some(err) = done.get("error").and_then(|v| v.as_str()) {
        eprintln!("Nichts gedrueckt: {err}");
        return Some(false);
    }

    println!(
        "Aktion   {} in {:.1} ms · gesendet {}",
        done["action"].as_str().unwrap_or(""),
        done["act_ms"].as_f64().unwrap_or(0.0),
        done["performed"].as_bool().unwrap_or(false),
    );
    println!(
        "  Intent {} · exakt {} · Zielknoten {} · Fokus {}",
        if done["intent_changed"].as_bool() == Some(true) {
            "geaendert"
        } else {
            "gleich"
        },
        if done["exact_changed"].as_bool() == Some(true) {
            "geaendert"
        } else {
            "gleich"
        },
        if done["node_gone"].as_bool() == Some(true) {
            "weg"
        } else {
            "noch da"
        },
        if done["focus_changed"].as_bool() == Some(true) {
            "gewechselt"
        } else {
            "gleich"
        },
    );
    if let Some(j) = done.get("journal").and_then(|v| v.as_str()) {
        if j != "ok" {
            eprintln!("Journal: {j} — dieser Schritt ist nicht belegt.");
        }
    }

    if done["green"].as_bool() == Some(true) {
        println!("Ergebnis gruen — die Aktion hat gewirkt. ({total_ms:.1} ms gesamt)");
        Some(true)
    } else {
        println!(
            "Ergebnis rot — stiller No-Op. Das ist der Fall, den ein Klick ohne \
             Nachbedingung nicht merkt. ({total_ms:.1} ms gesamt)"
        );
        Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_liegt_im_benutzerverzeichnis_nicht_in_tmp() {
        let p = socket_path();
        let s = p.to_string_lossy();
        assert!(s.ends_with("rustdive.sock"), "{s}");
        // Ein fester Pfad in /tmp waere fuer andere Konten erreichbar. Der
        // alte Test liess genau das durch, weil er "oder /tmp" akzeptierte —
        // er behauptete das Gegenteil dessen, was er prueft.
        assert!(!s.starts_with("/tmp/"), "nicht in /tmp: {s}");
    }

    #[test]
    fn unbekannte_operation_wird_gemeldet_nicht_verschluckt() {
        let mut state = State {
            handles: HashMap::new(),
            tick: 0,
            embedder: None,
            scale: rustdive_core::Scale::new(2.0),
            captures: 0,
            journal: Journal::new(),
            journal_path: std::env::temp_dir().join("rustdive-test.jsonl"),
            journal_state: "ok".into(),
            warm_state: String::new(),
        };
        let r = dispatch(&json!({"op": "gibtsnicht"}), &mut state);
        assert_eq!(r["ok"], json!(false));
        assert!(r["error"].as_str().unwrap_or("").contains("gibtsnicht"));
    }

    /// Der Zweig muss existieren und ohne pid sauber antworten — sonst
    /// scheitert `run` ueber den Dienst an einer unbekannten Operation.
    #[test]
    fn resolve_ohne_pid_ist_ein_fehler_und_kein_absturz() {
        let mut state = State {
            handles: HashMap::new(),
            tick: 0,
            embedder: None,
            scale: rustdive_core::Scale::new(2.0),
            captures: 0,
            journal: Journal::new(),
            journal_path: std::env::temp_dir().join("rustdive-test.jsonl"),
            journal_state: "ok".into(),
            warm_state: String::new(),
        };
        let r = dispatch(&json!({"op": "resolve"}), &mut state);
        assert_eq!(r["ok"], json!(false));
        assert!(r["error"].as_str().unwrap_or("").contains("pid"));
    }

    #[test]
    fn fehlende_pid_ist_ein_fehler_und_kein_absturz() {
        let mut state = State {
            handles: HashMap::new(),
            tick: 0,
            embedder: None,
            scale: rustdive_core::Scale::new(2.0),
            captures: 0,
            journal: Journal::new(),
            journal_path: std::env::temp_dir().join("rustdive-test.jsonl"),
            journal_state: "ok".into(),
            warm_state: String::new(),
        };
        let r = dispatch(&json!({"op": "capture"}), &mut state);
        assert_eq!(r["ok"], json!(false));
        assert!(r["error"].as_str().unwrap_or("").contains("pid"));
    }

    fn leerer_zustand() -> State {
        State {
            handles: HashMap::new(),
            tick: 0,
            embedder: None,
            scale: rustdive_core::Scale::new(2.0),
            captures: 0,
            journal: Journal::new(),
            journal_path: std::env::temp_dir().join("rustdive-test.jsonl"),
            journal_state: "ok".into(),
            warm_state: String::new(),
        }
    }

    #[test]
    fn ein_toter_prozess_bekommt_keinen_griff() {
        // Die Pruefung steht VOR dem Anhaengen. Frueher wurde erst angehaengt
        // und nie geprueft, ob die Nummer noch denselben Prozess meint: ein
        // wiederbenutzter pid haette einen Griff auf ein fremdes Programm
        // ergeben, samt unserer Freigabe.
        let mut state = leerer_zustand();
        let r = state.handle(999_999);
        assert!(r.is_err());
        assert!(r.err().unwrap().contains("laeuft nicht"));
        assert!(
            state.handles.is_empty(),
            "kein Griff fuer einen toten Prozess"
        );
    }

    #[test]
    fn hello_meldet_fassung_und_alle_ops() {
        let mut state = leerer_zustand();
        let r = dispatch(&json!({"op": "hello"}), &mut state);
        assert_eq!(r["ok"], json!(true));
        assert_eq!(r["proto"], json!(PROTO));
        let ops: Vec<&str> = r["ops"]
            .as_array()
            .expect("ops ist eine Liste")
            .iter()
            .map(|v| v.as_str().unwrap_or(""))
            .collect();
        assert_eq!(ops, OPS.to_vec());
        assert_eq!(r["pid"], json!(std::process::id()));
    }

    #[test]
    fn unbekannte_op_nennt_fassung_und_opliste() {
        // Der eigentliche Zweck: eine Meldung, aus der man den Zustand des
        // Dienstes ablesen kann, statt "unbekannte Operation" zu lesen und an
        // einen Tippfehler zu glauben. Der Fehler traegt seine Antwort selbst.
        let mut state = leerer_zustand();
        let r = dispatch(&json!({"op": "gibtsnicht"}), &mut state);
        assert_eq!(r["err"], json!("unknown_op"));
        assert_eq!(r["op"], json!("gibtsnicht"));
        assert_eq!(r["proto"], json!(PROTO));
        assert_eq!(r["ops"].as_array().map(|a| a.len()), Some(OPS.len()));
        assert_eq!(r["pid"], json!(std::process::id()));
    }

    #[test]
    fn ops_sind_sortiert_und_eindeutig() {
        // Sortiert, damit die Liste in einer Meldung lesbar bleibt; eindeutig,
        // damit ein Eintrag nicht zwei Wahrheiten behauptet.
        let mut sorted = OPS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, OPS.to_vec());
        assert!(!OPS.is_empty());
        assert!(OPS.contains(&"hello"));
    }

    #[test]
    fn jede_op_ruft_nicht_den_unbekannt_zweig() {
        // Der Drift-Test, den ein JSON-Schema auch nicht besser hinbekommt:
        // eine Op, die in OPS steht, aber im Match fehlt, muss auffallen.
        //
        // `type` wird nicht aufgerufen. Es tippt in das vorderste Fenster, und
        // ein Test, der in ein echtes Fenster tippt, ist kein Test mehr. Der
        // Preis ist, dass genau diese eine Op nicht mitgeprueft wird — das ist
        // besser als ein Test, der beim Ausfuehren Schaden anrichten kann.
        let mut state = leerer_zustand();
        let geprueft: Vec<&str> = OPS.iter().copied().filter(|o| *o != "type").collect();
        assert_eq!(geprueft.len(), OPS.len() - 1);
        for op in geprueft {
            let r = dispatch(&json!({"op": op}), &mut state);
            assert_ne!(r["err"], json!("unknown_op"), "op fehlt im Match: {op}");
        }
    }
}
