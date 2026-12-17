# monio-native-linux

Linux-only crate. `probe` (LS-C) and `fixtures` (LS-D) are in place; `x11` is still a placeholder.

## Rules (LS-0 exit, review 09 R-06)

1. The crate has `#![cfg(target_os = "linux")]` at the root and on every module. On macOS and
   Windows it compiles to nothing and pulls no dependency.
2. Linux dependencies go only in `[target.'cfg(target_os = "linux")'.dependencies]`.
3. A binary must have a `main` for Linux and a second `main` for every other OS. The second `main`
   prints `unsupported on this platform` to stderr and exits with status 2. This is required even when
   the binary sits behind a feature: a feature alone is not enough, because `--all-features` then
   compiles the binary on every target and fails with E0601 (`main` not found) where the Linux `main`
   is cfg'd out. The sample binary `monio-linux-sample` (feature `test-bins`) shows the rule and is
   tested on every OS by `tests/sample_bin.rs` (run with `--features test-bins`).

## Session probe (LS-C, design 01 5.1, review 30)

`probe::probe(&dyn Source)` returns `SessionFacts` (env clues, X outcome, portal facts). It makes
no connection itself. `Source` is the only way in: `EnvSource` (real) reads environment variables
only, with `var_os`, so a value that is not UTF-8 still counts as set; X and D-Bus return `None`
("not tested"). `DbusCall` always carries the no-auto-start flag and has no constructor that clears it.

Decision rules:

- Environment clues never grant a provider. A Wayland clue (`WAYLAND_DISPLAY` set, or
  `XDG_SESSION_TYPE` equal to `wayland` ignoring case) only blocks an X11 claim.
- XWayland is recognized only by markers: the extension `XWAYLAND`, or any RandR output name starting
  with `XWAYLAND`. The vendor string never marks XWayland. A vendor that names XWayland with no marker
  gives `NotDetermined`, and never X11 or the portal.
- Plain X11 needs RandR outputs that are non-empty, with no empty name, and no Wayland clue. An empty,
  partly empty or unknown answer gives `NotDetermined`.
- The portal provides window capture only when `AvailableSourceTypes` was measured and has bit 2
  (window). Measured without it gives `PortalWithoutWindows`. Unknown or not measured gives `NotDetermined`.
- `None` only when X failed and the portal is measured absent. Unmeasured or unknown facts never give `None`.
- Property reads happen only when `org.freedesktop.portal.Desktop` has an owner. Only `version` and
  `AvailableSourceTypes` are read, on `org.freedesktop.portal.ScreenCast`.

Tests (`tests/probe_fake.rs`, 42 cases) use fake sources only. They are not measurements of a real
server or portal. Not tested here, and BLOCKED until the private-harness GO (R-03) or a VM run: a real
X connection (XWayland or X11), a real D-Bus session, any portal call, PipeWire, `/dev`, and any
autostart. The host CLI does not use the probe.

Still open for a VM run (not done here): the XWayland extension list and RandR output names from real
XWayland 22.1 and 23.x (a 23.x build without the extension, with connector names, is the known gap),
and a real portal's `AvailableSourceTypes`.

## Fixtures (LS-D, review 09 LS-D, R-04, R-06)

Binaries behind feature `x11-fixtures` (off by default). Each one has a non-Linux `main` that prints
`unsupported on this platform` and exits 2.

| Binary | What it does |
|---|---|
| `monio-fixture-x11` | window A (`--role a`, default: red frame, white centre) or B (`--role b`: blue frame, black centre); `--big` draws 1400x1056 noise with a solid centre |
| `monio-fixture-x11-other` | executable C: solid green, distinct from A and B in frame and centre |
| `monio-fixture-xid-reuse` | creates, destroys, creates a window; prints both XIDs and `reused=true|false` |
| `monio-fixture-wm` | minimal reparenting WM (`--ewmh` adds `_NET_SUPPORTING_WM_CHECK` and `_NET_WM_NAME`) |

Pixel rules (`src/fixtures.rs`, pure): `--big` is xorshift noise with a solid centre block (the middle
half of each side), because a solid 1400x1056 frame compresses to about 8 KiB and would not reach the
256 KiB limit (R-04). `frame_geometry` adds the border on every side and refuses overflow.

Pixel sending (`src/fixtures/xwin.rs`): BGRX `ZPixmap` in row strips under 200 KiB, so no
BIG-REQUESTS extension is needed. x11rb 0.13.2 is pure Rust, MIT OR Apache-2.0, pinned with no
default features.

### What is verified, and what is not

| Item | Status |
|---|---|
| Code compiles (Linux, `--all-features`, Windows GNU `--all-targets --all-features`) | verified on this machine |
| Pure rules: noise incompressible, centre solid, A/B/C colours, centre rect, frame geometry | 9 unit tests pass |
| `--help` exits 0 and a bad argument exits 2, with no `DISPLAY` | 2 tests pass, no connection made |
| Non-Linux `main` exits 2 | tested on non-Linux only; checked by Windows GNU compile, not run |
| Window A/B/C drawn, `--big` on screen, XID reuse, WM map/unmap/resize/destroy | **NOT RUN, BLOCKED**: needs the LS-B harness (R-03, review 09 LS-D: run only after LS-B passes) |
| Real-session or VM result | **NOT RUN, BLOCKED** |

Mutants on the pure rules (a copy of the crate, never the worktree) each fail a test: centre not
solid, noise replaced by solid, B centre equal to A, C frame equal to A, centre rect off by one,
overflow wrapping, border added instead of subtracted.

The WM claims SubstructureRedirect on the root. Run it only on a private display; it exits 1 when
another WM already holds the root. It does not restore the client on exit.
