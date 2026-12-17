//! Session probe with fake inputs only (LS-C). No X connection, no D-Bus, no device, no service
//! start: every answer comes from the fake `Source`, and the fake records each D-Bus call so the
//! tests can check what the probe asked for.
#![cfg(target_os = "linux")]

use std::cell::RefCell;
use std::collections::HashMap;

use monio_native_linux::probe::{
    DbusCall, DbusReply, Decision, EnvSource, Fact, NameOwner, PortalFacts, Source, XOutcome,
    decide, probe,
};
// `Fact`, `NameOwner`, `PortalFacts` and `XOutcome` are used below; `Source` is the trait the fake implements.

type DbusAnswer = Box<dyn Fn(&DbusCall) -> Option<Result<DbusReply, &'static str>>>;

#[derive(Default)]
struct Fake {
    env: HashMap<String, String>,
    x: Option<XOutcome>,
    dbus: Option<DbusAnswer>,
    calls: RefCell<Vec<DbusCall>>,
}

impl Source for Fake {
    fn env(&self, name: &str) -> Option<String> {
        self.env.get(name).cloned()
    }
    fn x_probe(&self) -> Option<XOutcome> {
        self.x.clone()
    }
    fn dbus_call(&self, call: &DbusCall) -> Option<Result<DbusReply, &'static str>> {
        self.calls.borrow_mut().push(call.clone());
        self.dbus.as_ref().and_then(|answer| answer(call))
    }
}

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn x_ok(vendor: &str, extensions: &[&str], untrusted: bool) -> XOutcome {
    XOutcome::Opened {
        vendor: vendor.into(),
        extensions: extensions.iter().map(|e| e.to_string()).collect(),
        untrusted,
    }
}

/// D-Bus answers: NameHasOwner gives `owned`; ScreenCast properties give fixed numbers.
fn portal_answers(owned: Result<bool, &'static str>) -> DbusAnswer {
    Box::new(move |call: &DbusCall| {
        if call.member() == "NameHasOwner" {
            return Some(owned.map(DbusReply::Bool));
        }
        if call.member() == "Get" {
            return Some(Ok(match call.args().get(1).map(String::as_str) {
                Some("version") => DbusReply::U32(5),
                _ => DbusReply::U32(3),
            }));
        }
        None
    })
}

fn only_name_has_owner_and_property_reads(calls: &[DbusCall]) -> bool {
    calls.iter().all(|c| {
        c.member() == "NameHasOwner"
            || (c.member() == "Get" && c.interface() == "org.freedesktop.DBus.Properties")
    })
}

// ---- positive cases: measured facts decide

#[test]
fn plain_x11_with_composite_is_x11() {
    let fake = Fake {
        env: env(&[("XDG_SESSION_TYPE", "x11"), ("DISPLAY", ":0")]),
        x: Some(x_ok(
            "The X.Org Foundation",
            &["Composite", "XFIXES"],
            false,
        )),
        dbus: Some(portal_answers(Ok(false))),
        ..Default::default()
    };
    let facts = probe(&fake);
    assert_eq!(decide(&facts), Decision::X11);
    assert_eq!(facts.env.xdg_session_type.as_deref(), Some("x11"));
    assert!(facts.env.display_set);
}

#[test]
fn untrusted_x_connection_is_flagged_not_hidden() {
    let fake = Fake {
        x: Some(x_ok("The X.Org Foundation", &["Composite"], true)),
        dbus: Some(portal_answers(Ok(false))),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::X11Untrusted);
}

#[test]
fn x_without_composite_claims_no_capture() {
    let fake = Fake {
        x: Some(x_ok("The X.Org Foundation", &["XFIXES"], false)),
        dbus: Some(portal_answers(Ok(false))),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::X11WithoutComposite);
}

#[test]
fn portal_owner_with_failed_x_chooses_portal() {
    let fake = Fake {
        x: Some(XOutcome::Failed("connection refused".into())),
        dbus: Some(portal_answers(Ok(true))),
        ..Default::default()
    };
    let facts = probe(&fake);
    assert_eq!(decide(&facts), Decision::Portal);
    match &facts.portal {
        Fact::Measured(PortalFacts {
            owner,
            screencast_version,
            source_types,
        }) => {
            assert_eq!(*owner, NameOwner::Owned);
            assert_eq!(*screencast_version, Fact::Measured(5));
            assert_eq!(*source_types, Fact::Measured(3));
        }
        other => panic!("portal not measured: {other:?}"),
    }
}

#[test]
fn absent_portal_and_failed_x_is_none() {
    let fake = Fake {
        x: Some(XOutcome::Failed("no display".into())),
        dbus: Some(portal_answers(Ok(false))),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::None);
}

// ---- counterexamples: XWayland and environment clues never claim more than measured

#[test]
fn xwayland_with_portal_owner_is_portal_not_x11() {
    let fake = Fake {
        env: env(&[
            ("XDG_SESSION_TYPE", "wayland"),
            ("WAYLAND_DISPLAY", "wayland-0"),
        ]),
        x: Some(x_ok("XWayland", &["Composite"], false)),
        dbus: Some(portal_answers(Ok(true))),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::Portal);
}

#[test]
fn xwayland_without_portal_is_x_windows_only() {
    let fake = Fake {
        env: env(&[("XDG_SESSION_TYPE", "wayland")]),
        x: Some(x_ok("XWayland", &["Composite"], false)),
        dbus: Some(portal_answers(Ok(false))),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::XWaylandOnly);
}

#[test]
fn xwayland_with_unknown_portal_is_not_determined_not_x_only() {
    let fake = Fake {
        x: Some(x_ok("XWayland", &["Composite"], false)),
        dbus: Some(portal_answers(Err("bus unreachable"))),
        ..Default::default()
    };
    assert!(matches!(decide(&probe(&fake)), Decision::NotDetermined(_)));
}

#[test]
fn environment_clues_alone_decide_nothing() {
    let fake = Fake {
        env: env(&[
            ("DISPLAY", ":0"),
            ("WAYLAND_DISPLAY", "wayland-0"),
            ("XDG_SESSION_TYPE", "x11"),
        ]),
        ..Default::default()
    };
    let facts = probe(&fake);
    assert!(facts.env.display_set && facts.env.wayland_display_set);
    assert_eq!(facts.x, Fact::NotTested);
    assert_eq!(facts.portal, Fact::NotTested);
    assert!(matches!(decide(&facts), Decision::NotDetermined(_)));
}

#[test]
fn empty_display_variables_count_as_unset() {
    let fake = Fake {
        env: env(&[("DISPLAY", ""), ("WAYLAND_DISPLAY", "")]),
        ..Default::default()
    };
    let facts = probe(&fake);
    assert!(!facts.env.display_set);
    assert!(!facts.env.wayland_display_set);
}

#[test]
fn unknown_session_type_is_recorded_and_claims_nothing() {
    let fake = Fake {
        env: env(&[("XDG_SESSION_TYPE", "tty")]),
        ..Default::default()
    };
    let facts = probe(&fake);
    assert_eq!(facts.env.xdg_session_type.as_deref(), Some("tty"));
    assert!(matches!(decide(&facts), Decision::NotDetermined(_)));
}

// ---- unknown: asked, but no usable answer, never "missing"

#[test]
fn unmeasured_x_is_not_determined_not_none() {
    let fake = Fake {
        dbus: Some(portal_answers(Ok(false))),
        ..Default::default()
    };
    let facts = probe(&fake);
    assert_eq!(facts.x, Fact::NotTested);
    assert!(matches!(decide(&facts), Decision::NotDetermined(_)));
    assert_ne!(decide(&facts), Decision::None);
}

#[test]
fn dbus_error_on_name_owner_is_unknown_not_absent() {
    let fake = Fake {
        x: Some(XOutcome::Failed("refused".into())),
        dbus: Some(portal_answers(Err("no bus"))),
        ..Default::default()
    };
    let facts = probe(&fake);
    assert_eq!(facts.portal, Fact::Unknown("no bus"));
    assert!(matches!(decide(&facts), Decision::NotDetermined(_)));
    assert_ne!(decide(&facts), Decision::None);
}

#[test]
fn wrong_property_type_is_unknown_not_a_number() {
    let fake = Fake {
        // Owner present, and every later read answers with a bool where a u32 is expected.
        dbus: Some(Box::new(|_: &DbusCall| Some(Ok(DbusReply::Bool(true))))),
        ..Default::default()
    };
    let facts = probe(&fake);
    match facts.portal {
        Fact::Measured(p) => {
            assert_eq!(
                p.screencast_version,
                Fact::Unknown("unexpected property type")
            );
        }
        other => panic!("portal not measured: {other:?}"),
    }
}

// ---- no start: what the probe asks of the bus

#[test]
fn every_dbus_call_carries_no_auto_start() {
    let fake = Fake {
        x: Some(XOutcome::Failed("refused".into())),
        dbus: Some(portal_answers(Ok(true))),
        ..Default::default()
    };
    let _ = probe(&fake);
    let calls = fake.calls.borrow();
    assert!(
        !calls.is_empty(),
        "the probe must ask the bus when the source tests it"
    );
    assert!(calls.iter().all(DbusCall::no_auto_start));
    assert!(only_name_has_owner_and_property_reads(&calls));
}

#[test]
fn property_is_not_read_when_the_portal_has_no_owner() {
    let fake = Fake {
        dbus: Some(portal_answers(Ok(false))),
        ..Default::default()
    };
    let facts = probe(&fake);
    let calls = fake.calls.borrow();
    assert_eq!(calls.len(), 1, "only NameHasOwner may be asked: {calls:?}");
    assert_eq!(calls[0].member(), "NameHasOwner");
    match facts.portal {
        Fact::Measured(p) => {
            assert_eq!(p.screencast_version, Fact::NotTested);
            assert_eq!(p.source_types, Fact::NotTested);
        }
        other => panic!("portal not measured: {other:?}"),
    }
}

#[test]
fn source_without_dbus_answer_gives_portal_not_tested() {
    let fake = Fake {
        x: Some(XOutcome::Failed("refused".into())),
        dbus: None,
        ..Default::default()
    };
    let facts = probe(&fake);
    assert_eq!(facts.portal, Fact::NotTested);
    assert!(fake.calls.borrow().iter().all(DbusCall::no_auto_start));
    assert!(matches!(decide(&facts), Decision::NotDetermined(_)));
}

#[test]
fn name_has_owner_targets_the_bus_daemon_and_the_portal_name() {
    let call = DbusCall::name_has_owner("org.freedesktop.portal.Desktop");
    assert_eq!(call.destination(), "org.freedesktop.DBus");
    assert_eq!(call.member(), "NameHasOwner");
    assert_eq!(
        call.args(),
        &["org.freedesktop.portal.Desktop".to_string()][..]
    );
}

// ---- the real source makes no connection

#[test]
fn env_source_measures_only_environment_variables() {
    let facts = probe(&EnvSource);
    assert_eq!(facts.x, Fact::NotTested);
    assert_eq!(facts.portal, Fact::NotTested);
}
