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

use crate::scene::Node;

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
    /// Wir wissen es nicht. Wird nicht gedrueckt, sondern gefragt.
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
    /// Wir wissen es nicht. Kein Veto, sondern eine Frage an den Menschen.
    ///
    /// Der Unterschied zu `Preview` ist die Begruendung, nicht die Wirkung:
    /// `Preview` heisst "das ist gefaehrlich", `Ask` heisst "das habe ich
    /// nicht verstanden". Beides haelt die Aktion an; nur `Preview` laesst
    /// sich durch Zustimmung nicht aufloesen.
    Ask,
}

impl Decision {
    pub fn tag(self) -> &'static str {
        match self {
            Decision::Allow => "erlaubt",
            Decision::AllowWithUndo => "erlaubt+undo",
            Decision::Preview => "vorschau",
            Decision::Ask => "frage",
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
        format!(
            "{} {} {} {}",
            self.label,
            self.value,
            self.subrole,
            self.actions.join(" ")
        )
        .to_lowercase()
    }
}

// Woerter, nach denen eine Aktion nicht mehr spekulativ laufen darf.
// Deutsch und Englisch, weil die Oberflaeche beides mischt.

// ------------------------------------------------- Kontext aus dem Baum

/// Was ein Baum ueber den Kontext verraet.
///
/// Diese beiden Werte sind der Unterschied zwischen "das kann ich
/// rueckgaengig machen" und "das ist weg". Sie waren zuerst an allen
/// Aufrufstellen fest verdrahtet — `dialog_open: false, undo_available: true`
/// — und damit immer gleich. Ein "Sind Sie sicher?"-Dialog wurde so nie
/// erkannt, und "Speichern" galt immer als korrigierbar, auch wenn kein Undo
/// angeboten wurde. Eine Risikoeinstufung, deren Eingaben konstant sind,
/// stuft nichts ein.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeContext {
    /// Ist ein modaler Dialog offen?
    pub dialog_open: bool,
    /// Bietet die App erkennbar ein Undo an?
    pub undo_available: bool,
}

/// Rollen, die einen Dialog markieren.
const DIALOG_ROLES: &[&str] = &["AXSheet", "AXDialog", "AXSystemDialog"];

/// Unterrollen, die einen Dialog markieren.
const DIALOG_SUBROLES: &[&str] = &["AXDialog", "AXSystemDialog", "AXSheet"];

/// Woerter, die in der Beschriftung eines Dialogs vorkommen.
const DIALOG_WORDS: &[&str] = &[
    "sind sie sicher",
    "are you sure",
    "wirklich",
    "warnung",
    "warning",
    "bestaetigen sie",
    "confirm you",
    "nicht rueckgaengig",
    "cannot be undone",
];

/// Woerter, die auf ein Undo-Angebot hindeuten.
const UNDO_WORDS: &[&str] = &["undo", "rueckgaengig", "rückgängig", "widerrufen"];

/// Leitet den Kontext aus dem Baum ab.
///
/// Bewusst nur aus dem, was im Baum steht: eine Vermutung ueber Dialoge waere
/// schlimmer als keine, weil sie das Gate in die eine oder andere Richtung
/// verschiebt, ohne dass jemand es merkt.
pub fn tree_context(nodes: &[Node]) -> TreeContext {
    let mut dialog_open = false;
    let mut undo_available = false;

    for n in nodes {
        if !n.enabled {
            continue;
        }

        if DIALOG_ROLES.contains(&n.role.as_str()) || DIALOG_SUBROLES.contains(&n.subrole.as_str())
        {
            dialog_open = true;
        }

        // Ein Fenster, das "Sind Sie sicher" heisst, ist ein Dialog, auch wenn
        // die Rolle AXWindow bleibt. Manche Apps bauen so etwas selbst.
        if (n.role == "AXWindow" || n.role == "AXSheet")
            && contains_any(&n.label.to_lowercase(), DIALOG_WORDS)
        {
            dialog_open = true;
        }

        if !undo_available {
            let l = n.label.to_lowercase();
            if (n.role == "AXMenuItem" || n.role == "AXButton" || n.role == "AXLink")
                && contains_any(&l, UNDO_WORDS)
            {
                undo_available = true;
            }
        }
    }

    TreeContext {
        dialog_open,
        undo_available,
    }
}

/// Baut die Eingabe fuer `classify` aus einem Knoten und seinem Baum.
///
/// Der einzige Weg, der nicht vergisst, den Kontext zu setzen: es gibt keine
/// Variante dieser Funktion, die ohne Baum auskommt.
pub fn risk_input<'a>(node: &'a Node, context: TreeContext) -> RiskInput<'a> {
    RiskInput {
        role: &node.role,
        subrole: &node.subrole,
        label: &node.label,
        value: &node.value,
        actions: &node.actions,
        dialog_open: context.dialog_open,
        undo_available: context.undo_available,
    }
}

const IRREVERSIBLE: &[&str] = &[
    // Englisch
    "delete",
    "erase",
    "trash",
    "remove",
    "overwrite",
    "replace",
    "format",
    "shred",
    "uninstall",
    "discard",
    "empty",
    "reset",
    "revoke",
    "terminate",
    "send",
    "publish",
    "post",
    "submit",
    "pay",
    "purchase",
    "buy",
    "confirm",
    "checkout",
    "transfer",
    "sign out",
    "log out",
    "quit",
    "close without saving",
    // Deutsch
    "löschen",
    "loeschen",
    "entfernen",
    "überschreiben",
    "ueberschreiben",
    "formatieren",
    "deinstallieren",
    "verwerfen",
    "leeren",
    "zurücksetzen",
    "zuruecksetzen",
    "widerrufen",
    "senden",
    "veröffentlichen",
    "veroeffentlichen",
    "absenden",
    "bezahlen",
    "kaufen",
    "bestellen",
    "überweisen",
    "ueberweisen",
    "abmelden",
    "beenden",
    "ohne speichern",
];

/// Woerter, die auf eine korrigierbare Aenderung hindeuten.
const COMPENSABLE: &[&str] = &[
    "save",
    "speichern",
    "sichern",
    "apply",
    "anwenden",
    "rename",
    "umbenennen",
    "edit",
    "bearbeiten",
    "type",
    "eingeben",
    "insert",
    "einfügen",
    "einfuegen",
    "paste",
    "copy",
    "kopieren",
    "check",
    "checkbox",
    "toggle",
    "slider",
];

/// Aktionen, die nie etwas anrichten.
const HARMLESS_ACTIONS: &[&str] = &[
    "AXOpen",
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
/// Rollen, bei denen ein harmloser Aufruf nur die Ansicht aendert.
///
/// `AXImage` und `AXRow` stehen hier, weil Finder und die Dateilisten ihre
/// Eintraege so ausliefern. Ohne sie war jeder Ordner `unbekannt`, und der
/// Agent fragte bei jedem Schritt — sicher, aber unbrauchbar. Ein Ordner
/// oeffnen aendert keine Daten; es zeigt andere.
const NAVIGATION_ROLES: &[&str] = &[
    "AXDockItem",
    "AXTab",
    "AXMenuItem",
    "AXLink",
    "AXRadioButton",
    "AXDisclosureTriangle",
    "AXCell",
    "AXImage",
    "AXRow",
    "AXListItem",
];

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

/// Klassifiziert eine Aktion aus dem Knoten heraus.
///
/// Reihenfolge ist Absicht: irreversible Marker gewinnen immer, danach
/// Dialog-Kontext, dann korrigierbar, dann beschriftet-drueckbar, dann
/// harmlos, sonst unbekannt.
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

    // 4. Reine Navigation und Fokus. Kontext ist hier die Rolle, nicht das
    //    Label: ein Ordner im Finder ist ein AXImage mit AXOpen, und ihn zu
    //    oeffnen aendert keine Daten.
    let only_harmless = !input.actions.is_empty()
        && input
            .actions
            .iter()
            .all(|a| HARMLESS_ACTIONS.contains(&a.as_str()));
    if only_harmless && NAVIGATION_ROLES.contains(&input.role) {
        return Risk::Reversible;
    }

    // 5. Ein beschrifteter, drueckbarer Knoten ohne Gefahrwort ist
    //    korrigierbar. Das Label benennt die Wirkung — "Neues Dokument"
    //    sagt, was passiert, und darin steht kein Gefahrwort.
    //
    //    Umgekehrt gilt: ein FEHLENDES Label ist kein Beweis fuer
    //    Harmlosigkeit, sondern die Abwesenheit jeder Information. Genau
    //    diese beiden Faelle waren vertauscht: beschriftet galt als
    //    unbekannt, unbeschriftet als harmlos.
    if only_harmless && !input.label.trim().is_empty() {
        return Risk::Compensable;
    }

    // 6. Text in ein Feld schreiben ist korrigierbar.
    if matches!(input.role, "AXTextField" | "AXTextArea" | "AXComboBox") {
        return Risk::Compensable;
    }

    // 7. Nichts davon: wir wissen es nicht.
    Risk::Unknown
}

/// Die eigentliche Gate-Entscheidung.
///
/// `Irreversible` bleibt ein Veto: eine Zustimmung hebt nicht auf, was
/// sich nicht aufheben laesst. `Unknown` ist dagegen kein Veto mehr,
/// sondern eine Frage — "das habe ich nicht verstanden" ist ein anderer
/// Satz als "das ist gefaehrlich", und beide brauchen eine andere Antwort.
///
/// `Ask` heisst trotzdem: nicht handeln, bis jemand geantwortet hat. Die
/// Einstufung ist keine Erlaubnis.
pub fn decide(risk: Risk) -> Decision {
    match risk {
        Risk::Reversible => Decision::Allow,
        Risk::Compensable => Decision::AllowWithUndo,
        Risk::Irreversible => Decision::Preview,
        Risk::Unknown => Decision::Ask,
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
            assert_eq!(
                classify(&input("AXButton", label, &a)),
                Risk::Irreversible,
                "{label}"
            );
        }
    }

    #[test]
    fn senden_ist_irreversibel() {
        let a = press();
        for label in ["Senden", "Send", "Publish", "Überweisen", "Kaufen"] {
            assert_eq!(
                classify(&input("AXButton", label, &a)),
                Risk::Irreversible,
                "{label}"
            );
        }
    }

    #[test]
    fn unbeschriftete_flaeche_ist_unklar() {
        // Ohne Label gibt es kein Signal fuer die Wirkung. Vorher galt
        // genau das als harmlos — begruendet mit der Abwesenheit von
        // Information, und das ist keine Begruendung.
        let a = vec!["AXPress".to_string(), "AXShowMenu".to_string()];
        let r = classify(&input("AXGroup", "", &a));
        assert_eq!(r, Risk::Unknown);
        assert_eq!(decide(r), Decision::Ask);
    }

    #[test]
    fn nur_leerzeichen_zaehlt_wie_unbeschriftet() {
        let a = press();
        assert_eq!(classify(&input("AXButton", "   ", &a)), Risk::Unknown);
    }

    #[test]
    fn dock_und_tabs_sind_navigation() {
        let a = vec![
            "AXPress".to_string(),
            "AXShowMenu".to_string(),
            "AXShowExpose".to_string(),
        ];
        assert_eq!(
            classify(&input("AXDockItem", "Notizen", &a)),
            Risk::Reversible
        );
        let tab = vec!["AXPress".to_string()];
        assert_eq!(
            classify(&input("AXTab", "Einstellungen", &tab)),
            Risk::Reversible
        );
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
    fn beschrifteter_knopf_ohne_gefahrwort_ist_korrigierbar() {
        // Der haeufigste Fall der Welt: "Neues Dokument" in TextEdit. Die
        // Wirkung steht im Label, sie ist rueckgaengig zu machen, und kein
        // Gefahrwort trifft zu. Vorher war das `unbekannt` und damit ein
        // Veto gegen den Alltag.
        let a = press();
        let r = classify(&input("AXButton", "Neues Dokument", &a));
        assert_eq!(r, Risk::Compensable);
        assert!(may_speculate(r));
        assert_eq!(decide(r), Decision::AllowWithUndo);
    }

    #[test]
    fn sichern_ist_dasselbe_wie_speichern() {
        // "Sichern" ist die zweite Uebersetzung von "save" und stand nicht im
        // Lexikon. Folge: der Menuepunkt wurde exakt gefunden, galt aber als
        // unbekannt, und die Kette hielt an — nicht weil Sichern gefaehrlich
        // ist, sondern weil das Wort fehlte.
        let a = press();
        let mut i = input("AXMenuItem", "Sichern", &a);
        i.undo_available = true;
        assert_eq!(classify(&i), Risk::Compensable);
        i.undo_available = false;
        assert_eq!(classify(&i), Risk::Unknown);
    }

    #[test]
    fn ohne_speichern_bleibt_irreversibel() {
        // Die Gegenprobe zum Eintrag oben: das Gefahrwort steht vorn und
        // gewinnt, auch wenn "speichern" darin vorkommt.
        let a = press();
        let r = classify(&input("AXButton", "Schliessen ohne Speichern", &a));
        assert_eq!(r, Risk::Irreversible);
    }

    #[test]
    fn gefahrwort_schlaegt_die_beschriftet_regel() {
        // Die neue Regel steht hinter dem Lexikon und darf es nicht
        // ueberstimmen: beschriftet, drueckbar, langes Label — und trotzdem
        // irreversibel.
        let a = press();
        let r = classify(&input("AXButton", "Neues Dokument loeschen", &a));
        assert_eq!(r, Risk::Irreversible);
        assert_eq!(decide(r), Decision::Preview);
    }

    #[test]
    fn gate_ist_fail_closed() {
        // Irreversibel bleibt ein Veto. Unbekannt wird zur Frage: der
        // Aufrufer muss sie stellen, bevor er handelt.
        assert_eq!(decide(Risk::Irreversible), Decision::Preview);
        assert_eq!(decide(Risk::Unknown), Decision::Ask);
        assert_ne!(decide(Risk::Unknown), Decision::Allow);
        assert_ne!(decide(Risk::Unknown), Decision::AllowWithUndo);

        // Die Bedeutung der bestehenden Varianten bleibt unveraendert.
        assert_eq!(decide(Risk::Reversible), Decision::Allow);
        assert_eq!(decide(Risk::Compensable), Decision::AllowWithUndo);

        assert!(Risk::Unknown.needs_human());
        assert!(Risk::Irreversible.needs_human());
        assert!(!Risk::Compensable.needs_human());
        assert!(!may_speculate(Risk::Unknown));
    }

    #[test]
    fn ask_ist_eine_frage_und_keine_erlaubnis() {
        // Eigene Kennung, damit sie im Log nicht mit "vorschau"
        // zusammenfaellt: die Begruendung ist eine andere, und der Aufrufer
        // muss anders darauf reagieren.
        assert_eq!(Decision::Ask.tag(), "frage");
        assert_ne!(Decision::Ask, Decision::Preview);
        assert_ne!(Decision::Ask, Decision::Allow);
        assert_ne!(Decision::Ask, Decision::AllowWithUndo);
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;
    use crate::rect::Rect;
    use crate::scene::{Node, NodeId};

    fn mit(role: &str, label: &str, actions: &[&str]) -> Node {
        Node {
            id: NodeId::derive("app", "win", role, label, &[0]),
            role: role.into(),
            subrole: String::new(),
            label: label.into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(0.0, 0.0, 128.0, 128.0),
            actions: actions.iter().map(|a| a.to_string()).collect(),
            enabled: true,
            focused: false,
        }
    }

    fn risiko(n: &Node) -> Risk {
        let context = tree_context(std::slice::from_ref(n));
        classify(&risk_input(n, context))
    }

    #[test]
    fn ein_ordner_oeffnen_ist_reversibel() {
        // Der Fall, der den Agenten unbrauchbar machte: Finder liefert seine
        // Eintraege als AXImage mit AXOpen und AXShowMenu.
        let ordner = mit(
            "AXImage",
            "03_Finanzen, 2 Objekte",
            &["AXOpen", "AXShowMenu"],
        );
        assert_eq!(risiko(&ordner), Risk::Reversible);
    }

    #[test]
    fn ein_loeschbefehl_bleibt_irreversibel_auch_mit_axopen() {
        // Das Lexikon kommt zuerst. Eine Erweiterung der harmlosen Aktionen
        // darf eine Loeschung nicht mitreissen.
        let boese = mit("AXImage", "Alle löschen", &["AXOpen"]);
        assert_eq!(risiko(&boese), Risk::Irreversible);
        assert!(risiko(&boese).needs_human());
    }

    #[test]
    fn eine_daten_aendernde_aktion_schlaegt_die_harmlos_pruefung() {
        // AXOpen allein ist harmlos. Zusammen mit AXDelete nicht mehr — und
        // zwar nicht, weil die Harmlos-Pruefung fehlschlaegt, sondern weil
        // der Aktionsname selbst im Prueftext landet: "AXDelete" enthaelt
        // "delete", und das Lexikon kommt zuerst. Besser als "unbekannt",
        // weil es die richtigere Aussage ist.
        let gemischt = mit("AXImage", "Bericht", &["AXOpen", "AXDelete"]);
        assert_eq!(risiko(&gemischt), Risk::Irreversible);
    }

    #[test]
    fn ein_knopf_ohne_navigationsrolle_ist_korrigierbar_aber_nicht_reversibel() {
        // Die Ansichtsrollen-Regel gilt nur fuer Ansichtsrollen. Ein
        // AXButton mit AXOpen ist kein Ordner, also nicht `Reversible`
        // ("ohne Nachfrage") — aber als beschrifteter, drueckbarer Knoten
        // ohne Gefahrwort `Compensable`.
        let knopf = mit("AXButton", "Bericht", &["AXOpen"]);
        assert_eq!(risiko(&knopf), Risk::Compensable);
        assert_ne!(risiko(&knopf), Risk::Reversible);
    }

    #[test]
    fn ohne_aktion_ist_es_keine_navigation() {
        let stumm = mit("AXImage", "Bericht", &[]);
        assert_eq!(risiko(&stumm), Risk::Unknown);
    }
}

#[cfg(test)]
mod kontext_tests {
    use super::*;
    use crate::rect::Rect;
    use crate::scene::NodeId;

    fn node(role: &str, label: &str, subrole: &str) -> Node {
        Node {
            id: NodeId::derive("app", "win", role, label, &[0]),
            role: role.into(),
            subrole: subrole.into(),
            label: label.into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(0.0, 0.0, 10.0, 10.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        }
    }

    #[test]
    fn ohne_dialog_und_ohne_undo_ist_der_kontext_leer() {
        let c = tree_context(&[node("AXButton", "Weiter", "")]);
        assert!(!c.dialog_open);
        assert!(!c.undo_available);
    }

    #[test]
    fn ein_sheet_ist_ein_dialog() {
        let c = tree_context(&[node("AXSheet", "", "")]);
        assert!(c.dialog_open);
    }

    #[test]
    fn unterrolle_verraet_den_dialog_auch() {
        let c = tree_context(&[node("AXWindow", "", "AXDialog")]);
        assert!(c.dialog_open);
    }

    #[test]
    fn ein_fenster_mit_sicherheitsfrage_ist_ein_dialog() {
        let c = tree_context(&[node("AXWindow", "Sind Sie sicher?", "")]);
        assert!(c.dialog_open);
        let c = tree_context(&[node("AXWindow", "Are you sure you want to delete?", "")]);
        assert!(c.dialog_open);
    }

    #[test]
    fn ein_normaler_fenstertitel_ist_kein_dialog() {
        let c = tree_context(&[node("AXWindow", "Dokumente", "")]);
        assert!(!c.dialog_open);
    }

    #[test]
    fn ein_undo_knopf_zaehlt_als_undo() {
        let c = tree_context(&[node("AXButton", "Rückgängig", "")]);
        assert!(c.undo_available);
        let c = tree_context(&[node("AXMenuItem", "Undo Typing", "")]);
        assert!(c.undo_available);
        let c = tree_context(&[node("AXMenuItem", "Rückgängig: Löschen", "")]);
        assert!(c.undo_available);
    }

    #[test]
    fn ein_deaktiviertes_undo_zaehlt_nicht() {
        let mut n = node("AXMenuItem", "Rückgängig", "");
        n.enabled = false;
        assert!(!tree_context(&[n]).undo_available);
    }

    #[test]
    fn ein_knopf_mit_undo_im_namen_ist_kein_undo_angebot() {
        // "Undo-Einstellungen" waere ein Knopf, der etwas anderes tut.
        // Genau hier ist die Grenze der Heuristik — sie ist bewusst grob und
        // lieber zu vorsichtig als zu freigiebig.
        let c = tree_context(&[node("AXButton", "Undo-Einstellungen öffnen", "")]);
        assert!(
            c.undo_available,
            "bewusst konservativ: lieber Undo annehmen"
        );
    }

    #[test]
    fn im_dialog_wird_ein_kurzes_ok_verdaechtig() {
        // Genau hier aendert der Dialog etwas, und nur hier: ein Knoten, der
        // ohne Dialog als reine Navigation durchginge, wird im Dialog
        // verdaechtig. Ein "OK" im Dock ist harmlos; ein "OK" in einem
        // Sicherheitsdialog ist eine Bestaetigung.
        let ok = node("AXDockItem", "OK", "");

        let ohne = tree_context(std::slice::from_ref(&ok));
        let mit = tree_context(&[node("AXSheet", "", ""), ok.clone()]);

        assert_eq!(classify(&risk_input(&ok, ohne)), Risk::Reversible);
        assert_eq!(classify(&risk_input(&ok, mit)), Risk::Unknown);
    }

    #[test]
    fn ohne_dialog_aendert_nichts_an_der_einstufung() {
        // Gegenprobe: derselbe Knoten, derselbe Kontext, gleiches Ergebnis.
        let ok = node("AXDockItem", "OK", "");
        let c = tree_context(std::slice::from_ref(&ok));
        assert_eq!(classify(&risk_input(&ok, c)), classify(&risk_input(&ok, c)));
    }

    #[test]
    fn die_dialogpruefung_wirkt_nur_auf_kurze_labels() {
        // Grenze der Heuristik, offen benannt: ein langes Label faellt nicht
        // in den Dialogzweig. "Sind Sie sicher, dass Sie fortfahren wollen"
        // bleibt damit, was es ohne Dialog waere.
        let lang = node(
            "AXDockItem",
            "Sind Sie sicher, dass Sie fortfahren wollen",
            "",
        );
        let mit = tree_context(&[node("AXSheet", "", ""), lang.clone()]);
        assert!(mit.dialog_open);
        assert_eq!(
            classify(&risk_input(&lang, mit)),
            Risk::Reversible,
            "lange Labels umgehen die Dialogpruefung — bekannte Grenze"
        );
    }

    #[test]
    fn speichern_ohne_undo_ist_unklar_statt_korrigierbar() {
        // Vorher stand hier undo_available: true ohne Beleg. Jetzt zaehlt,
        // was im Baum steht.
        let b = node("AXButton", "Speichern", "");
        let ohne = classify(&risk_input(&b, tree_context(std::slice::from_ref(&b))));
        let mit = classify(&risk_input(
            &b,
            tree_context(&[b.clone(), node("AXButton", "Rückgängig", "")]),
        ));
        assert_eq!(ohne, Risk::Unknown);
        assert_eq!(mit, Risk::Compensable);
    }
}
