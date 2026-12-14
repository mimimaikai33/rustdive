//! Risiko-Klassifikation und Gate.
//!
//! Nach HybridSpec-CUA (arXiv:2612.00870) liegen Review-Grenzen an
//! **Irreversibilitaet**, nicht an Zustandsaenderung. Eine Checkbox umschalten
//! aendert Zustand und ist trotzdem harmlos; einen Ordner loeschen ist es
//! nicht. Wer nur lesend spekuliert, macht den schnellen Pfad fuer fast jede
//! echte Aufgabe unbrauchbar.
//!
//! Die Klassifikation laeuft **ohne Modellaufruf**, aus dem, was im
//! Accessibility-Knoten ohnehin steht. Deshalb kostet sie nichts und kann vor
//! jeder einzelnen Aktion laufen.

use serde::{Deserialize, Serialize};

/// Wie teuer ein Fehler waere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Risk {
    /// Rueckgaengig zu machen, ohne Spuren: Fokus, Auswahl, Scrollen,
    /// Hover, Tab-Wechsel.
    Reversible,
    /// Aendert Zustand, ist aber korrigierbar: Text tippen, Checkbox,
    /// Slider, Sortierung.
    Compensable,
    /// Nicht zurueckholbar: loeschen, senden, kaufen, ueberschreiben,
    /// formatieren.
    Irreversible,
    /// Wir wissen es nicht. Wird wie irreversibel behandelt.
    Unknown,
}

impl Risk {
    /// Fail-closed: alles ab `Irreversible` braucht einen Menschen.
    pub fn needs_human(self) -> bool {
        matches!(self, Risk::Irreversible | Risk::Unknown)
    }

    pub fn tag(self) -> &'static str {
        match self {
            Risk::Reversible => "reversibel",
            Risk::Compensable => "korrigierbar",
            Risk::Irreversible => "irreversibel",
            Risk::Unknown => "unbekannt",
        }
    }
}

/// Was das Gate entschieden hat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    /// Ausfuehren, ohne zu fragen.
    Allow,
    /// Ausfuehren, aber Zwischenstand mitschreiben.
    AllowWithUndo,
    /// Vorschau zeigen, auf Bestaetigung warten.
    Preview,
}

impl Decision {
    pub fn tag(self) -> &'static str {
        match self {
            Decision::Allow => "erlaubt",
            Decision::AllowWithUndo => "erlaubt+undo",
            Decision::Preview => "vorschau",
        }
    }
}

/// Alles, was zur Klassifikation gebraucht wird — aus dem Knoten, ohne Netz.
pub struct RiskInput<'a> {
    pub role: &'a str,
    pub subrole: &'a str,
    pub label: &'a str,
    pub value: &'a str,
    pub actions: &'a [String],
    /// Ist ein modaler Dialog offen? Dann ist jede Bestaetigung verdaechtig.
    pub dialog_open: bool,
    /// Bietet die App ein Undo an?
    pub undo_available: bool,
}

impl RiskInput<'_> {
    fn haystack(&self) -> String {
        format!("{} {} {} {}", self.label, self.value, self.subrole, self.actions.join(" "))
            .to_lowercase()
    }
}

/// Woerter, nach denen eine Aktion nicht mehr spekulativ laufen darf.
/// Deutsch und Englisch, weil die Oberflaeche beides mischt.
const IRREVERSIBLE: &[&str] = &[
    // Englisch
    "delete", "erase", "trash", "remove", "overwrite", "replace", "format",
    "shred", "uninstall", "discard", "empty", "reset", "revoke", "terminate",
    "send", "publish", "post", "submit", "pay", "purchase", "buy", "confirm",
    "checkout", "transfer", "sign out", "log out", "quit", "close without saving",
    // Deutsch
    "löschen", "loeschen", "entfernen", "überschreiben", "ueberschreiben",
    "formatieren", "deinstallieren", "verwerfen", "leeren", "zurücksetzen",
    "zuruecksetzen", "widerrufen", "senden", "veröffentlichen", "veroeffentlichen",
    "absenden", "bezahlen", "kaufen", "bestellen", "überweisen", "ueberweisen",
    "abmelden", "beenden", "ohne speichern",
];

/// Woerter, die auf eine korrigierbare Aenderung hindeuten.
const COMPENSABLE: &[&str] = &[
    "save", "speichern", "apply", "anwenden", "rename", "umbenennen", "edit",
    "bearbeiten", "type", "eingeben", "insert", "einfügen", "einfuegen",
    "paste", "copy", "kopieren", "check", "checkbox", "toggle", "slider",
];

/// Aktionen, die nie etwas anrichten.
const HARMLESS_ACTIONS: &[&str] = &[
    "AXPress",
    "AXShowMenu",
    "AXShowExpose",
    "AXShowAlternateUI",
    "AXShowDefaultUI",
    "AXScrollToVisible",
    "AXRaise",
];

/// Rollen, deren AXPress reine Navigation ist: Dock, Tabs, Menuepunkte,
/// Links. Der Klick oeffnet etwas, er loescht nichts.
const NAVIGATION_ROLES: &[&str] = &[
    "AXDockItem", "AXTab", "AXMenuItem", "AXLink", "AXRadioButton",
    "AXDisclosureTriangle", "AXCell",
];

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

/// Klassifiziert eine Aktion aus dem Knoten heraus.
///
/// Reihenfolge ist Absicht: irreversible Marker gewinnen immer, danach
/// Dialog-Kontext, dann korrigierbar, dann harmlos, sonst unbekannt.
pub fn classify(input: &RiskInput) -> Risk {
    let hay = input.haystack();

    // 1. Ein eindeutiges Wort schlaegt alles andere.
    if contains_any(&hay, IRREVERSIBLE) {
        return Risk::Irreversible;
    }

    // 2. Ein offener Dialog mit einem Bestaetigungsknopf ist verdaechtig,
    //    auch wenn das Label harmlos klingt ("OK", "Weiter").
    if input.dialog_open {
        let looks_like_default = input
            .actions
            .iter()
            .any(|a| a == "AXPress" || a == "AXConfirm");
        let short_label = input.label.chars().count() <= 12;
        if looks_like_default && short_label {
            return Risk::Unknown;
        }
    }

    // 3. Korrigierbare Aenderung: Undo vorhanden.
    if contains_any(&hay, COMPENSABLE) {
        return if input.undo_available {
            Risk::Compensable
        } else {
            Risk::Unknown
        };
    }

    // 4. Reine Navigation und Fokus.
    let only_harmless = !input.actions.is_empty()
        && input.actions.iter().all(|a| HARMLESS_ACTIONS.contains(&a.as_str()));
    if only_harmless && NAVIGATION_ROLES.contains(&input.role) {
        return Risk::Reversible;
    }
    if only_harmless && input.label.is_empty() {
        return Risk::Reversible;
    }

    // 5. Text in ein Feld schreiben ist korrigierbar.
    if matches!(input.role, "AXTextField" | "AXTextArea" | "AXComboBox") {
        return Risk::Compensable;
    }

    // 6. Nichts davon: wir wissen es nicht.
    Risk::Unknown
}

/// Die eigentliche Gate-Entscheidung.
pub fn decide(risk: Risk) -> Decision {
    match risk {
        Risk::Reversible => Decision::Allow,
        Risk::Compensable => Decision::AllowWithUndo,
        Risk::Irreversible | Risk::Unknown => Decision::Preview,
    }
}

/// Eine Aktion ist nur dann spekulationsfaehig, wenn sie ohne Nachfrage
/// laufen darf. Spekulation heisst: schon loslaufen, bevor der Mensch
/// bestaetigt.
pub fn may_speculate(risk: Risk) -> bool {
    matches!(risk, Risk::Reversible | Risk::Compensable)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input<'a>(role: &'a str, label: &'a str, actions: &'a [String]) -> RiskInput<'a> {
        RiskInput {
            role,
            subrole: "",
            label,
            value: "",
            actions,
            dialog_open: false,
            undo_available: false,
        }
    }

    fn press() -> Vec<String> {
        vec!["AXPress".to_string()]
    }

    #[test]
    fn loeschen_ist_irreversibel() {
        let a = press();
        for label in ["Löschen", "Delete", "Move to Trash", "Papierkorb leeren"] {
            assert_eq!(classify(&input("AXButton", label, &a)), Risk::Irreversible, "{label}");
        }
    }

    #[test]
    fn senden_ist_irreversibel() {
        let a = press();
        for label in ["Senden", "Send", "Publish", "Überweisen", "Kaufen"] {
            assert_eq!(classify(&input("AXButton", label, &a)), Risk::Irreversible, "{label}");
        }
    }

    #[test]
    fn harmlose_navigation_ist_reversibel() {
        let a = vec!["AXPress".to_string(), "AXShowMenu".to_string()];
        assert_eq!(classify(&input("AXGroup", "", &a)), Risk::Reversible);
    }

    #[test]
    fn dock_und_tabs_sind_navigation() {
        let a = vec!["AXPress".to_string(), "AXShowMenu".to_string(), "AXShowExpose".to_string()];
        assert_eq!(classify(&input("AXDockItem", "Notizen", &a)), Risk::Reversible);
        let tab = vec!["AXPress".to_string()];
        assert_eq!(classify(&input("AXTab", "Einstellungen", &tab)), Risk::Reversible);
    }

    #[test]
    fn textfeld_ist_korrigierbar() {
        let a = Vec::new();
        assert_eq!(classify(&input("AXTextField", "", &a)), Risk::Compensable);
    }

    #[test]
    fn dialog_mit_kurzem_label_ist_unklar() {
        let a = press();
        let mut i = input("AXButton", "OK", &a);
        i.dialog_open = true;
        assert_eq!(classify(&i), Risk::Unknown);
    }

    #[test]
    fn dialog_verstaerkt_aber_ueberstimmt_nicht() {
        // Ein offener Dialog macht ein harmlos klingendes Label verdaechtig.
        let a = press();
        let mut i = input("AXButton", "OK", &a);
        i.dialog_open = true;
        assert_eq!(classify(&i), Risk::Unknown);

        // Aber ein eindeutig irreversibles Wort bleibt irreversibel — der
        // Dialog darf es nicht zu "unbekannt" abschwaechen.
        let mut j = input("AXButton", "Alle löschen", &a);
        j.dialog_open = true;
        assert_eq!(classify(&j), Risk::Irreversible);
    }

    #[test]
    fn speichern_ohne_undo_ist_unklar() {
        let a = press();
        let mut i = input("AXButton", "Speichern", &a);
        i.undo_available = false;
        assert_eq!(classify(&i), Risk::Unknown);
        i.undo_available = true;
        assert_eq!(classify(&i), Risk::Compensable);
    }

    #[test]
    fn unbekannter_knopf_ist_unklar_und_nicht_spekulierbar() {
        let a = press();
        let r = classify(&input("AXButton", "Foobar", &a));
        assert_eq!(r, Risk::Unknown);
        assert!(!may_speculate(r));
        assert_eq!(decide(r), Decision::Preview);
    }

    #[test]
    fn gate_ist_fail_closed() {
        assert_eq!(decide(Risk::Unknown), Decision::Preview);
        assert_eq!(decide(Risk::Irreversible), Decision::Preview);
        assert!(Risk::Unknown.needs_human());
        assert!(!Risk::Compensable.needs_human());
    }
}
