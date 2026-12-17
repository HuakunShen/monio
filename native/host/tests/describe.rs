//! `host.describe` and the generated refusals: a host says what it lacks, and never grants it (SIMULATED provider).
use monio_native_client::Client;
use monio_native_core::registry::GROUPS;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

fn start() -> (Child, std::path::PathBuf) {
    let bin = env!("CARGO_BIN_EXE_monio-host");
    let dir = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("desc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let rt = dir.join("rt");
    let mut host = Command::new(bin)
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--synthetic",
            "--approve",
            "all",
        ])
        .args(["--grant", "screen.read,camera.read,ui.read,input.control"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut r = BufReader::new(host.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("ready") {
        line.clear();
        assert!(
            r.read_line(&mut line).unwrap() > 0,
            "host exited before ready"
        );
    }
    std::mem::forget(r);
    (host, rt)
}

#[test]
fn describe_lists_every_group_and_refuses_what_is_not_compiled_in() {
    let (mut host, rt) = start();
    let mut c = Client::connect(&rt, "describe-test").unwrap();
    let d = c.describe().unwrap();
    let ids: Vec<&str> = d["groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["id"].as_str().unwrap())
        .collect();
    let want: Vec<&str> = GROUPS.iter().map(|g| g.id).collect();
    assert_eq!(ids, want, "describe reports exactly the registry groups");
    let state = |id: &str| -> String {
        d["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"] == id)
            .unwrap()["state"]
            .as_str()
            .unwrap()
            .into()
    };
    assert_eq!(state("screen"), "available");
    assert_eq!(state("camera"), "notCompiledIn");
    // Default build compiles `window` and `ui-tree`; `--synthetic` supplies their SIMULATED providers.
    let built = |on: bool| if on { "available" } else { "notCompiledIn" };
    assert_eq!(state("ui-tree"), built(cfg!(feature = "ui-tree")));
    assert_eq!(state("window"), built(cfg!(feature = "window")));
    assert_eq!(
        state("input-control"),
        built(cfg!(feature = "input-control"))
    );
    let methods: Vec<&str> = d["methods"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m.as_str().unwrap())
        .collect();
    assert!(methods.contains(&"host.describe") && methods.contains(&"targets.list"));
    assert!(
        d["mcpTools"].as_array().unwrap().is_empty(),
        "the host does not serve MCP tools itself"
    );
    // Negative: the operator granted camera/ui/input, but the host lacks those groups, so the session must not get them.
    let r = c
        .call("session.open", json!({"purpose":"t","request":["screen.read","camera.read","ui.read","input.control"]}))
        .unwrap();
    let granted: Vec<&str> = r["granted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let denied: Vec<&str> = r["denied"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let mut want = vec!["screen.read"];
    if cfg!(feature = "ui-tree") {
        want.push("ui.read");
    }
    if cfg!(feature = "input-control") {
        want.push("input.control");
    }
    assert_eq!(granted, want, "session.open result: {r}");
    let c = "camera.read";
    assert!(denied.contains(&c), "{c} must be denied, got {r}");
    assert_eq!(r["deniedReasons"][c], "notCompiledIn");
    let _: Value = r;
    let _ = host.kill();
    let _ = host.wait();
}
