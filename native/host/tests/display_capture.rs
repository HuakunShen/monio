#![cfg(feature = "display")]
#![allow(clippy::result_large_err)]
//! Group `display`: list and one-shot capture over a real `monio-host --synthetic` child. SIMULATED provider: a
//! generated PNG whose pixel (x, y) of display D is (x mod 256, y mod 256, tag(D)) in DISPLAY-LOCAL pixels. The REAL
//! ScreenCaptureKit provider (`monio-display-helper`) is NOT RUN here (see swift/Sources/MonioDisplayHelper/README.md).
mod display_support;
use display_support::*;
use monio_native_core::display::synthetic_pixel;
use serde_json::json;

#[test]
fn list_reports_ids_frames_pixels_scale_and_no_names_simulated() {
    let h = host();
    let mut c = session(&h);
    let r = c.call("display.list", json!({})).unwrap();
    assert_eq!(r["simulated"], true, "SIMULATED provider: {r}");
    let ds = r["displays"].as_array().unwrap();
    assert_eq!(ds.len(), 3);
    assert_eq!(ds.iter().filter(|d| d["primary"] == true).count(), 1);
    for d in ds {
        let keys: Vec<&str> = d.as_object().unwrap().keys().map(String::as_str).collect();
        for k in &keys {
            assert!(
                [
                    "displayId",
                    "primary",
                    "scale",
                    "frame",
                    "pixelSize",
                    "approved"
                ]
                .contains(k),
                "unexpected (possibly identifying) key {k}: {d}"
            );
        }
        // pixel size = points * scale
        let (pw, fw) = (
            d["pixelSize"]["w"].as_f64().unwrap(),
            d["frame"]["w"].as_f64().unwrap(),
        );
        assert_eq!(pw, fw * d["scale"].as_f64().unwrap());
        assert_eq!(d["approved"], false);
    }
    // The secondary display sits LEFT of the primary: negative global origin.
    assert!(
        ds.iter()
            .any(|d| d["displayId"] == "2" && d["frame"]["x"].as_f64().unwrap() < 0.0)
    );
    assert_eq!(
        r["regionConvention"],
        "display-local pixels, top-left origin"
    );
}

#[test]
fn whole_small_display_has_the_exact_pattern() {
    let h = host();
    let mut c = session(&h);
    let (v, w, hh, rgb) = shot(&mut c, "3", None);
    assert_eq!((w, hh), (160, 100));
    assert_eq!(v["region"], json!({"x": 0, "y": 0, "w": 160, "h": 100}));
    for (x, y) in [(0, 0), (159, 0), (0, 99), (159, 99), (77, 33)] {
        assert_eq!(px(&rgb, w, x, y), synthetic_pixel(0xC0, x, y));
    }
}

#[test]
fn region_is_display_local_pixels_on_a_retina_display() {
    let h = host();
    let mut c = session(&h);
    // Display 1 is 1440x900 POINTS at scale 2. x = 2000 is past its point width but inside its 2880 pixels: the
    // host takes pixels as given, it does not divide by the scale.
    let (v, w, hh, rgb) = shot(&mut c, "1", Some(region(2000, 1500, 10, 8)));
    assert_eq!((w, hh), (10, 8));
    assert_eq!(v["pixelSize"], json!({"w": 10, "h": 8}));
    assert_eq!(px(&rgb, w, 0, 0), synthetic_pixel(0x40, 2000, 1500));
    assert_eq!(px(&rgb, w, 9, 7), synthetic_pixel(0x40, 2009, 1507));
}

#[test]
fn negative_origin_display_uses_its_own_top_left() {
    let h = host();
    let mut c = session(&h);
    // Display 2's global x is -1920; its region (0,0) is still its own top-left pixel, not a global coordinate.
    let (_, w, _, rgb) = shot(&mut c, "2", Some(region(0, 0, 4, 4)));
    assert_eq!(px(&rgb, w, 0, 0), synthetic_pixel(0x80, 0, 0));
    assert_eq!(px(&rgb, w, 3, 3), synthetic_pixel(0x80, 3, 3));
    // A global-style negative coordinate is not a pixel of the display.
    refusal(
        c.call(
            "display.capture",
            json!({"displayId": "2", "region": region(-1920, 0, 4, 4)}),
        ),
        monio_native_core::error::ErrorCode::BadRequest,
        "regionOutsideDisplay",
    );
}

#[test]
fn last_pixel_region_is_accepted_and_metadata_is_exact() {
    let h = host();
    let mut c = session(&h);
    let (v, w, _, rgb) = shot(&mut c, "2", Some(region(1919, 1079, 1, 1)));
    assert_eq!(px(&rgb, w, 0, 0), synthetic_pixel(0x80, 1919, 1079));
    assert_eq!(v["format"], "png");
    assert_eq!(v["mime"], "image/png");
    assert_eq!(v["simulated"], true);
    assert_eq!(v["provider"], "synthetic");
    let n = monio_native_core::protocol::unb64(v["dataB64"].as_str().unwrap())
        .unwrap()
        .len();
    assert_eq!(v["bytes"], n);
    assert_eq!(v["maxBytes"], 180_000);
}

#[test]
fn describe_lists_the_group_available_with_its_methods() {
    let h = host();
    let mut c = session(&h);
    let d = c.describe().unwrap();
    let g = d["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "display")
        .unwrap()
        .clone();
    assert_eq!(g["state"], "available");
    assert_eq!(g["simulated"], true);
    assert_eq!(g["risk"], "read");
    for m in ["display.list", "display.pick", "display.capture"] {
        assert!(d["methods"].as_array().unwrap().contains(&json!(m)), "{m}");
    }
}
