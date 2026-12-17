//! Clean-consumer sample: depends only on `monio-native-client`. Reads every approved window once.
use monio_native_client::Client;
use monio_native_core::capture::parse_synthetic;
use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).expect("usage: sample <runtime-dir>"));
    let mut c = Client::connect(&dir, "rust-sample").expect("connect");
    c.open_session().expect("session");
    let mut markers = vec![];
    for t in c.targets().expect("targets") {
        c.pick(&t.target).expect("pick");
        let sub = c.subscribe(&t.target, 30).expect("subscribe");
        let (meta, payload) = c.next_frame(&sub, 2000).expect("frame");
        markers.push(parse_synthetic(&payload).expect("synthetic payload").0);
        println!("{} seq={} status={} ageMs={}", markers.last().unwrap(), meta.seq, meta.status, meta.age_ms);
    }
    markers.sort();
    assert_eq!(markers, ["SRC-A", "SRC-B", "SRC-C"], "expected three isolated windows");
    println!("RUST SAMPLE PASS (SIMULATED provider)");
}
