//! Group `ui-tree` (cargo feature `ui-tree`): accessibility tree of ONE approved window as a snapshot with element
//! tokens `<snapshotId>:<n>`. A new snapshot of a window replaces the session's previous snapshot of that window; a
//! token of a replaced snapshot is refused (`staleTarget` + reason `staleElementToken`), an unknown or foreign token
//! is `notFound` + reason `unknownElementToken` (no detail: another session's ids are never confirmed).
//! Platform providers implement [`UiTreeProvider`]; [`SyntheticUiTree`] is SIMULATED.
use crate::error::{ErrorCode, RpcError};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

pub const DEFAULT_MAX_DEPTH: u32 = 32;
pub const MAX_MAX_DEPTH: u32 = 64;
pub const DEFAULT_MAX_ELEMENTS: usize = 500;
pub const MAX_MAX_ELEMENTS: usize = 2000;
/// Longest label, value, or URL kept per element (characters).
pub const MAX_TEXT: usize = 512;
pub const MAX_SUBROLE: usize = 64;
pub const MAX_ACTIONS: usize = 64;
pub const MAX_ACTION_LEN: usize = 64;
/// Live snapshots per session (one per window normally); the oldest beyond this is replaced.
pub const MAX_LIVE_PER_SESSION: usize = 16;
const MAX_REPLACED: usize = 1024;

/// Three-state security classification of a UI element.
/// Fail-closed invariant: both `Secure` and `Unknown` redact value/url/settable and refuse input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum SecureState {
    /// Positively confirmed password / secure text field.
    Secure,
    /// Positively confirmed non-secure element.
    NotSecure,
    /// Security status could not be determined (AX error or missing wire field): fail closed.
    #[default]
    Unknown,
}

impl SecureState {
    /// True for both `Secure` and `Unknown` (fail-closed).
    pub fn is_protected(self) -> bool {
        !matches!(self, Self::NotSecure)
    }

    /// Parses wire fields fail-closed: missing, invalid, or conflicting flags never coerce to `NotSecure`.
    pub fn from_wire(secure_state: Option<&str>, secure_bool: Option<bool>) -> Self {
        let by_state = match secure_state {
            Some("secure") => Some(Self::Secure),
            Some("notSecure") => Some(Self::NotSecure),
            Some("unknown") => Some(Self::Unknown),
            Some(_) => return Self::Unknown,
            None => None,
        };
        match (by_state, secure_bool) {
            (Some(Self::Secure), _) => Self::Secure,
            (Some(Self::Unknown), _) => Self::Unknown,
            (Some(Self::NotSecure), Some(true)) => Self::Secure,
            (Some(Self::NotSecure), _) => Self::NotSecure,
            (None, Some(true)) => Self::Secure,
            (None, Some(false)) => Self::NotSecure,
            (None, None) => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UiElement {
    /// 0 for the window itself; children are one deeper (pre-order list).
    pub depth: u32,
    pub role: String,
    pub label: Option<String>,
    pub value: Option<String>,
    /// x, y, width, height in global display points.
    pub frame: [f64; 4],
    /// The element offers at least one action (press, increment, ...).
    pub actionable: bool,
    /// Three-state security status: `Secure` and `Unknown` never expose value/url or accept text input.
    pub secure: SecureState,
    /// Optional AX subrole (e.g. `AXSearchField`, `AXCloseButton`).
    pub subrole: Option<String>,
    /// Available AX action names (e.g. `["AXPress", "AXShowMenu"]`).
    pub actions: Vec<String>,
    /// Whether `kAXValueAttribute` is settable (omitted when protected or unsupported).
    pub settable: Option<bool>,
    /// Per-element `kAXFocusedAttribute`, when reported.
    pub focused: Option<bool>,
    /// Per-element `kAXSelectedAttribute`, when reported.
    pub selected: Option<bool>,
    /// Element URL (`kAXURLAttribute`), when present and element is confirmed `NotSecure`.
    pub url: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct UiTree {
    /// Pre-order: an element's parent is the nearest earlier element one level up.
    pub elements: Vec<UiElement>,
    /// Some elements were left out (depth or element limit, or the provider's time budget).
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct UiLimits {
    pub max_depth: u32,
    pub max_elements: usize,
}

impl UiLimits {
    /// Clamp caller-supplied limits to the host's bounds.
    pub fn clamp(max_depth: Option<u64>, max_elements: Option<u64>) -> Self {
        Self {
            max_depth: max_depth
                .map(|d| d.clamp(0, MAX_MAX_DEPTH as u64) as u32)
                .unwrap_or(DEFAULT_MAX_DEPTH),
            max_elements: max_elements
                .map(|n| n.clamp(1, MAX_MAX_ELEMENTS as u64) as usize)
                .unwrap_or(DEFAULT_MAX_ELEMENTS),
        }
    }
}

pub trait UiTreeProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn is_simulated(&self) -> bool;
    /// Tree of the window with this native id (the capture provider's source id). Must refuse, never prompt, when
    /// the OS permission is missing (`consentNeeded`), and should honour `limits` itself to bound OS work.
    fn snapshot(&self, window_id: &str, limits: UiLimits) -> Result<UiTree, RpcError>;
}

/// Host-side enforcement of the limits and text caps, whatever the provider returned.
pub fn enforce(mut t: UiTree, l: UiLimits) -> UiTree {
    let before = t.elements.len();
    t.elements.retain(|e| e.depth <= l.max_depth);
    if t.elements.len() > l.max_elements {
        t.elements.truncate(l.max_elements);
    }
    t.truncated |= t.elements.len() != before;
    let cap = |s: &mut Option<String>| {
        if let Some(v) = s
            && v.chars().count() > MAX_TEXT
        {
            *v = v.chars().take(MAX_TEXT).collect();
        }
    };
    for e in &mut t.elements {
        if e.secure.is_protected() {
            e.value = None; // secure or unknown-security value never leaves the host
            e.url = None;
            e.settable = None;
        }
        cap(&mut e.label);
        cap(&mut e.value);
        cap(&mut e.url);
        if let Some(sr) = &mut e.subrole
            && sr.chars().count() > MAX_SUBROLE
        {
            *sr = sr.chars().take(MAX_SUBROLE).collect();
        }
        e.actions.truncate(MAX_ACTIONS);
        for a in &mut e.actions {
            if a.chars().count() > MAX_ACTION_LEN {
                *a = a.chars().take(MAX_ACTION_LEN).collect();
            }
        }
        e.actionable |= !e.actions.is_empty();
        e.role = e.role.chars().take(64).collect();
    }
    t
}

/// Index of each element's parent in a pre-order list (None for roots).
pub fn parents(els: &[UiElement]) -> Vec<Option<usize>> {
    let mut stack: Vec<usize> = Vec::new();
    els.iter()
        .enumerate()
        .map(|(i, e)| {
            while stack.last().is_some_and(|&p| els[p].depth >= e.depth) {
                stack.pop();
            }
            let p = stack.last().copied();
            stack.push(i);
            p
        })
        .collect()
}

/// A fixture node for the SIMULATED provider.
#[derive(Debug, Clone)]
pub struct FixtureNode {
    pub role: &'static str,
    pub label: Option<String>,
    pub value: Option<String>,
    pub frame: [f64; 4],
    pub actionable: bool,
    pub secure: SecureState,
    pub subrole: Option<String>,
    pub actions: Vec<String>,
    pub settable: Option<bool>,
    pub focused: Option<bool>,
    pub selected: Option<bool>,
    pub url: Option<String>,
    pub children: Vec<FixtureNode>,
}

fn node(
    role: &'static str,
    label: &str,
    frame: [f64; 4],
    children: Vec<FixtureNode>,
) -> FixtureNode {
    FixtureNode {
        role,
        label: (!label.is_empty()).then(|| label.to_string()),
        value: None,
        frame,
        actionable: matches!(role, "AXButton" | "AXTextField" | "AXRow"),
        secure: SecureState::NotSecure,
        subrole: None,
        actions: match role {
            "AXButton" => vec!["AXPress".into()],
            _ => vec![],
        },
        settable: match role {
            "AXTextField" => Some(true),
            _ => None,
        },
        focused: None,
        selected: None,
        url: None,
        children,
    }
}

/// Pre-order flatten with the limits applied (a node past max depth or the element cap is not emitted).
pub fn flatten(root: &FixtureNode, l: UiLimits) -> UiTree {
    let mut t = UiTree::default();
    let mut stack = vec![(root, 0u32)];
    while let Some((n, d)) = stack.pop() {
        if t.elements.len() >= l.max_elements {
            t.truncated = true;
            break;
        }
        t.elements.push(UiElement {
            depth: d,
            role: n.role.into(),
            label: n.label.clone(),
            value: n.value.clone(),
            frame: n.frame,
            secure: n.secure,
            actionable: n.actionable,
            subrole: n.subrole.clone(),
            actions: n.actions.clone(),
            settable: n.settable,
            focused: n.focused,
            selected: n.selected,
            url: n.url.clone(),
        });
        if !n.children.is_empty() {
            if d >= l.max_depth {
                t.truncated = true;
                continue;
            }
            for c in n.children.iter().rev() {
                stack.push((c, d + 1));
            }
        }
    }
    t
}

/// SIMULATED trees for the synthetic windows A, B, C (see `SyntheticProvider::lab`). C is a long list (122 elements,
/// depth 3) for limit tests.
pub struct SyntheticUiTree {
    pub trees: Mutex<HashMap<String, FixtureNode>>,
}

impl SyntheticUiTree {
    pub fn lab() -> Self {
        let mut counter = node(
            "AXStaticText",
            "Counter",
            [100.0, 200.0, 80.0, 20.0],
            vec![],
        );
        counter.value = Some("0".into());
        let mut name = node("AXTextField", "Name", [100.0, 230.0, 160.0, 22.0], vec![]);
        name.value = Some(String::new());
        let mut password = node(
            "AXTextField",
            "Password",
            [100.0, 260.0, 160.0, 22.0],
            vec![],
        );
        password.secure = SecureState::Secure;
        password.subrole = Some("AXSecureTextField".into());
        password.value = Some("hunter2".into()); // must never be returned
        let a = node(
            "AXWindow",
            "Window A",
            [80.0, 100.0, 320.0, 240.0],
            vec![
                node(
                    "AXToolbar",
                    "",
                    [80.0, 128.0, 320.0, 32.0],
                    vec![
                        node("AXButton", "Blue", [90.0, 132.0, 60.0, 24.0], vec![]),
                        node("AXButton", "Green", [160.0, 132.0, 60.0, 24.0], vec![]),
                    ],
                ),
                counter,
                name,
                password,
            ],
        );
        let b = node(
            "AXWindow",
            "Window B",
            [440.0, 100.0, 320.0, 240.0],
            vec![node("AXButton", "OK", [600.0, 300.0, 60.0, 24.0], vec![])],
        );
        let rows = (0..60)
            .map(|i| {
                let y = 130.0 + 18.0 * i as f64;
                node(
                    "AXRow",
                    "",
                    [800.0, y, 320.0, 18.0],
                    vec![node(
                        "AXStaticText",
                        &format!("Row {i}"),
                        [804.0, y, 200.0, 18.0],
                        vec![],
                    )],
                )
            })
            .collect();
        let c = node(
            "AXWindow",
            "Window C",
            [800.0, 100.0, 320.0, 240.0],
            vec![node("AXList", "Items", [800.0, 128.0, 320.0, 212.0], rows)],
        );
        Self {
            trees: Mutex::new(HashMap::from([
                ("A".to_string(), a),
                ("B".to_string(), b),
                ("C".to_string(), c),
            ])),
        }
    }
}

impl UiTreeProvider for SyntheticUiTree {
    fn name(&self) -> &'static str {
        "synthetic"
    }
    fn is_simulated(&self) -> bool {
        true
    }
    fn snapshot(&self, window_id: &str, l: UiLimits) -> Result<UiTree, RpcError> {
        let t = self.trees.lock().unwrap();
        let root = t.get(window_id).ok_or_else(|| {
            RpcError::new(ErrorCode::StaleTarget, "ui.snapshot", "window has no tree")
                .next("targets.list")
        })?;
        Ok(flatten(root, l))
    }
}

struct Snap {
    session: String,
    target: String,
    max_depth: u32,
    elements: Arc<Vec<UiElement>>,
}

/// A resolved element token: what an action needs to find the same element again.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub target: String,
    pub index: usize,
    /// The depth limit the snapshot was taken with (a provider re-walks with it to reach `index`).
    pub max_depth: u32,
    pub element: UiElement,
}

#[derive(Default)]
struct St {
    live: HashMap<String, Snap>,
    /// (session, target) -> current snapshot id.
    current: HashMap<(String, String), String>,
    /// Per session, live snapshot ids oldest first (bounded by MAX_LIVE_PER_SESSION).
    by_session: HashMap<String, VecDeque<String>>,
    /// Replaced snapshot id -> session, remembered (bounded) so a stale token is told apart from an unknown one.
    replaced: HashMap<String, String>,
    replaced_order: VecDeque<String>,
}

/// Session-bound snapshot store. Snapshot ids are random (unguessable) and never reused.
#[derive(Default)]
pub struct SnapshotStore {
    st: Mutex<St>,
    /// `<hostId>.` prefix of snapshot ids, so element tokens are host-scoped (empty only in unit tests).
    id_prefix: String,
}

impl SnapshotStore {
    /// A store whose snapshot ids (and so element tokens `<hostId>.<snap>:<i>`) are scoped to one host process.
    pub fn with_prefix(host_id: &str) -> Self {
        Self {
            st: Default::default(),
            id_prefix: format!("{host_id}."),
        }
    }
}

fn stale() -> RpcError {
    RpcError::new(
        ErrorCode::StaleTarget,
        "ui.element",
        "element token belongs to a replaced snapshot",
    )
    .reason("staleElementToken")
    .next("ui.snapshot")
}
fn unknown() -> RpcError {
    RpcError::new(ErrorCode::NotFound, "ui.element", "unknown element token")
        .reason("unknownElementToken")
        .next("ui.snapshot")
}

impl St {
    fn retire(&mut self, id: &str) {
        if let Some(s) = self.live.remove(id) {
            self.current.retain(|_, cur| cur != id);
            if let Some(q) = self.by_session.get_mut(&s.session) {
                q.retain(|x| x != id);
            }
            self.replaced.insert(id.to_string(), s.session);
            self.replaced_order.push_back(id.to_string());
            while self.replaced_order.len() > MAX_REPLACED {
                if let Some(old) = self.replaced_order.pop_front() {
                    self.replaced.remove(&old);
                }
            }
        }
    }
}

impl SnapshotStore {
    /// Store a new snapshot of `target` for `session`; returns its id and the ids it replaced.
    pub fn insert(
        &self,
        session: &str,
        target: &str,
        max_depth: u32,
        elements: Vec<UiElement>,
    ) -> (String, Vec<String>) {
        let id = format!("{}{}", self.id_prefix, crate::protocol::random_hex(8));
        let mut st = self.st.lock().unwrap();
        let mut replaced = Vec::new();
        if let Some(old) = st
            .current
            .get(&(session.to_string(), target.to_string()))
            .cloned()
        {
            st.retire(&old);
            replaced.push(old);
        }
        while st
            .by_session
            .get(session)
            .is_some_and(|q| q.len() >= MAX_LIVE_PER_SESSION)
        {
            let oldest = st.by_session.get_mut(session).unwrap().pop_front().unwrap();
            st.retire(&oldest);
            replaced.push(oldest);
        }
        st.live.insert(
            id.clone(),
            Snap {
                session: session.into(),
                target: target.into(),
                max_depth,
                elements: Arc::new(elements),
            },
        );
        st.current
            .insert((session.into(), target.into()), id.clone());
        st.by_session
            .entry(session.into())
            .or_default()
            .push_back(id.clone());
        (id, replaced)
    }

    /// Resolve `<snapshotId>:<n>` for `session`: (target ref, element index, element).
    pub fn resolve(&self, session: &str, token: &str) -> Result<Resolved, RpcError> {
        let (sid, n) = token.split_once(':').ok_or_else(unknown)?;
        let n: usize = n.parse().map_err(|_| unknown())?;
        let st = self.st.lock().unwrap();
        if let Some(s) = st.live.get(sid).filter(|s| s.session == session) {
            let e = s.elements.get(n).ok_or_else(unknown)?;
            return Ok(Resolved {
                target: s.target.clone(),
                index: n,
                max_depth: s.max_depth,
                element: e.clone(),
            });
        }
        if st.replaced.get(sid).is_some_and(|s| s == session) {
            return Err(stale());
        }
        Err(unknown())
    }

    /// Drop everything of a session that ended (its tokens become unknown).
    pub fn forget_session(&self, session: &str) {
        let mut st = self.st.lock().unwrap();
        st.live.retain(|_, s| s.session != session);
        st.current.retain(|(s, _), _| s != session);
        st.by_session.remove(session);
        st.replaced.retain(|_, s| s != session);
        let keep: std::collections::HashSet<String> = st.replaced.keys().cloned().collect();
        st.replaced_order.retain(|id| keep.contains(id));
    }

    pub fn live_count(&self) -> usize {
        self.st.lock().unwrap().live.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(depth: u32) -> UiElement {
        UiElement {
            depth,
            role: "AXGroup".into(),
            label: None,
            value: None,
            frame: [0.0; 4],
            actionable: false,
            secure: SecureState::NotSecure,
            subrole: None,
            actions: vec![],
            settable: None,
            focused: None,
            selected: None,
            url: None,
        }
    }

    #[test]
    fn secure_state_fail_closed_parsing_and_redaction() {
        assert_eq!(
            SecureState::from_wire(Some("secure"), Some(false)),
            SecureState::Secure
        );
        assert_eq!(
            SecureState::from_wire(Some("unknown"), Some(false)),
            SecureState::Unknown
        );
        assert_eq!(
            SecureState::from_wire(Some("notSecure"), Some(true)),
            SecureState::Secure
        );
        assert_eq!(
            SecureState::from_wire(Some("garbage"), Some(false)),
            SecureState::Unknown
        );
        assert_eq!(SecureState::from_wire(None, None), SecureState::Unknown);
        assert_eq!(
            SecureState::from_wire(None, Some(true)),
            SecureState::Secure
        );
        assert_eq!(
            SecureState::from_wire(None, Some(false)),
            SecureState::NotSecure
        );
        assert_eq!(
            SecureState::from_wire(Some("notSecure"), None),
            SecureState::NotSecure
        );
        assert!(SecureState::Secure.is_protected());
        assert!(SecureState::Unknown.is_protected());
        assert!(!SecureState::NotSecure.is_protected());

        let mut sec = el(0);
        sec.secure = SecureState::Secure;
        sec.value = Some("pw-secret".into());
        sec.url = Some("https://secret.example/token".into());
        sec.settable = Some(true);

        let mut unk = el(0);
        unk.secure = SecureState::Unknown;
        unk.value = Some("maybe-secret".into());
        unk.url = Some("https://unknown.example/token".into());
        unk.settable = Some(true);

        let mut ok = el(0);
        ok.secure = SecureState::NotSecure;
        ok.value = Some("hello".into());
        ok.url = Some("https://example.com".into());
        ok.settable = Some(true);

        let out = enforce(
            UiTree {
                elements: vec![sec, unk, ok],
                truncated: false,
            },
            UiLimits::clamp(None, None),
        );
        assert_eq!(out.elements[0].value, None);
        assert_eq!(out.elements[0].url, None);
        assert_eq!(out.elements[0].settable, None);
        assert_eq!(out.elements[1].value, None);
        assert_eq!(out.elements[1].url, None);
        assert_eq!(out.elements[1].settable, None);
        assert_eq!(out.elements[2].value.as_deref(), Some("hello"));
        assert_eq!(out.elements[2].url.as_deref(), Some("https://example.com"));
        assert_eq!(out.elements[2].settable, Some(true));
    }

    #[test]
    fn replace_makes_old_tokens_stale_and_foreign_tokens_unknown() {
        let s = SnapshotStore::default();
        let (a, r) = s.insert("s1", "t1", 32, vec![el(0), el(1)]);
        assert!(r.is_empty());
        assert!(s.resolve("s1", &format!("{a}:1")).is_ok());
        let e = s.resolve("s1", &format!("{a}:2")).unwrap_err();
        assert_eq!(e.reason.as_deref(), Some("unknownElementToken"));
        let e = s.resolve("s2", &format!("{a}:0")).unwrap_err();
        assert_eq!(
            e.reason.as_deref(),
            Some("unknownElementToken"),
            "other session"
        );
        let (b, r) = s.insert("s1", "t1", 32, vec![el(0)]);
        assert_eq!(r, vec![a.clone()]);
        let e = s.resolve("s1", &format!("{a}:0")).unwrap_err();
        assert_eq!(e.code, ErrorCode::StaleTarget);
        assert_eq!(e.reason.as_deref(), Some("staleElementToken"));
        assert!(s.resolve("s1", &format!("{b}:0")).is_ok());
        // Another window's snapshot does not replace this one.
        let (_c, r) = s.insert("s1", "t2", 32, vec![el(0)]);
        assert!(r.is_empty());
        assert!(s.resolve("s1", &format!("{b}:0")).is_ok());
        for bad in ["", "x", "x:y", ":0", &format!("{b}:-1")] {
            assert_eq!(
                s.resolve("s1", bad).unwrap_err().reason.as_deref(),
                Some("unknownElementToken"),
                "{bad}"
            );
        }
        s.forget_session("s1");
        assert_eq!(s.live_count(), 0);
        assert_eq!(
            s.resolve("s1", &format!("{a}:0"))
                .unwrap_err()
                .reason
                .as_deref(),
            Some("unknownElementToken")
        );
    }

    #[test]
    fn live_snapshots_per_session_are_bounded() {
        let s = SnapshotStore::default();
        let first = s.insert("s", "w0", 32, vec![el(0)]).0;
        for i in 1..=MAX_LIVE_PER_SESSION {
            s.insert("s", &format!("w{i}"), 32, vec![el(0)]);
        }
        assert_eq!(s.live_count(), MAX_LIVE_PER_SESSION);
        assert_eq!(
            s.resolve("s", &format!("{first}:0"))
                .unwrap_err()
                .reason
                .as_deref(),
            Some("staleElementToken")
        );
    }

    #[test]
    fn limits_and_parents() {
        let p = SyntheticUiTree::lab();
        let full = p.snapshot("C", UiLimits::clamp(None, None)).unwrap();
        assert_eq!(full.elements.len(), 122);
        assert!(!full.truncated);
        let few = p.snapshot("C", UiLimits::clamp(None, Some(10))).unwrap();
        assert_eq!(few.elements.len(), 10);
        assert!(few.truncated);
        let shallow = p.snapshot("C", UiLimits::clamp(Some(1), None)).unwrap();
        assert_eq!(shallow.elements.len(), 2);
        assert!(shallow.truncated);
        let a = p.snapshot("A", UiLimits::clamp(None, None)).unwrap();
        assert_eq!(
            parents(&a.elements),
            vec![None, Some(0), Some(1), Some(1), Some(0), Some(0), Some(0)]
        );
        let mut long = a.clone();
        long.elements[4].value = Some("x".repeat(5000));
        let long = enforce(long, UiLimits::clamp(Some(1), None));
        assert!(long.truncated, "depth-2 buttons dropped");
        assert!(long.elements.iter().all(|e| e.depth <= 1));
        assert_eq!(
            long.elements
                .iter()
                .find(|e| e.role == "AXStaticText")
                .unwrap()
                .value
                .as_ref()
                .unwrap()
                .len(),
            MAX_TEXT
        );
    }
}
