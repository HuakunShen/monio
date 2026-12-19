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

## Fixtures (LS-D, review 09 LS-D, R-04, R-06; fixes for review 31 D1..D5)

Binaries behind feature `x11-fixtures` (off by default). Each has a non-Linux `main` that prints
`unsupported on this platform` and exits 2.

| Binary | What it does |
|---|---|
| `monio-fixture-x11` | one process, two windows: "Monio Fixture A" (red centre) and "Monio Fixture B" (blue centre). Rim grey, centre 200x200. `--big` makes A the 1400x1056 noise fixture with a solid centre |
| `monio-fixture-x11-other` | executable C: one solid green window "Monio Fixture C", its own process, at (900,300) |
| `monio-fixture-xid-reuse` | MF-03 X3: client 1 creates W and disconnects; client 2 creates windows until one has W's XID (512 tries). A keeper connection stays open so Xvfb without `-noreset` does not reset. `reused=` is true only for a real match; otherwise it prints `BLOCKED` and exits 3 |
| `monio-fixture-wm --plain` / `--ewmh` | minimal reparenting WM. Keeps positions, resizes and moves frames, remaps frames, reports WM_STATE; `--ewmh` adds `_NET_SUPPORTING_WM_CHECK`, `_NET_WM_NAME` and `_NET_CLIENT_LIST`. A plain WM removes EWMH hints left by an earlier one. `WM_NAME = "monio-unmanage"` on a client releases it to the root |

Startup rules (all binaries):

- `require_private_session()` (`src/fixtures/session.rs`) runs before any connection. It needs
  `DISPLAY` = `:N` with N in 600..699 (never a path, never `:0`), `XAUTHORITY` under a real
  directory with mode 0700, owned by the process uid, containing `session.ok` (a regular file), and
  `HOME`, `XDG_RUNTIME_DIR` (and a D-Bus address, if set) under the same directory. A failed check
  exits 77. This reads the environment that LS-B gives its children; it does not change the harness.
- The connection uses the validated display string. Setup must be LSB-first, 32 bits per pixel at
  depth 24, with 8-bit RGB root masks.
- Pixels are sent only from `Expose` events. `READY` is printed after the paint and a round trip
  (`GetInputFocus`) have completed. The process keeps repainting on `Expose`, and exits when the
  connection ends.
- Unknown arguments exit 2. `--help` exits 0 before any connection.
- Screen: the LS-B harness starts Xvfb at 1280x1024 without `-noreset` (review 33 E1). A and B sit
  on screen (A at (0,0), B at (900,0)), C at (900,300). `--big` A (1400x1056) overlaps B and runs off
  the screen; the test reads only the rim pixels that are on screen and not under B (x 0..880).
  The off-screen and covered parts are not measured.
- The window manager drops a released XID from its released list when that window is destroyed, so a
  new window with the same XID is framed again (review 33 E2, test
  `released_xid_that_is_destroyed_is_managed_again`).

Pixel rules (`src/fixtures.rs`, pure): `--big` is xorshift noise with a solid centre block, which
does not compress below the 256 KiB limit (R-04). `frame_geometry` adds the border on every side and
refuses overflow.

### Verification status

| Item | Status |
|---|---|
| Compile: Linux `--all-features`, Windows GNU `--all-targets --all-features`, clippy `-D warnings` | done on this machine |
| Pure rules and session check unit tests (23) | pass on this machine |
| Refusal and argument process tests (5): decoy socket, `:600` without session, out-of-range displays, unknown arguments, `--help` | pass on this machine, and again inside the outer sandbox |
| Dynamic X11 tests (`tests/lsd_dynamic.rs`, 8) inside the outer bubblewrap, against a private Xvfb `:600` 1280x1024 with the harness options (no `-noreset`) | **pass** (`scripts/lsd-dynamic.sh`, 8 of 8). This is an XVFB-PROTOCOL result, not a real desktop or VM result |
| Negative controls and old-commit differential | see below |
| Real desktop, real X or XWayland server in a VM, real portal, the LS-B harness run | **not run, BLOCKED** |

The dynamic script runs the test binary in bubblewrap (own network and pid namespaces, tmpfs `/tmp`,
`/run` and `/home`, minimal `/dev`, one writable private directory on Data2). Before Xvfb starts, it
checks that the owner's X sockets, runtime sockets and input nodes are not visible, and after Xvfb
starts that `:0` does not answer. Xvfb runs with `-extension GLX` because the NVIDIA EGL library
crashes it inside the sandbox; the fixtures use core X11 only.

Negative controls (each applied to a copy of the crate; the dynamic test binary is rebuilt):

| Control | Result |
|---|---|
| M1 A centre blue | `ab_windows_...`, `big_frame_...` fail |
| M2 resize moves the frame to 0,0 | `plain_wm_keeps_positions_...` fails at "resize must not move the frame" |
| M3 remap maps only the client | `plain_wm_keeps_positions_...` fails at "frame viewable after remap" |
| M4 no `_NET_CLIENT_LIST` in EWMH mode | `ewmh_wm_publishes_...` fails |
| M5 client 1 kept connected (no reuse possible) | `xid_reuse_...` fails with `BLOCKED` |
| M6 `READY` printed before painting (race) | fails in 1 of 3 runs (timing-dependent, not used alone) |
| M6b `READY` before a 500 ms delayed paint | fails in 2 of 2 runs |
| M7 session check bypassed | Re-run inside the outer sandbox only (review 33 E3 follow-up): `a_fixture_refuses_a_display_outside_the_reserved_range` fails; `a_fixture_refuses_a_plain_colon_display_without_a_session_and_never_connects` hangs until the 600 s timeout, because the test has no time limit. The earlier "exit 1" record cannot be tied to a venue (see review 33). Any run that connects to `:0` must be inside the outer sandbox |
| M8 released XID not removed on destroy (review 33 E2) | `released_xid_that_is_destroyed_is_managed_again` fails |
| M9 B placed at x=1450, off the 1280 screen (review 33 E1) | `ab_`, `big_`, `executable_c_` fail with "no line starting with READY" after 20 s |

Old-commit differential: the same dynamic test file against `284d680` fails all 7 tests (one window
instead of A and B, C not a separate process, `--plain` unknown, no `_NET_CLIENT_LIST`, XID not reused,
and READY is printed without both windows).

Not covered here: the window contents under a real WM in a VM, a real XWayland, real-capture
through the harness (`real-capture.ts`), and the Mac build. The `x11rb` dependency still builds
without the feature, because the `fixtures` module is part of the library (review 31 CD-1).
