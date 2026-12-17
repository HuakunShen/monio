# monio native host (sidecar + SDK) — first slice

Separate Cargo workspace; the root `monio` crate and `swift/MonioInput` are untouched
(root `Cargo.toml` `include` does not package `native/`). Design source: Drive
`projects/monio/2026-12-17-native-host-sdk` (design proposal v0.1, not measured results).

| Crate | Role |
|---|---|
| `core` | protocol types, 4-byte length framing, closed error codes, latest-wins queue, permission model, capture hub + `Provider` trait, synthetic provider |
| `host` | `monio-host` sidecar: UDS (0700 dir / 0600 socket / 0600 token file, peer-uid check), JSON-RPC 2.0, sessions bound to the control connection |
| `client` | Rust client (one connection = one session; drop releases everything) |

## Status (honest)

| Area (task) | Result |
|---|---|
| M07 private host, auth, session lifecycle, EOF release, out-of-band stop | PASS on SIMULATED capture (`host/tests/lab.rs`, `defs.rs`) |
| M03/M04 windows A/B/C, independent subscriptions, one physical capture per source, slow reader | PASS, SIMULATED |
| M05 stale refs, incarnation reuse, generation/opId dedupe, session-bound refs | PASS, SIMULATED |
| M06 permission check/explain | Rust synthetic probe: SIMULATED. Swift `MonioConsent` (read-only, never prompts): PASS (4 unit tests); real values on this Mac: all four probed capabilities `granted`, owner = the probe's own name |
| M08 JS client (`bindings/ts`, pure TS, node and bun) | PASS, SIMULATED host (3 smoke tests) |
| M09 clean consumer (`scripts/embed-clean.sh`) | PASS, SIMULATED: Rust and TS samples built/run from an empty dir against the packaged host. Host 0.75 MiB stripped; cold start to ready about 106 ms; numbers are from one machine, not a benchmark |
| Real ScreenCaptureKit single-window capture (`MonioWindowStream`) | First run PASS: 24 frames, 320x268, from our own fixture window A (probe launched from this session). Colour check FAIL then (fixture drew with a layer colour; fixed to `draw`). Re-run after the fix BLOCKED: a macOS dialog was pending, nothing was clicked on the user's behalf |
| M02 TCC identity A/B/C (in-process vs bare helper vs signed Host.app) | BLOCKED: needs a signed app and the user's grants. Data point so far: an unsigned CLI launched from this session reported `granted` for Screen Recording and Accessibility, i.e. it appears attributed to the launching app, not to itself (not yet proven) |
| Data channel for large frames, recording, audio, input, Windows/Linux | not started |

## Run

```bash
export CARGO_TARGET_DIR=/Volumes/Portable2TB/build/monio-native-target TMPDIR=/Users/hk/.xross-tmp
cd native && cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings
cargo run -p monio-native-host -- --runtime-dir "$TMPDIR/mh" --synthetic --approve all
```

## Review (Fable 5.2, round 1, 2026-12-17)

Fixed before merge: M1 capture keyed by incarnation and per-subscriber refs, M2 re-check after blocking read,
M3 `host.lock` flock plus token published after bind, M4 shutdown ends sessions, M5 bounded ids/refs/op cache
(refs are now session-bound). Fix round not re-reviewed yet.

Closed in the follow-up (tests in `host/tests/defs.rs`, all SIMULATED provider):
DEF-stop-3 (out-of-band `session.stop` on a reader thread, plus host-side `stop_session`/`stop_all`),
DEF-lock-4 (provider start outside the hub lock), DEF-barrier-5 (per-capture subscriber lists, monotonic seq on resubscribe),
DEF-fresh-6 (`ageMs`, `status` live/stale, `maxAgeMs` -> `staleFrame`, real `streamEpoch`),
DEF-limit-7 (oversize reply becomes `resourceLimit`), DEF-conn-8 (total pre-auth deadline, write timeout, accept backoff, panic guard, `host.health` no longer leaks counts),
DEF-authz-2 partly (per-session capabilities enforced: `metadata.list`, `target.select`, `screen.read`, `ui.act`; host ceiling; refs session-bound),
DEF-auth-1 partly (embedder-supplied token via `--token-fd` writes no file; Rust client verifies dir/socket owner+mode and peer uid before sending the token).

Still open:
DEF-auth-1b no challenge handshake / signed-peer identity (needs the Swift Host.app and TCC work, M02/M10);
DEF-authz-2b capabilities have no expiry/lease and `--approve` is host-wide, not a per-session user choice;
DEF-r2-1 a full op cache (256) is terminal for the session (evict completed entries before real actions);
DEF-r2-2 shutdown can lag up to the blocked read's timeout (close hub queues at shutdown);
DEF-r2-3 `reap()` calls `provider.list()` on every resolve (cache or event before a real provider);
DEF-r2-4 `Session.approved` keeps reaped refs (bounded by incarnation churn).
