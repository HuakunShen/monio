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

## Session probe (LS-C, design 01 5.1, fixed per review 28)

`probe::probe(&dyn Source)` returns `SessionFacts` (env clues, X outcome, portal facts). It makes
no connection itself. `Source` is the only way in: `EnvSource` (real) reads environment variables
only; X and D-Bus return `None` ("not tested"). `DbusCall` always carries the no-auto-start flag
and has no constructor that clears it.

Decision rules:

- Environment clues never grant a provider. A Wayland hint only blocks an X11 claim.
- XWayland is recognized only by markers: the extension `XWAYLAND`, or a RandR output name starting
  with `XWAYLAND`. The vendor string is never read (a real XWayland reports "The X.Org Foundation").
- Plain X11 needs measured output names and no Wayland hint. Without them the answer is
  `NotDetermined`, because XWayland cannot be ruled out.
- The portal provides window capture only when `AvailableSourceTypes` was measured and has bit 2
  (window). Measured without it gives `PortalWithoutWindows`. Unknown gives `NotDetermined`.
- `None` only when X failed and the portal is measured absent. Unmeasured or unknown facts never give
  `None`.
- Property reads happen only when `org.freedesktop.portal.Desktop` has an owner. Only
  `version` and `AvailableSourceTypes` are read, on `org.freedesktop.portal.ScreenCast`.

Tests (`tests/probe_fake.rs`, 31 cases) use fake sources only, with real-looking values. Not tested
here, and BLOCKED until the private-harness GO (R-03): a real X connection (XWayland or X11), a real
D-Bus session, any portal call, PipeWire, `/dev`, and any autostart. The host CLI does not use the
probe.

### Reproducible mutants

Each mutant is applied to a disposable copy of the crate (never the worktree). Apply it, run
`cargo test -p monio-native-linux --test probe_fake`, and expect at least one failure. Results on
this commit: all 12 fail. The seven mutants mentioned in an earlier note were not kept as a list,
so they are not claimed here.

| ID | Change (file) | Failing test(s) |
|---|---|---|
| M1 | drop extension marker (`decide.rs`) | `extension_marker_alone_marks_xwayland_without_output_names` |
| M2 | restore vendor check (`decide.rs`) | `vendor_string_alone_never_marks_xwayland` |
| M3 | outputs not measured treated as plain (`decide.rs`) | `plain_x11_without_output_names_is_not_determined` |
| M4 | Wayland hint ignored (`decide.rs`) | `wayland_hint_with_plain_looking_outputs_is_not_x11` |
| M5 | portal types ignored (`decide.rs`) | `portal_monitor_only_is_without_windows_not_portal`, and 2 more |
| M6 | no-window types counted as window (`decide.rs`) | same 3 as M5 |
| M7 | XWayland with absent portal gives X11 (`decide.rs`) | `xwayland_with_absent_portal_is_x_windows_only_not_x11`, and 2 more |
| M8 | property error read as 0 (`mod.rs`) | `portal_source_types_error_is_unknown_not_zero_and_not_portal` |
| M9 | NameHasOwner number counted as owned (`mod.rs`) | `portal_owner_number_reply_is_unknown_and_reads_nothing_more` |
| M10 | property sent to wrong interface (`source.rs`) | `owned_portal_reads_exactly_the_two_screencast_properties` |
| M11 | wrong portal path (`source.rs`) | `owned_portal_reads_exactly_the_two_screencast_properties` |
| M12 | no-auto-start cleared (`source.rs`) | `every_dbus_call_carries_no_auto_start`, and 1 more |

### Differential, `abe158e` against the fix

Same 90 input combinations (2 env × 9 X outcomes × 5 portal outcomes), decided by the old and the
new `decide` (each in a fresh target directory). 67 rows changed. Of these, the XWayland and portal
rows changed as review 28 asked:

- XWayland real markers with window portal: `X11` → `Portal`.
- XWayland real markers with absent portal: `X11` → `XWaylandOnly`.
- XWayland real markers with monitor-only portal: `X11` → `PortalWithoutWindows`.
- XWayland real markers with unknown portal: `X11` → `NotDetermined`.
- XWayland vendor-only fake (vendor "XWayland", no marker): old gave `Portal` / `XWaylandOnly`;
  new gives `X11` (no marker, measured plain outputs, env X11). See the open point below.
- Plain X11 with unmeasured output names: `X11` → `NotDetermined`.
- Monitor-only portal with failed or not tested X: `Portal` → `PortalWithoutWindows`.
- Portal types error: `Portal` → `NotDetermined`.

Open point: with the vendor string "XWayland" and no other marker, the new code gives `X11`. Real
XWayland never reports this vendor, so this input is an invented conflict. Whether a conflict should
also fail safe is for the reviewer.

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
