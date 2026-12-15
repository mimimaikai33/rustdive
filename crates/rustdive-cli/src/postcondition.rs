//! Hat die Handlung gewirkt?
//!
//! Diese Frage stand vorher an zwei Stellen: im direkten Weg und im Dienst.
//! Beide zaehlten dieselben vier Signale, und im Dienst stand ein Kommentar,
//! der genau das Problem benannte — derselbe Klick war auf dem einen Weg
//! gruen und auf dem anderen rot. Eine Nachbedingung, die vom Aufrufpfad
//! abhaengt, ist keine Nachbedingung.
//!
//! Deshalb hier eine Antwort fuer beide, und vier Signale statt einem:
//!
//!   * **Intent** — die Absicht hat sich geaendert: Rollen, Labels, Aktionen.
//!     Das ist der belastbarste Hinweis, weil er nicht auf Pixel oder IDs
//!     sieht.
//!   * **exakt** — der Hash des ganzen Baums hat sich geaendert. Feiner, aber
//!     auch empfindlicher: ein blinkender Zeitstempel genuegt.
//!   * **Zielknoten weg** — das Element, auf das gedrueckt wurde, existiert
//!     nicht mehr. Das haeufigste echte Zeichen einer Wirkung.
//!   * **Fokus gewechselt** — eine andere App ist nach vorn gekommen. Ein
//!     Klick, der das tut, hat gewirkt, auch wenn der Baum gleich bleibt.
//!
//! Und ein Punkt, der hier *nicht* steht: es wird nicht auf eine
//! Benachrichtigung gewartet. Sie kommt nicht verlaesslich, und wenn sie
//! kommt, ist das Element oft schon fort. Der Vergleich zweier Baeume braucht
//! weder Benachrichtigung noch eine Node-ID, die die Handlung ueberlebt.

use std::time::{Duration, Instant};

use rustdive_core::{NodeId, Platform, SceneSnapshot};
use rustdive_mac::ax::AppHandle;

/// Wie lange zwischen zwei Zugriffen gewartet wird.
///
/// Nicht null: eine Schleife ohne Pause belastet den Rechner und sieht die
/// Aenderung dadurch spaeter, nicht frueher. Nicht dreissig: dann waere die
/// Nachbedingung wieder eine Wartezeit.
const PAUSE_MS: u64 = 8;

/// Was nach der Handlung zu sehen war.
#[derive(Debug, Clone, Copy)]
pub struct Verdict {
    pub intent_changed: bool,
    pub exact_changed: bool,
    pub node_gone: bool,
    pub focus_changed: bool,
    /// Wie oft der Baum gelesen wurde, bis etwas zu sehen war.
    pub attempts: usize,
    /// Zeit, die das Lesen selbst gekostet hat.
    pub read_ms: f64,
    /// Zeit, die zwischen den Zugriffen vergangen ist.
    pub waited_ms: f64,
}

impl Verdict {
    /// Ob sich etwas geaendert hat.
    ///
    /// Bewusst *nicht* `exact_changed` allein: der Hash des ganzen Baums
    /// aendert sich auch, wenn ein Zeitstempel tickt oder eine Animation
    /// laeuft. Gemessen an einem Lauf, in dem gar nichts gedrueckt wurde
    /// (`gesendet false`), meldete der Hash trotzdem "geaendert" — ein Gruen
    /// auf Rauschen. Bei einer Nachbedingung ist das der schlimmste Fehler,
    /// weil er sich wie Erfolg anfuehlt.
    ///
    /// Gezaehlt werden deshalb nur die belastbaren Signale: `intent` sieht auf
    /// Rollen, Labels und Aktionen, `node_gone` auf das Element, das gedrueckt
    /// wurde, `focus_changed` auf die nach vorn gekommene App. Der Hash steht
    /// in `moved()` und in der Anzeige, aber er entscheidet nicht.
    pub fn changed(&self) -> bool {
        self.intent_changed || self.node_gone || self.focus_changed
    }

    /// Der feine Unterschied fuer die Anzeige: hat sich der Baum ueberhaupt
    /// bewegt, egal ob belastbar?
    pub fn moved(&self) -> bool {
        self.intent_changed || self.exact_changed || self.node_gone || self.focus_changed
    }
}

/// Sieht nach, bis sich etwas gezeigt hat — hoechstens `budget_ms` lang.
///
/// Die Obergrenze ist kein Detail. Eine Nachbedingung ohne Grenze haengt bei
/// einer App, die nicht reagiert, und ein Haenger ist schlimmer als jede
/// Wartezeit, die er ersetzt. Im schlechtesten Fall kostet das hier genau so
/// viel wie das fruehere `sleep(settle_ms)`; im gewoehnlichen Fall kostet es
/// ein Baumlesen und eine Pause.
pub fn check(
    handle: &AppHandle,
    before: &SceneSnapshot,
    node: NodeId,
    front_before: Option<i32>,
    budget_ms: u64,
) -> Result<Verdict, String> {
    let deadline = Instant::now() + Duration::from_millis(budget_ms);
    let mut attempts = 0usize;
    let mut read_ms = 0.0f64;
    let mut waited_ms = 0.0f64;

    loop {
        attempts += 1;

        let t_read = Instant::now();
        let after = handle.capture().map_err(|e| e.to_string())?;
        read_ms += t_read.elapsed().as_secs_f64() * 1000.0;

        let snap = SceneSnapshot::seal_with(
            Platform::MacOs,
            rustdive_mac::display_info(),
            after.nodes.clone(),
            after.degraded || after.truncated,
        );
        let front_after = rustdive_mac::ax::frontmost_pid();

        let verdict = Verdict {
            intent_changed: before.intent != snap.intent,
            exact_changed: before.hash != snap.hash,
            node_gone: !after.nodes.iter().any(|n| n.id == node),
            focus_changed: front_before.is_some() && front_before != front_after,
            attempts,
            read_ms,
            waited_ms,
        };

        if verdict.changed() || Instant::now() >= deadline {
            return Ok(verdict);
        }

        std::thread::sleep(Duration::from_millis(PAUSE_MS));
        waited_ms += PAUSE_MS as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::Verdict;

    fn only(exact: bool) -> Verdict {
        Verdict {
            intent_changed: false,
            exact_changed: exact,
            node_gone: false,
            focus_changed: false,
            attempts: 1,
            read_ms: 0.0,
            waited_ms: 0.0,
        }
    }

    /// Der Fall, der beim Messen wirklich aufgetreten ist: nichts gedrueckt,
    /// der Baum hat sich trotzdem bewegt (Zeitstempel, Animation). Das darf
    /// nicht als Erfolg gelten.
    #[test]
    fn hash_allein_ist_kein_erfolg() {
        assert!(!only(true).changed());
        assert!(only(true).moved());
    }

    #[test]
    fn belastbare_signale_entscheiden() {
        let mut v = only(false);
        assert!(!v.changed());

        v.intent_changed = true;
        assert!(v.changed());

        let mut v = only(false);
        v.node_gone = true;
        assert!(v.changed());

        let mut v = only(false);
        v.focus_changed = true;
        assert!(v.changed());
    }
}
