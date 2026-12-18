#![cfg(unix)]
#[path = "s04_support/mod.rs"]
mod support;

#[cfg(not(feature = "annotation"))]
mod without_annotation {
    use super::support::*;
    use monio_native_core::error::ErrorCode;
    use serde_json::json;

    #[test]
    fn annotation_rpcs_are_refused_as_not_compiled_in() {
        let h = start_host(
            "ann-off",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "screen.annotate",
            ],
        );
        let mut c = client(&h, "ann-off-c");
        c.open_session_with(&["metadata.list", "target.select", "screen.annotate"])
            .unwrap();
        let err = refused(c.call(
            "annotation.draw",
            json!({
                "shape": "rectangle",
                "geometry": { "x": 0.1, "y": 0.1, "w": 0.2, "h": 0.2 }
            }),
        ));
        assert_eq!(err.code, ErrorCode::Unsupported);
        assert_eq!(err.reason.as_deref(), Some("notCompiledIn"));
    }
}

#[cfg(feature = "annotation")]
mod with_annotation {
    use super::support::*;
    use monio_native_core::annotation::{MAX_LASER_HZ, MAX_SHAPES_PER_SESSION};
    use monio_native_core::error::ErrorCode;
    use serde_json::json;
    use std::path::PathBuf;
    use std::thread;
    use std::time::Duration;

    fn swift_build_path() -> PathBuf {
        std::env::var_os("MONIO_SWIFT_BUILD")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/Volumes/Portable2TB/build/swift"))
    }

    fn locate_cursor_helper() -> Option<PathBuf> {
        let root = swift_build_path();
        for arch in [
            "arm64-apple-macosx",
            "x86_64-apple-macosx",
            "out/Products",
            "",
        ] {
            for cfg in ["debug", "release", "Debug", "Release"] {
                let p = if arch.is_empty() {
                    root.join(cfg).join("monio-cursor-helper")
                } else {
                    root.join(arch).join(cfg).join("monio-cursor-helper")
                };
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        None
    }

    #[test]
    fn annotation_session_layer_isolation_limits_and_cleanup() {
        let h = start_host(
            "ann-syn",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "screen.annotate",
            ],
        );

        let desc = client(&h, "ann-desc").describe().unwrap();
        let group = desc["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"] == "annotation")
            .expect("annotation group in describe");
        assert_eq!(group["state"], "available");
        assert_eq!(group["provider"], "synthetic");

        let mut s1 = client(&h, "ann-s1");
        s1.open_session_with(&["metadata.list", "screen.annotate"])
            .unwrap();
        let mut s2 = client(&h, "ann-s2");
        s2.open_session_with(&["metadata.list", "screen.annotate"])
            .unwrap();

        // Draw on s1 & s2 independently.
        let r1 = s1
            .call(
                "annotation.draw",
                json!({
                    "layerId": "plan",
                    "shape": "rectangle",
                    "geometry": { "x": 0.1, "y": 0.2, "w": 0.3, "h": 0.25 },
                    "style": { "color": "#7EAFFF", "strokePt": 3.0, "opacity": 0.9 },
                    "ttlMs": 5000
                }),
            )
            .unwrap();
        let ann1 = r1["annotationId"].as_str().unwrap().to_string();
        assert_eq!(r1["layerId"], "plan");
        assert_eq!(r1["revision"], 1);

        let r2 = s2
            .call(
                "annotation.draw",
                json!({
                    "layerId": "plan",
                    "shape": "arrow",
                    "geometry": { "x1": 0.1, "y1": 0.1, "x2": 0.6, "y2": 0.6 },
                    "ttlMs": 5000
                }),
            )
            .unwrap();
        let ann2 = r2["annotationId"].as_str().unwrap().to_string();

        // Cross-session remove/update is isolated: s2 cannot touch s1's annotation.
        let stolen = s2
            .call("annotation.remove", json!({ "annotationId": ann1 }))
            .unwrap();
        assert_eq!(stolen["removed"], false);

        let update_stolen = refused(s2.call(
            "annotation.update",
            json!({
                "annotationId": ann1,
                "revision": 2,
                "geometry": { "x": 0.2, "y": 0.2, "w": 0.2, "h": 0.2 }
            }),
        ));
        assert_eq!(update_stolen.code, ErrorCode::NotFound);

        // Stale revision rejected cleanly.
        let stale = refused(s1.call(
            "annotation.update",
            json!({
                "annotationId": ann1,
                "revision": 1,
                "geometry": { "x": 0.2, "y": 0.2, "w": 0.2, "h": 0.2 }
            }),
        ));
        assert_eq!(stale.code, ErrorCode::Conflict);
        assert_eq!(stale.reason.as_deref(), Some("staleRevision"));

        // Valid revision update succeeds.
        let upd = s1
            .call(
                "annotation.update",
                json!({
                    "annotationId": ann1,
                    "revision": 2,
                    "geometry": { "x": 0.15, "y": 0.25, "w": 0.35, "h": 0.3 }
                }),
            )
            .unwrap();
        assert_eq!(upd["revision"], 2);

        // Remote TTL ceiling enforced.
        let bad_remote_ttl = refused(s1.call(
            "annotation.draw",
            json!({
                "shape": "rectangle",
                "geometry": { "x": 0.1, "y": 0.1, "w": 0.1, "h": 0.1 },
                "remote": true,
                "ttlMs": 60_000
            }),
        ));
        assert_eq!(bad_remote_ttl.code, ErrorCode::BadRequest);

        // Short TTL expires cleanly.
        let short = s1
            .call(
                "annotation.draw",
                json!({
                    "shape": "ellipse",
                    "geometry": { "x": 0.2, "y": 0.2, "w": 0.2, "h": 0.2 },
                    "ttlMs": 60
                }),
            )
            .unwrap();
        let short_id = short["annotationId"].as_str().unwrap().to_string();
        thread::sleep(Duration::from_millis(120));
        let rm_expired = s1
            .call("annotation.remove", json!({ "annotationId": short_id }))
            .unwrap();
        assert_eq!(rm_expired["removed"], false);

        // Clear layer A leaves layer B intact; session_close leaves s2 intact.
        let layer_b = s1
            .call(
                "annotation.draw",
                json!({
                    "layerId": "keep",
                    "shape": "line",
                    "geometry": { "x1": 0.0, "y1": 0.5, "x2": 1.0, "y2": 0.5 }
                }),
            )
            .unwrap();
        let ann_b = layer_b["annotationId"].as_str().unwrap().to_string();

        let cleared_plan = s1
            .call("annotation.clear", json!({ "layerId": "plan" }))
            .unwrap();
        assert_eq!(cleared_plan["cleared"], 1);
        let check_b = s1
            .call("annotation.remove", json!({ "annotationId": ann_b }))
            .unwrap();
        assert_eq!(check_b["removed"], true);

        // Closing s1 does not clear s2's annotation.
        s1.call("session.close", json!({})).unwrap();
        let check_s2 = s2
            .call("annotation.remove", json!({ "annotationId": ann2 }))
            .unwrap();
        assert_eq!(check_s2["removed"], true);
    }

    #[test]
    fn annotation_enforces_shape_cap_and_laser_rate() {
        let h = start_host(
            "ann-cap",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "screen.annotate",
            ],
        );
        let mut s = client(&h, "ann-cap-s");
        s.open_session_with(&["metadata.list", "screen.annotate"])
            .unwrap();

        for i in 0..MAX_SHAPES_PER_SESSION {
            s.call(
                "annotation.draw",
                json!({
                    "layerId": format!("l{}", i % 2),
                    "shape": "rectangle",
                    "geometry": { "x": 0.05, "y": 0.05, "w": 0.1, "h": 0.1 },
                    "ttlMs": null
                }),
            )
            .unwrap();
        }
        let overflow = refused(s.call(
            "annotation.draw",
            json!({
                "shape": "rectangle",
                "geometry": { "x": 0.05, "y": 0.05, "w": 0.1, "h": 0.1 }
            }),
        ));
        assert_eq!(overflow.code, ErrorCode::ResourceLimit);

        s.call("annotation.clear", json!({})).unwrap();

        // Laser rate ceiling (> MAX_LASER_HZ back-to-back calls should trip ResourceLimit).
        s.call(
            "annotation.pointer",
            json!({ "x": 0.25, "y": 0.25, "layerId": "laser" }),
        )
        .unwrap();
        let mut hit_limit = false;
        for step in 1..=(MAX_LASER_HZ + 5) {
            let res = s.call(
                "annotation.pointer",
                json!({ "x": 0.25 + (step as f64) * 0.01, "y": 0.3, "layerId": "laser" }),
            );
            if res.is_err() {
                let err = refused(res);
                assert_eq!(err.code, ErrorCode::ResourceLimit);
                hit_limit = true;
                break;
            }
        }
        assert!(
            hit_limit,
            "back-to-back laser updates must hit {MAX_LASER_HZ}Hz limit"
        );
    }

    #[test]
    fn unsupported_helper_without_annotation_capability_is_refused() {
        let dir = PathBuf::from(format!(
            "/Volumes/Portable2TB/build/ann-old-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-old-helper.sh");
        std::fs::write(
            &script,
            r#"#!/bin/sh
while IFS= read -r line; do
  id=$(echo "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  echo "{\"id\":${id:-1},\"version\":1,\"capabilities\":[\"cursor\"]}"
done
"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&script).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&script, perms).unwrap();
        }
        let h = start_host(
            "ann-old-h",
            &[
                "--synthetic",
                "--annotation-helper",
                script.to_str().unwrap(),
                "--approve",
                "all",
                "--grant",
                "screen.annotate",
            ],
        );
        let mut c = client(&h, "ann-old-c");
        c.open_session_with(&["metadata.list", "screen.annotate"])
            .unwrap();
        let err = refused(c.call(
            "annotation.draw",
            json!({
                "shape": "rectangle",
                "geometry": { "x": 0.1, "y": 0.1, "w": 0.2, "h": 0.2 }
            }),
        ));
        assert_eq!(err.code, ErrorCode::Unsupported);
        assert_eq!(err.reason.as_deref(), Some("unsupportedHelper"));
        drop(c);
        drop(h);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn real_monio_cursor_helper_annotation_handshake_and_session_cleanup() {
        let Some(helper) = locate_cursor_helper() else {
            eprintln!("skipping real monio-cursor-helper test (helper binary not built yet)");
            return;
        };
        let h = start_host(
            "ann-real",
            &[
                "--synthetic",
                "--annotation-helper",
                helper.to_str().unwrap(),
                "--approve",
                "all",
                "--grant",
                "screen.annotate",
            ],
        );
        let mut s1 = client(&h, "ann-r1");
        s1.open_session_with(&["metadata.list", "screen.annotate"])
            .unwrap();
        let mut s2 = client(&h, "ann-r2");
        s2.open_session_with(&["metadata.list", "screen.annotate"])
            .unwrap();

        let d1 = s1
            .call(
                "annotation.draw",
                json!({
                    "layerId": "plan",
                    "shape": "rectangle",
                    "geometry": { "x": 0.1, "y": 0.1, "w": 0.2, "h": 0.2 },
                    "style": { "color": "#7EAFFF", "strokePt": 4, "opacity": 0.9 },
                    "ttlMs": 5000
                }),
            )
            .unwrap();
        let a1 = d1["annotationId"].as_str().unwrap().to_string();
        let d2 = s2
            .call(
                "annotation.draw",
                json!({
                    "layerId": "plan",
                    "shape": "arrow",
                    "geometry": { "x1": 0.2, "y1": 0.2, "x2": 0.6, "y2": 0.5 },
                    "ttlMs": 5000
                }),
            )
            .unwrap();
        assert!(d2["annotationId"].as_str().is_some());

        let upd = s1
            .call(
                "annotation.update",
                json!({
                    "annotationId": a1,
                    "revision": 2,
                    "geometry": { "x": 0.12, "y": 0.12, "w": 0.25, "h": 0.25 }
                }),
            )
            .unwrap();
        assert_eq!(upd["revision"], 2);

        // Closing s1 removes s1's marks automatically without touching s2.
        s1.call("session.close", json!({})).unwrap();
        let s2_clear = s2.call("annotation.clear", json!({})).unwrap();
        assert_eq!(s2_clear["cleared"], 1);
    }
}
