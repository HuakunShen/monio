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

| Area (task) | Status |
|---|---|
| M07 private host, auth, session lifecycle, EOF release, stop gate | SIMULATED-capture only; protocol behaviour tested (14 integration tests) |
| M03/M04 windows A/B/C, independent subscriptions, one physical capture per source, slow reader | SIMULATED (synthetic provider) |
| M05 stale refs, incarnation reuse, generation/opId dedupe | SIMULATED |
| M06 permission check | read-only probe, evidence `simulated`; no real TCC probe yet |
| M02 TCC identity A/B/C, real ScreenCaptureKit window capture, Swift Host.app | **BLOCKED / not started**: needs signed apps and a user granting Screen Recording |
| JS client, data channel for large frames, recording, audio, input, other OS | not started |

`monio-host --synthetic` is the only provider; without it the host exits `unsupported`
(no silent fallback to anything). Frames travel base64 on the control channel; real
frames need the planned data channel.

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

Deferred (must close before any real provider or input is wired):
DEF-auth-1 same-uid bearer token, no client-side peer/dir check, no challenge handshake;
DEF-authz-2 capabilities/leases not enforced (`session.open` ignores `request`);
DEF-stop-3 `session.stop` queues behind a blocked read, no host-side stop/revoke;
DEF-lock-4 `provider.start` runs under the Hub lock;
DEF-barrier-5 no last-callback barrier on capture teardown;
DEF-fresh-6 `status` always "live", no frame age, `streamEpoch` in subscribe reply hardcoded;
DEF-limit-7 oversize reply drops the connection silently;
DEF-conn-8 pre-auth/write timeouts, accept-error spin, `host.health` leaks global counts.
