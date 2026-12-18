# G12 permissions check and first-run guide (decisions, 2026-12-18)

Scope: PARITY row G12. Code: `core/src/permissions_guide.rs` (pure), `host/src/server.rs` (`permissions.check` with no
`capability`), `client/src/bin/monio.rs` (`monio permissions guide|open`). Evidence: `profile-evidence/g12-guide.txt`.

Owner rule this design keeps: no code path the host, an RPC, MCP or a test can reach calls a request-style API
(CGRequest*, AXIsProcessTrustedWithOptions with a prompt, IOHIDRequestAccess, AVCaptureDevice.requestAccess,
SFSpeechRecognizer.requestAuthorization), tccutil or TCC.db. Only a person clicks a permission switch.

## Decisions
1. **No `permissions grant` command.** The PARITY row named one; it is replaced by `guide` (report and steps) and
   `open <pane>` (opens a System Settings pane). Granting stays a human act in System Settings.
2. **One report shape, `monio.permissions.v1`**: per registry group `status`, `needs[]` (OS permission, state,
   evidence, source API, `heldBy`, `howToGrant`, `settingsUrl`, `pane`), plus ordered `steps`. Key set pinned by
   `report_shape_snapshot`; a change bumps the schema string.
3. **States**: `granted`, `denied`, `notDetermined`, `notGranted` (a boolean preflight said no: it cannot tell denied
   from never asked, so we do not pretend), `unknown`, `unsupported`, `notApplicable`, `notRequired`.
4. **Attribution (`heldBy`)**: the binary that calls the API per group (`monio-capture-helper` for screen and
   system audio, `monio-record-helper` for record and mic, `monio-display-helper`, `monio-window-helper`,
   `monio-ui-tree-helper`, `monio-input-helper`, `monio-host` for G14 and input-observe, `embedding-app` for camera,
   which no monio provider reads yet), its path when known, and `responsibleBundleId` = `__CFBundleIdentifier` of the
   launching app (INFERRED). macOS grants to the responsible app of the chain; that is unproven per machine (M02).
5. **Who measures**: `monio permissions guide --runtime-dir DIR` asks the host (`permissions.check {}`), so the host's
   own probes answer (right attribution). Without a host the CLI reads ITS OWN process (preflight/status only:
   `CGPreflightScreenCaptureAccess`, `AXIsProcessTrusted`, `IOHIDCheckAccess`) and says the grant it sees is the
   terminal's. Microphone and camera are `unknown` in the CLI (AVFoundation not linked; the record helper and the
   Swift `monio-permissions status` read them). These reads are not added to monio-host: the default host must stay
   free of `CGPreflightListenEventAccess` (group-markers-check).
6. **`open <pane>`**: only the five fixed pane names map to fixed `x-apple.systempreferences:` URLs (no caller URL);
   refused when stdin is not a TTY or `MONIO_VIA_MCP` / `MONIO_VIA_HOST` is set; never exposed as an RPC method or
   MCP tool (tests assert `permissions.open/request/grant/guide` answer `unsupported` and no MCP tool exists).
   Embedders that spawn `monio` should set `MONIO_VIA_HOST=1`.
7. **Windows/Linux**: no needs, never `granted`. Windows: `notApplicable` (no per-app grant; UIPI applies), mic and
   camera `unsupported` (privacy switch not read). Linux: `unsupported` (portals/evdev group not read).
8. **Source guard** (`host/tests/no_request_api.rs`): native/**/*.rs has zero request symbols (comments included);
   the Swift helpers the host spawns and the libraries they link have none in code, and never call
   `MonioConsent.request/openSettings`. Swift GUI/embedder files that keep a user-gesture request path
   (Studio, SampleApp, PermissionKit, Consent, Camera, Mic, MonioInput) are PINNED: a new one fails the test.

## Open owner decisions
- Whether the pinned Swift request paths (user-gesture buttons in Studio/SampleApp, `MonioConsent.request`,
  `MonioInput.requestPermission`) should be removed entirely. Out of G12 scope; they are not reachable from the host.
- Swift test `PermissionModelTests` calls `model.requestAccess` (fake probe expected); not audited here.
