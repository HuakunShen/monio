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

Not done here: MCP invalidation wiring inside Studio, the TypeScript binding.
