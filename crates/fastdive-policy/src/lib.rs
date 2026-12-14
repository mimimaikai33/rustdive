//! Anticipatory Policy Tree.
//!
//! Nach AAPT (arXiv:2607.28399): waehrend der Bildschirm ruht, wird ein
//! begrenzter Baum aus Zweigen vorbereitet — jede mit einem beobachtbaren
//! Guard, einer vorautorisierten Aktion und einer Deadline. Kommt ein
//! Ereignis, matcht der Router den neuen Zustand gegen die Guards und fuehrt
//! aus, **ohne ein Token zu generieren**.
//!
//! Die Ablation des Papers ist der Grund, warum der Router hier so nackt ist:
//! nicht die Dekodierzeit war der Engpass, sondern das **Branch-Routing**.
//! Deshalb ist der Router eine Schleife ueber vorgepruefte Praedikate mit
//! einem vorberechneten Kontext — kein Modell, kein Alloc, keine Sortierung
//! pro Aufruf.

use std::collections::HashMap;
use std::time::Instant;

use fastdive_core::{NodeId, Risk, SceneSnapshot};

/// Eine Bedingung, die zur Laufzeit geprueft werden kann.
///
/// Alle Varianten sind bewusst billig: Hash-Vergleich, Mengen-Test,
/// Zaehler-Bereich. Nichts davon braucht einen Modellaufruf.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Guard {
    /// Der Zustand ist exakt derselbe wie beim Aufnehmen.
    ExactHash([u8; 32]),
    /// Der *Bedienzustand* ist derselbe, obwohl sich Pixel bewegt haben.
    /// Das ist der Guard, der einen Scroll ueberlebt.
    IntentHash([u8; 32]),
    /// Ein bestimmter Knoten ist da (z. B. "der Dialog ist offen").
    NodePresent(NodeId),
    /// Ein bestimmter Knoten ist weg (z. B. "der Dialog ist geschlossen").
    NodeAbsent(NodeId),
    /// Die Anzahl Knoten einer Rolle liegt im Bereich. Fuer "3 Ergebnisse
    /// statt 0" oder "Tabellenzahl hat sich geaendert".
    RoleCount {
        role: String,
        min: u16,
        max: u16,
    },
    /// Eine Rolle hat den Fokus. Der billigste Guard fuer Tastatureingaben.
    FocusedRole(String),
}

/// Vorberechneter Blick auf einen Snapshot. Wird EINMAL pro Zustand gebaut
/// und dann von allen Zweigen geteilt.
pub struct Context<'a> {
    exact: [u8; 32],
    intent: [u8; 32],
    ids: HashMap<u64, ()>,
    roles: HashMap<&'a str, u16>,
    focused_role: Option<&'a str>,
}

impl<'a> Context<'a> {
    pub fn build(snapshot: &'a SceneSnapshot) -> Self {
        let mut ids = HashMap::with_capacity(snapshot.nodes.len());
        let mut roles: HashMap<&'a str, u16> = HashMap::with_capacity(24);
        let mut focused_role = None::<&'a str>;

        for n in &snapshot.nodes {
            ids.insert(n.id.0, ());
            *roles.entry(n.role.as_str()).or_insert(0) += 1;
            if n.focused && focused_role.is_none() {
                focused_role = Some(n.role.as_str());
            }
        }

        Self {
            exact: snapshot.hash,
            intent: snapshot.intent,
            ids,
            roles,
            focused_role,
        }
    }
}

impl Guard {
    fn holds(&self, ctx: &Context) -> bool {
        match self {
            Guard::ExactHash(h) => &ctx.exact == h,
            Guard::IntentHash(h) => &ctx.intent == h,
            Guard::NodePresent(id) => ctx.ids.contains_key(&id.0),
            Guard::NodeAbsent(id) => !ctx.ids.contains_key(&id.0),
            Guard::RoleCount { role, min, max } => {
                let c = ctx.roles.get(role.as_str()).copied().unwrap_or(0);
                c >= *min && c <= *max
            }
            Guard::FocusedRole(role) => ctx.focused_role == Some(role.as_str()),
        }
    }
}

/// Was passiert, wenn der Guard haelt.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Effect {
    /// Einen Knoten druecken.
    Press(NodeId),
    /// In ein Feld schreiben.
    Type { target: NodeId, text: String },
    /// Fokus setzen.
    Focus(NodeId),
    /// Nichts tun — ein Zweig, der das Ereignis bewusst schluckt.
    Ignore,
}

/// Ein vorbereiteter Zweig.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Branch {
    pub name: String,
    /// Alle Guards muessen halten.
    pub guards: Vec<Guard>,
    pub effect: Effect,
    /// Vorab bewertetes Risiko. Ein irreversibler Zweig wird nie
    /// spekulativ ausgefuehrt, sondern zeigt eine Vorschau.
    pub risk: Risk,
    /// Nach dieser Zeit ist der Zweig veraltet und wird uebersprungen.
    pub deadline_ms: u64,
    /// Wie oft er gegriffen hat. Grundlage fuer die Routing-Trefferquote.
    pub hits: u32,
}

impl Branch {
    pub fn new(name: impl Into<String>, effect: Effect, risk: Risk) -> Self {
        Self {
            name: name.into(),
            guards: Vec::new(),
            effect,
            risk,
            deadline_ms: 30_000,
            hits: 0,
        }
    }

    pub fn guarded(mut self, guard: Guard) -> Self {
        self.guards.push(guard);
        self
    }

    pub fn within(mut self, ms: u64) -> Self {
        self.deadline_ms = ms;
        self
    }

    pub fn is_expired(&self, age_ms: u64) -> bool {
        age_ms > self.deadline_ms
    }

    pub fn matches(&self, ctx: &Context) -> bool {
        // Bewusst ohne Iterator-Kette: eine for-Schleife mit fruehem Ausstieg
        // ist hier messbar schneller und lesbarer.
        for g in &self.guards {
            if !g.holds(ctx) {
                return false;
            }
        }
        true
    }
}

/// Was der Router entschieden hat.
pub struct Routed<'a> {
    pub branch: Option<&'a Branch>,
    pub index: Option<usize>,
}

/// Ein Baum aus Zweigen, in Prioritaetsreihenfolge.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct PolicyTree {
    branches: Vec<Branch>,
    built_at_ms: u128,
}

impl PolicyTree {
    pub fn new() -> Self {
        Self {
            branches: Vec::new(),
            built_at_ms: now_ms(),
        }
    }

    /// Reihenfolge ist Prioritaet: der erste passende Zweig gewinnt.
    pub fn push(&mut self, branch: Branch) {
        self.branches.push(branch);
    }

    pub fn len(&self) -> usize {
        self.branches.len()
    }

    pub fn is_empty(&self) -> bool {
        self.branches.is_empty()
    }

    pub fn age_ms(&self) -> u64 {
        now_ms().saturating_sub(self.built_at_ms) as u64
    }

    pub fn branches(&self) -> &[Branch] {
        &self.branches
    }

    /// Findet den ersten nicht abgelaufenen Zweig, dessen Guards halten.
    ///
    /// Das ist der heisse Pfad des ganzen Systems. Er darf kein Modell
    /// anfassen und nicht allokieren.
    pub fn route(&self, ctx: &Context, age_ms: u64) -> Routed<'_> {
        for (i, b) in self.branches.iter().enumerate() {
            if b.is_expired(age_ms) {
                continue;
            }
            if b.matches(ctx) {
                return Routed {
                    branch: Some(b),
                    index: Some(i),
                };
            }
        }
        Routed {
            branch: None,
            index: None,
        }
    }

    /// Wie `route`, zaehlt aber den Treffer mit. Fuer die Messung der
    /// Routing-Trefferquote, die das Paper als kausalen Engpass nennt.
    pub fn route_and_count(&mut self, ctx: &Context, age_ms: u64) -> Routed<'_> {
        let mut hit = None;
        for (i, b) in self.branches.iter().enumerate() {
            if b.is_expired(age_ms) {
                continue;
            }
            if b.matches(ctx) {
                hit = Some(i);
                break;
            }
        }
        match hit {
            Some(i) => {
                self.branches[i].hits += 1;
                Routed {
                    branch: self.branches.get(i),
                    index: Some(i),
                }
            }
            None => Routed {
                branch: None,
                index: None,
            },
        }
    }

    /// Wie viele Zweige greifen wuerden — fuer Diagnose und zum Erkennen von
    /// Mehrdeutigkeit (mehr als einer heisst: die Guards trennen nicht).
    pub fn matching(&self, ctx: &Context, age_ms: u64) -> usize {
        self.branches
            .iter()
            .filter(|b| !b.is_expired(age_ms) && b.matches(ctx))
            .count()
    }
}

fn now_ms() -> u128 {
    // Die Uhr ist hier nur fuer Deadlines da, nicht fuer Messungen.
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Wie lange ein Routing gedauert hat. Immer gemessen, nie geschaetzt.
pub struct Timing {
    pub checked: usize,
    pub elapsed_us: f64,
}

impl PolicyTree {
    /// Routet und misst. Fuer Benchmarks und fuer das Gate-Log.
    pub fn route_timed(&self, ctx: &Context, age_ms: u64) -> (Routed<'_>, Timing) {
        let t0 = Instant::now();
        let r = self.route(ctx, age_ms);
        let checked = r.index.map(|i| i + 1).unwrap_or(self.branches.len());
        (
            r,
            Timing {
                checked,
                elapsed_us: t0.elapsed().as_secs_f64() * 1_000_000.0,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastdive_core::{DisplayInfo, Node, Platform, Rect};

    fn node(role: &str, label: &str, path: &[u32], x: f64, focused: bool) -> Node {
        Node {
            id: NodeId::derive("app", "win", role, label, path),
            role: role.into(),
            subrole: String::new(),
            label: label.into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(x, 100.0, 80.0, 24.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused,
        }
    }

    fn snapshot(nodes: Vec<Node>) -> SceneSnapshot {
        SceneSnapshot::seal(
            Platform::MacOs,
            Some(DisplayInfo {
                physical_w: 3024,
                physical_h: 1964,
                scale: fastdive_core::Scale::new(2.0),
            }),
            nodes,
        )
    }

    #[test]
    fn exakter_guard_greift_nur_bei_gleichem_zustand() {
        let s = snapshot(vec![node("AXButton", "Weiter", &[0], 10.0, false)]);
        let ctx = Context::build(&s);

        let mut tree = PolicyTree::new();
        tree.push(
            Branch::new("weiter", Effect::Press(s.nodes[0].id), Risk::Reversible)
                .guarded(Guard::ExactHash(s.hash)),
        );

        assert!(tree.route(&ctx, 0).branch.is_some());

        let other = snapshot(vec![node("AXButton", "Zurueck", &[0], 10.0, false)]);
        let ctx2 = Context::build(&other);
        assert!(tree.route(&ctx2, 0).branch.is_none());
    }

    #[test]
    fn intent_guard_ueberlebt_einen_scroll() {
        let before = snapshot(vec![node("AXButton", "Weiter", &[0], 100.0, false)]);
        let after = snapshot(vec![node("AXButton", "Weiter", &[0], 120.0, false)]);
        assert_ne!(before.hash, after.hash, "exakter Hash muss kippen");

        let mut tree = PolicyTree::new();
        tree.push(
            Branch::new("weiter", Effect::Press(before.nodes[0].id), Risk::Reversible)
                .guarded(Guard::IntentHash(before.intent)),
        );

        let ctx = Context::build(&after);
        assert!(tree.route(&ctx, 0).branch.is_some(), "Intent-Guard muss halten");
    }

    #[test]
    fn abgelaufene_zweige_werden_uebersprungen() {
        let s = snapshot(vec![node("AXButton", "OK", &[0], 10.0, false)]);
        let ctx = Context::build(&s);

        let mut tree = PolicyTree::new();
        tree.push(
            Branch::new("ok", Effect::Press(s.nodes[0].id), Risk::Reversible)
                .guarded(Guard::ExactHash(s.hash))
                .within(100),
        );

        assert!(tree.route(&ctx, 50).branch.is_some());
        assert!(tree.route(&ctx, 5_000).branch.is_none());
    }

    #[test]
    fn prioritaet_ist_die_einfuegereihenfolge() {
        let s = snapshot(vec![node("AXButton", "OK", &[0], 10.0, false)]);
        let ctx = Context::build(&s);

        let mut tree = PolicyTree::new();
        tree.push(Branch::new("spezifisch", Effect::Ignore, Risk::Reversible).guarded(Guard::ExactHash(s.hash)));
        tree.push(Branch::new("allgemein", Effect::Ignore, Risk::Reversible));

        assert_eq!(tree.route(&ctx, 0).branch.unwrap().name, "spezifisch");
    }

    #[test]
    fn node_present_und_absent() {
        let n = node("AXButton", "Loeschen", &[0], 10.0, false);
        let s = snapshot(vec![n.clone()]);
        let ctx = Context::build(&s);

        let mut tree = PolicyTree::new();
        tree.push(Branch::new("dialog", Effect::Ignore, Risk::Unknown).guarded(Guard::NodePresent(n.id)));
        assert!(tree.route(&ctx, 0).branch.is_some());

        let mut tree2 = PolicyTree::new();
        tree2.push(Branch::new("weg", Effect::Ignore, Risk::Reversible).guarded(Guard::NodeAbsent(n.id)));
        assert!(tree2.route(&ctx, 0).branch.is_none());
    }

    #[test]
    fn role_count_und_fokus() {
        let s = snapshot(vec![
            node("AXTextField", "", &[0], 10.0, true),
            node("AXButton", "OK", &[1], 10.0, false),
            node("AXButton", "Abbrechen", &[2], 10.0, false),
        ]);
        let ctx = Context::build(&s);

        let mut tree = PolicyTree::new();
        tree.push(
            Branch::new("zwei knoepfe", Effect::Ignore, Risk::Reversible).guarded(Guard::RoleCount {
                role: "AXButton".into(),
                min: 2,
                max: 2,
            }),
        );
        tree.push(
            Branch::new("tippen", Effect::Ignore, Risk::Compensable)
                .guarded(Guard::FocusedRole("AXTextField".into())),
        );

        assert_eq!(tree.route(&ctx, 0).branch.unwrap().name, "zwei knoepfe");
        assert_eq!(tree.matching(&ctx, 0), 2);
    }

    #[test]
    fn router_haelt_das_millisekunden_budget() {
        // Der Router ist der kausale Engpass laut AAPT. 64 Zweige gegen einen
        // realistischen Baum muessen deutlich unter einer Millisekunde bleiben.
        let nodes: Vec<Node> = (0..300)
            .map(|i| {
                node(
                    if i % 7 == 0 { "AXButton" } else { "AXStaticText" },
                    &format!("Element {i}"),
                    &[i as u32],
                    (i % 40) as f64 * 20.0,
                    i == 0,
                )
            })
            .collect();
        let s = snapshot(nodes);
        let ctx = Context::build(&s);

        let mut tree = PolicyTree::new();
        for i in 0..64 {
            tree.push(
                Branch::new(format!("zweig {i}"), Effect::Ignore, Risk::Reversible)
                    .guarded(Guard::RoleCount {
                        role: "AXButton".into(),
                        min: 100,
                        max: 200,
                    })
                    .guarded(Guard::NodeAbsent(NodeId(u64::MAX - i))),
            );
        }
        // Der letzte greift.
        tree.push(Branch::new("treffer", Effect::Ignore, Risk::Reversible));

        let (r, timing) = tree.route_timed(&ctx, 0);
        assert_eq!(r.branch.unwrap().name, "treffer");
        assert!(
            timing.elapsed_us < 200.0,
            "Routing dauerte {:.1} us — Budget ist 200 us",
            timing.elapsed_us
        );
    }

    #[test]
    fn treffer_werden_gezaehlt() {
        let s = snapshot(vec![node("AXButton", "OK", &[0], 10.0, false)]);
        let ctx = Context::build(&s);

        let mut tree = PolicyTree::new();
        tree.push(Branch::new("ok", Effect::Ignore, Risk::Reversible));
        for _ in 0..3 {
            tree.route_and_count(&ctx, 0);
        }
        assert_eq!(tree.branches()[0].hits, 3);
    }

    #[test]
    fn leerer_baum_routet_nicht() {
        let s = snapshot(vec![node("AXButton", "OK", &[0], 10.0, false)]);
        let ctx = Context::build(&s);
        let tree = PolicyTree::new();
        assert!(tree.is_empty());
        assert!(tree.route(&ctx, 0).branch.is_none());
    }
}
