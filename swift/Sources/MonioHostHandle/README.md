# MonioHostHandle

Owns one `monio-host` child for an embedder: start, single start per runtime dir, generations, restart, crash detection.
Swift twin of `native/client/src/handle.rs`. The child is a REAL process. The provider is SIMULATED when you pass `--synthetic`.

```swift
import MonioHostHandle

let host = try HostHandle.start(HostOptions(
    hostBinary: helpersDir.appendingPathComponent("monio-host"),
    runtimeDir: privateDir,                       // mode 0700, short path (unix socket limit)
    extraArguments: ["--synthetic", "--approve", "all", "--grant", "screen.read"]))
host.onEvent { event in                           // .restarted(generation:) or .exited(status:)
    dropSessionsTicketsAndMCPConnections()        // embedder-side hostRestarted handling
}
let client = try host.connect(label: "my-app")    // token stays in memory, never on disk
_ = try client.call("host.describe")
let generation = try host.restart()               // old clients fail their next call
try host.stop()                                   // idempotent; deinit of the last handle also kills the child
```

Protocol 0.2 (host restart and versions):
- Every client pins the host's `hostId` at connect and sends it with `session.open` together with `protocolVersion` `0.2`.
  `client.hostId`, `client.hostVersion`, and `host.connect(label:expectedHostId:)` pin a specific host process.
- `restart()` invalidates every client connected through the handle BEFORE it kills the old child, so a call on an old
  client throws `MonioHostError` with `code == "stopped"`, `reason == "hostRestarted"` (`isHostRestarted`), never a generic I/O error.
- A host that needs a newer client (`minClientVersion`) is refused at connect with `reason == "versionMismatch"` (`isVersionMismatch`).

Not done here: MCP invalidation wiring inside Studio.
