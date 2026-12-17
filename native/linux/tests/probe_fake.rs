//! Session probe with fake inputs only (LS-C, review 28). No X connection, no D-Bus, no device,
//! no service start: every answer comes from the fake `Source`, which records each D-Bus call so
//! the tests can check what the probe asked for.
//!
//! The X fakes use the values a real server reports: vendor "The X.Org Foundation" for both plain
//! X11 and XWayland (review 28, MF-1). XWayland is recognized by its markers only: the extension
//! `XWAYLAND` and the output name prefix `XWAYLAND`. Portal fakes give a real `AvailableSourceTypes`
//! bit set (monitor 1, window 2).
#![cfg(target_os = "linux")]

use std::cell::RefCell;
use std::collections::HashMap;

use monio_native_linux::probe::{
    DbusCall, DbusReply, Decision, EnvSource, Fact, NameOwner, PORTAL_NAME, PortalFacts, Source,
    XOutcome, decide, probe,
};

const MONITOR: u32 = 1;
const WINDOW: u32 = 2;
const ORG_X: &str = "The X.Org Foundation";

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

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// Plain X11 server on a desktop: Composite, RandR, measured output names.
fn x_plain(outputs: Fact<Vec<String>>) -> XOutcome {
    XOutcome::Opened {
        vendor: ORG_X.into(),
        extensions: names(&["Composite", "RANDR", "XFIXES"]),
        outputs,
        untrusted: false,
    }
}

/// XWayland as a real server reports it: the `XWAYLAND` extension and an `XWAYLAND0` output.
fn x_xwayland() -> XOutcome {
    XOutcome::Opened {
        vendor: ORG_X.into(),
        extensions: names(&["Composite", "RANDR", "XWAYLAND"]),
        outputs: Fact::Measured(names(&["XWAYLAND0"])),
        untrusted: false,
    }
}

/// Portal answers. `owner` is the NameHasOwner reply; `types` is the AvailableSourceTypes reply.
/// The version property always answers 5.
fn portal(
    owner: Result<DbusReply, &'static str>,
    types: Result<DbusReply, &'static str>,
) -> DbusAnswer {
    Box::new(move |call: &DbusCall| match call.member() {
        "NameHasOwner" => Some(owner.clone()),
        "Get" => match call.args().get(1).map(String::as_str) {
            Some("version") => Some(Ok(DbusReply::U32(5))),
            Some("AvailableSourceTypes") => Some(types.clone()),
            _ => None,
        },
        _ => None,
    })
}

/// Portal owned, with a source-type bit set.
fn portal_types(types: u32) -> DbusAnswer {
    portal(Ok(DbusReply::Bool(true)), Ok(DbusReply::U32(types)))
}

/// Portal has no owner on the bus.
fn portal_absent() -> DbusAnswer {
    portal(Ok(DbusReply::Bool(false)), Ok(DbusReply::U32(0)))
}

fn wayland_env() -> HashMap<String, String> {
    env(&[
        ("XDG_SESSION_TYPE", "wayland"),
        ("WAYLAND_DISPLAY", "wayland-0"),
    ])
}

fn x11_env() -> HashMap<String, String> {
    env(&[("XDG_SESSION_TYPE", "x11"), ("DISPLAY", ":0")])
}

// ---- plain X11: measured facts decide

#[test]
fn plain_x11_with_composite_and_outputs_is_x11() {
    let fake = Fake {
        env: x11_env(),
        x: Some(x_plain(Fact::Measured(names(&["HDMI-1", "DP-1"])))),
        dbus: Some(portal_absent()),
        ..Default::default()
    };
    let facts = probe(&fake);
    assert_eq!(decide(&facts), Decision::X11);
    assert!(facts.env.display_set);
}

#[test]
fn untrusted_x_connection_is_flagged_not_hidden() {
    let fake = Fake {
        x: Some(XOutcome::Opened {
            vendor: ORG_X.into(),
            extensions: names(&["Composite"]),
            outputs: Fact::Measured(names(&["HDMI-1"])),
            untrusted: true,
        }),
        dbus: Some(portal_absent()),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::X11Untrusted);
}

#[test]
fn x_without_composite_claims_no_capture() {
    let fake = Fake {
        x: Some(XOutcome::Opened {
            vendor: ORG_X.into(),
            extensions: names(&["XFIXES"]),
            outputs: Fact::Measured(names(&["HDMI-1"])),
            untrusted: false,
        }),
        dbus: Some(portal_absent()),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::X11WithoutComposite);
}

#[test]
fn absent_portal_and_failed_x_is_none() {
    let fake = Fake {
        x: Some(XOutcome::Failed("no display".into())),
        dbus: Some(portal_absent()),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::None);
}

#[test]
fn window_portal_with_failed_x_chooses_portal_and_records_types() {
    let fake = Fake {
        x: Some(XOutcome::Failed("connection refused".into())),
        dbus: Some(portal_types(MONITOR | WINDOW)),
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
            assert_eq!(*source_types, Fact::Measured(MONITOR | WINDOW));
        }
        other => panic!("portal not measured: {other:?}"),
    }
}

// ---- MF-1: XWayland is recognized by its markers, never by the vendor string

#[test]
fn xwayland_with_window_portal_is_portal_not_x11() {
    let fake = Fake {
        env: wayland_env(),
        x: Some(x_xwayland()),
        dbus: Some(portal_types(MONITOR | WINDOW)),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::Portal);
}

#[test]
fn xwayland_with_absent_portal_is_x_windows_only_not_x11() {
    let fake = Fake {
        env: wayland_env(),
        x: Some(x_xwayland()),
        dbus: Some(portal_absent()),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::XWaylandOnly);
}

#[test]
fn xwayland_with_unknown_portal_is_not_determined_not_x11() {
    let fake = Fake {
        env: wayland_env(),
        x: Some(x_xwayland()),
        dbus: Some(portal(Err("bus unreachable"), Ok(DbusReply::U32(0)))),
        ..Default::default()
    };
    assert!(matches!(decide(&probe(&fake)), Decision::NotDetermined(_)));
}

#[test]
fn older_xwayland_without_marker_and_wayland_env_is_not_determined() {
    // No XWAYLAND extension and no output names: XWayland cannot be ruled out.
    let fake = Fake {
        env: wayland_env(),
        x: Some(XOutcome::Opened {
            vendor: ORG_X.into(),
            extensions: names(&["Composite"]),
            outputs: Fact::NotTested,
            untrusted: false,
        }),
        dbus: Some(portal_absent()),
        ..Default::default()
    };
    let decision = decide(&probe(&fake));
    assert!(
        matches!(decision, Decision::NotDetermined(_)),
        "got {decision:?}"
    );
    assert_ne!(decision, Decision::X11);
}

#[test]
fn wayland_hint_with_plain_looking_outputs_is_not_x11() {
    let fake = Fake {
        env: wayland_env(),
        x: Some(x_plain(Fact::Measured(names(&["HDMI-1"])))),
        dbus: Some(portal_absent()),
        ..Default::default()
    };
    assert!(matches!(decide(&probe(&fake)), Decision::NotDetermined(_)));
}

#[test]
fn plain_x11_without_output_names_is_not_determined() {
    let fake = Fake {
        env: x11_env(),
        x: Some(x_plain(Fact::NotTested)),
        dbus: Some(portal_absent()),
        ..Default::default()
    };
    assert!(matches!(decide(&probe(&fake)), Decision::NotDetermined(_)));
}

#[test]
fn vendor_string_alone_never_marks_xwayland() {
    // The vendor text "XWayland" is not a marker. With no other marker and plain outputs, the
    // result follows the other facts and never the vendor.
    let fake = Fake {
        env: x11_env(),
        x: Some(XOutcome::Opened {
            vendor: "XWayland".into(),
            extensions: names(&["Composite"]),
            outputs: Fact::Measured(names(&["HDMI-1"])),
            untrusted: false,
        }),
        dbus: Some(portal_absent()),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::X11);
}

#[test]
fn output_name_marker_alone_marks_xwayland() {
    let fake = Fake {
        env: x11_env(),
        x: Some(XOutcome::Opened {
            vendor: ORG_X.into(),
            extensions: names(&["Composite"]),
            outputs: Fact::Measured(names(&["XWAYLAND0"])),
            untrusted: false,
        }),
        dbus: Some(portal_absent()),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::XWaylandOnly);
}

#[test]
fn extension_marker_alone_marks_xwayland_without_output_names() {
    let fake = Fake {
        x: Some(XOutcome::Opened {
            vendor: ORG_X.into(),
            extensions: names(&["XWAYLAND"]),
            outputs: Fact::NotTested,
            untrusted: false,
        }),
        dbus: Some(portal_absent()),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::XWaylandOnly);
}

// ---- MF-2: the portal provides window capture only when its types say so

#[test]
fn portal_monitor_only_is_without_windows_not_portal() {
    let fake = Fake {
        x: Some(XOutcome::Failed("refused".into())),
        dbus: Some(portal_types(MONITOR)),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::PortalWithoutWindows);
}

#[test]
fn portal_with_no_source_types_is_without_windows_not_portal() {
    let fake = Fake {
        x: Some(XOutcome::Failed("refused".into())),
        dbus: Some(portal_types(0)),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::PortalWithoutWindows);
}

#[test]
fn xwayland_with_monitor_only_portal_is_without_windows() {
    let fake = Fake {
        env: wayland_env(),
        x: Some(x_xwayland()),
        dbus: Some(portal_types(MONITOR)),
        ..Default::default()
    };
    assert_eq!(decide(&probe(&fake)), Decision::PortalWithoutWindows);
}

#[test]
fn portal_source_types_error_is_unknown_not_zero_and_not_portal() {
    let fake = Fake {
        x: Some(XOutcome::Failed("refused".into())),
        dbus: Some(portal(Ok(DbusReply::Bool(true)), Err("property error"))),
        ..Default::default()
    };
    let facts = probe(&fake);
    match &facts.portal {
        Fact::Measured(p) => assert_eq!(p.source_types, Fact::Unknown("property error")),
        other => panic!("portal not measured: {other:?}"),
    }
    assert!(matches!(decide(&facts), Decision::NotDetermined(_)));
}

#[test]
fn portal_source_types_wrong_reply_type_is_not_determined() {
    let fake = Fake {
        x: Some(XOutcome::Failed("refused".into())),
        dbus: Some(portal(Ok(DbusReply::Bool(true)), Ok(DbusReply::Bool(true)))),
        ..Default::default()
    };
    let facts = probe(&fake);
    match &facts.portal {
        Fact::Measured(p) => {
            assert_eq!(p.source_types, Fact::Unknown("unexpected property type"));
        }
        other => panic!("portal not measured: {other:?}"),
    }
    assert!(matches!(decide(&facts), Decision::NotDetermined(_)));
}

#[test]
fn portal_owner_number_reply_is_unknown_and_reads_nothing_more() {
    let fake = Fake {
        x: Some(XOutcome::Failed("refused".into())),
        dbus: Some(portal(Ok(DbusReply::U32(1)), Ok(DbusReply::U32(WINDOW)))),
        ..Default::default()
    };
    let facts = probe(&fake);
    match &facts.portal {
        Fact::Measured(p) => {
            assert!(matches!(p.owner, NameOwner::Unknown(_)));
            assert_eq!(p.source_types, Fact::NotTested);
        }
        other => panic!("portal not measured: {other:?}"),
    }
    assert!(matches!(decide(&facts), Decision::NotDetermined(_)));
    assert_eq!(
        fake.calls.borrow().len(),
        1,
        "only NameHasOwner may be asked"
    );
}

// ---- unknown and not tested: never None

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

#[test]
fn unmeasured_x_is_not_determined_not_none() {
    let fake = Fake {
        dbus: Some(portal_absent()),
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
        dbus: Some(portal(Err("no bus"), Ok(DbusReply::U32(WINDOW)))),
        ..Default::default()
    };
    let facts = probe(&fake);
    assert_eq!(facts.portal, Fact::Unknown("no bus"));
    assert!(matches!(decide(&facts), Decision::NotDetermined(_)));
    assert_ne!(decide(&facts), Decision::None);
}

// ---- no start, and exactly what the probe asks of the bus

#[test]
fn every_dbus_call_carries_no_auto_start() {
    let fake = Fake {
        x: Some(XOutcome::Failed("refused".into())),
        dbus: Some(portal_types(MONITOR | WINDOW)),
        ..Default::default()
    };
    let _ = probe(&fake);
    let calls = fake.calls.borrow();
    assert!(
        !calls.is_empty(),
        "the probe must ask the bus when the source tests it"
    );
    assert!(calls.iter().all(DbusCall::no_auto_start));
}

#[test]
fn property_is_not_read_when_the_portal_has_no_owner() {
    let fake = Fake {
        dbus: Some(portal_absent()),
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
fn owned_portal_reads_exactly_the_two_screencast_properties() {
    let fake = Fake {
        dbus: Some(portal_types(MONITOR | WINDOW)),
        ..Default::default()
    };
    let _ = probe(&fake);
    let calls = fake.calls.borrow();
    assert_eq!(
        calls.len(),
        3,
        "NameHasOwner, version, AvailableSourceTypes: {calls:?}"
    );
    assert_eq!(calls[0].member(), "NameHasOwner");
    assert_eq!(calls[0].destination(), "org.freedesktop.DBus");
    assert_eq!(calls[0].args(), &[PORTAL_NAME.to_string()][..]);
    let reads: Vec<&str> = calls[1..].iter().map(|c| c.args()[1].as_str()).collect();
    assert_eq!(reads, ["version", "AvailableSourceTypes"]);
    for call in &calls[1..] {
        assert_eq!(call.destination(), PORTAL_NAME);
        assert_eq!(call.path(), "/org/freedesktop/portal/desktop");
        assert_eq!(call.interface(), "org.freedesktop.DBus.Properties");
        assert_eq!(call.member(), "Get");
        assert_eq!(call.args()[0], "org.freedesktop.portal.ScreenCast");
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
    let call = DbusCall::name_has_owner(PORTAL_NAME);
    assert_eq!(call.destination(), "org.freedesktop.DBus");
    assert_eq!(call.path(), "/org/freedesktop/DBus");
    assert_eq!(call.interface(), "org.freedesktop.DBus");
    assert_eq!(call.member(), "NameHasOwner");
    assert_eq!(call.args(), &[PORTAL_NAME.to_string()][..]);
}

#[test]
fn env_source_measures_only_environment_variables() {
    let facts = probe(&EnvSource);
    assert_eq!(facts.x, Fact::NotTested);
    assert_eq!(facts.portal, Fact::NotTested);
}
