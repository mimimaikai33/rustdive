//! Menueleiste: ein Spiegel auf den Dienst.
//!
//! Kein Knopf, keine Einstellung, keine Animation. Ein Symbol, das den Zustand
//! zeigt, und ein Menue, das die Zahlen nennt.
//!
//! Der Punkt, an dem diese Datei interessant wird, ist der Faden:
//! `serve::request` wartet bis zu 120 s auf eine Antwort. Laeuft das im
//! Hauptfaden, friert ein haengender Dienst die Menueleiste ein — und "Beenden"
//! waere nicht mehr erreichbar. Deshalb fragt ein eigener Faden, das Ergebnis
//! geht ueber einen Kanal zurueck, und solange keins da ist, bleibt das letzte
//! Bild stehen.
//!
//! Was hier nicht passiert: eigene Zaehlung, eigener Zustand, eigene Wahrheit.
//! Alles kommt aus `ping` und `trust`.

#[cfg(target_os = "macos")]
mod objc;
mod status;

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde_json::Value;

/// Ab wann "keine Antwort" statt des letzten Bildes steht.
const GEDULD: Duration = Duration::from_secs(3);

/// Takt der Ereignisschleife in Sekunden. Das ist eine Wartezeit, keine
/// Rechenzeit: `takt` blockiert, bis ein Ereignis da ist oder die Frist endet.
const TAKT: f64 = 0.5;

/// Fragt den Dienst nach allem, was die Menueleiste zeigt.
///
/// Zwei Anfragen, nicht eine: `ping` und `trust` sind getrennte Zweige, und die
/// Rundreise ist die des `ping` — das ist die Zahl, die ein Nutzer mit
/// "reagiert es" verbindet.
fn hole(ort: &str) -> status::Blick {
    let start = Instant::now();
    let ping = rustdive::serve::request(&serde_json::json!({"op": "ping"}));
    let rundreise_ms = start.elapsed().as_secs_f64() * 1000.0;
    let freigabe = rustdive::serve::request(&serde_json::json!({"op": "trust"}));
    status::Blick {
        erreichbar: ping.is_some(),
        rundreise_ms,
        ping,
        freigabe,
        ort: ort.to_string(),
        erste_antwort: false,
        angehalten: false,
        laeuft: false,
        gebeten: false,
    }
}

fn zaehler(v: &Option<Value>) -> Option<u64> {
    v.as_ref()?.get("captures")?.as_u64()
}

#[cfg(target_os = "macos")]
fn zeichne(bar: &mut objc::Menubar, b: &status::Blick) {
    // SAFETY: nur im Hauptfaden, und `bar` ist das einzige Objekt, das auf
    // diese Zeiger zeigt.
    unsafe {
        bar.form(status::form(b));
        bar.zeilen(&status::menue(b));
    }
}

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
    let ort = rustdive::serve::socket_path().display().to_string();

    let mut blick = status::Blick {
        erreichbar: false,
        rundreise_ms: 0.0,
        ping: None,
        freigabe: None,
        ort: ort.clone(),
        erste_antwort: false,
        angehalten: false,
        laeuft: false,
        gebeten: false,
    };

    let (tx, rx) = mpsc::channel::<status::Blick>();
    let unterwegs = Arc::new(AtomicBool::new(false));
    let mut letzte_antwort = Instant::now();
    let mut gemeldet = false;

    // SAFETY: erster Aufruf, Hauptfaden, noch keine Ereignisse.
    let mut bar = unsafe { objc::Menubar::neu() };
    zeichne(&mut bar, &blick);

    loop {
        // Ein Klick im Menue setzt nur ein Flag; die Arbeit macht der Takt.
        if objc::nimm_stop() {
            blick.angehalten = !blick.angehalten;
            zeichne(&mut bar, &blick);
        }
        if objc::nimm_gebeten() {
            blick.gebeten = true;
            zeichne(&mut bar, &blick);
        }

        if let Ok(mut neu) = rx.try_recv() {
            // "laeuft" heisst: der Dienst hat seit dem letzten Takt einen
            // Zugriff gemacht. Das ist eine Ableitung aus einer Zahl, die er
            // ohnehin meldet, und keine eigene Messung.
            neu.laeuft = match (zaehler(&blick.ping), zaehler(&neu.ping)) {
                (Some(vorher), Some(nachher)) => nachher > vorher,
                _ => false,
            };
            // Die erste Anfrage ist zurueckgekommen, auch wenn sie scheiterte.
            // Erst danach ist "kein Dienst" eine Aussage und nicht ein Verdacht.
            neu.erste_antwort = true;
            neu.angehalten = blick.angehalten;
            neu.gebeten = blick.gebeten;
            blick = neu;
            letzte_antwort = Instant::now();
            gemeldet = false;
            zeichne(&mut bar, &blick);
        }

        if !blick.angehalten && !unterwegs.load(Ordering::Acquire) {
            unterwegs.store(true, Ordering::Release);
            let tx = tx.clone();
            let ort = ort.clone();
            let flag = Arc::clone(&unterwegs);
            std::thread::spawn(move || {
                let b = hole(&ort);
                // Erst freigeben, dann senden: umgekehrt koennte der naechste
                // Faden starten, bevor das Ergebnis angekommen ist.
                flag.store(false, Ordering::Release);
                let _ = tx.send(b);
            });
        } else if !blick.angehalten && !gemeldet && letzte_antwort.elapsed() > GEDULD {
            // Der Dienst laeuft, antwortet aber nicht. Das ist etwas anderes
            // als "kein Dienst" und hat eine eigene Form.
            gemeldet = true;
            blick.erreichbar = false;
            blick.erste_antwort = true;
            zeichne(&mut bar, &blick);
        }

        // SAFETY: Hauptfaden. Blockiert bis zu TAKT Sekunden.
        unsafe { bar.takt(TAKT) };
    }
}

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
    eprintln!("Die Menueleiste gibt es nur auf macOS.");
    ExitCode::from(1)
}
