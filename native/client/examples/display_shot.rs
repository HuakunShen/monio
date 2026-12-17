//! One-shot display screenshot (group `display`, capability `screen.display.read`, design 19 `capture.display`, G7).
//!
//! Start a host with the group compiled in (SIMULATED here; for the REAL macOS path replace `--synthetic` with
//! `--helper <monio-capture-helper> --display-helper <monio-display-helper>`; the owner must have granted Screen
//! Recording to that helper, the host never asks):
//!   cargo build -p monio-native-host --features display --bins
//!   monio-host --runtime-dir /Volumes/Portable2TB/tmp/monio-rt --synthetic --approve all --grant screen.display.read
//! then:
//!   cargo run -p monio-native-client --example display_shot -- RUNTIME_DIR [--display ID] [--region X,Y,W,H] \
//!       [--format png|jpeg] [--out FILE.png]
//! It lists the displays (ids, frames in points, pixel sizes, scale), approves the chosen display through the
//! host's consent model (`display.pick`), captures the region and writes the image to `--out` (nothing is written
//! without `--out`; the host itself never writes the screenshot anywhere).
//!
//! REGION CONVENTION: `X,Y,W,H` are whole PIXELS of that display's bitmap, local to the display, origin at its
//! TOP-LEFT (y grows downward), independent of where the display sits in the desktop. On a 2x display the pixel
//! size is twice the point size. A region not fully inside the display is refused (`regionOutsideDisplay`), never clamped.
use monio_native_client::{Client, ClientError};
use serde_json::{Value, json};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut a = std::env::args().skip(1);
    let dir = PathBuf::from(a.next().ok_or("usage: display_shot RUNTIME_DIR [--display ID] [--region X,Y,W,H] [--format png|jpeg] [--out FILE]")?);
    let (mut display, mut region, mut format, mut out) =
        (None, "0,0,64,64".to_string(), "png".to_string(), None);
    while let Some(f) = a.next() {
        let v = a.next().ok_or(format!("{f} needs a value"))?;
        match f.as_str() {
            "--display" => display = Some(v),
            "--region" => region = v,
            "--format" => format = v,
            "--out" => out = Some(PathBuf::from(v)),
            _ => return Err(format!("unknown argument {f}").into()),
        }
    }
    let mut c = Client::connect(&dir, "display-shot-example")?;
    let r = c.call(
        "session.open",
        json!({"request": ["metadata.list", "target.select", "screen.display.read"]}),
    )?;
    println!(
        "granted {} deniedReasons {}",
        r["granted"], r["deniedReasons"]
    );
    let list = c.call("display.list", json!({}))?;
    for d in list["displays"].as_array().cloned().unwrap_or_default() {
        println!(
            "display {} primary={} frame(points)={} pixelSize={} scale={}",
            d["displayId"], d["primary"], d["frame"], d["pixelSize"], d["scale"]
        );
    }
    let id = match display {
        Some(d) => d,
        None => list["displays"][0]["displayId"]
            .as_str()
            .ok_or("no displays")?
            .to_string(),
    };
    let n: Vec<u64> = region
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    if n.len() != 4 {
        return Err("--region needs X,Y,W,H".into());
    }
    let refused = |what: &str, e: ClientError| -> Box<dyn std::error::Error> {
        match e {
            ClientError::Rpc(r) => {
                format!("{what} refused: {:?} reason={:?}", r.code, r.reason).into()
            }
            e => e.into(),
        }
    };
    c.call("display.pick", json!({"displayId": id}))
        .map_err(|e| refused("display.pick", e))?;
    let shot: Value = c
        .call(
            "display.capture",
            json!({"displayId": id, "region": {"x": n[0], "y": n[1], "w": n[2], "h": n[3]},
                "format": format, "maxBytes": 180_000}),
        )
        .map_err(|e| refused("display.capture", e))?;
    let bytes = monio_native_core::protocol::unb64(shot["dataB64"].as_str().ok_or("no image")?)
        .ok_or("bad base64")?;
    println!(
        "captured display {} region {} -> {} {} bytes (simulated={})",
        shot["displayId"],
        shot["region"],
        shot["format"],
        bytes.len(),
        shot["simulated"]
    );
    match out {
        Some(p) => {
            std::fs::write(&p, &bytes)?;
            println!("wrote {}", p.display());
        }
        None => println!("no --out given: image not saved"),
    }
    Ok(())
}
