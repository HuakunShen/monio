# @monio/native-client (TypeScript)

Pure TypeScript client for the monio sidecar host: length-prefixed JSON-RPC 2.0 over a Unix socket, no native
addon. Runs on Node (>= 22.18) and Bun without a build step.

## HostHandle: owning one monio-host child

`HostHandle` starts and owns one `monio-host` child process for an embedder. It is the TypeScript twin of the
Rust `native/client/src/handle.rs` and the Swift `MonioHostHandle`. The child is a real process. The provider is
SIMULATED when `args` includes `--synthetic`.

```ts
import { HostHandle } from "@monio/native-client";

const host = await HostHandle.start({
  hostBin: "/path/to/monio-host",
  runtimeDir: "/Users/me/.app-runtime/monio",   // private (0700), short path (unix socket limit)
  args: ["--synthetic", "--approve", "all", "--grant", "screen.read"],
});
host.on("exited", (status) => { /* crash or outside kill: drop sessions, tickets, MCP connections */ });
host.on("restarted", (generation) => { /* after restart(): the new child is ready */ });

await using client = await host.client("my-app");   // token stays in memory
await client.call("host.describe");

const generation = await host.restart();            // old clients fail their next call
await host.stop();                                  // idempotent; dispose kills the child too
```

Behaviour (the same in the Rust and Swift handles):

- **One child per runtime dir.** `HostHandle.start` returns the live handle that already owns the dir. Concurrent
  starts share one in-flight start, so only one child is spawned.
- **Generations.** 1 after start, +1 on each successful `restart()`. A client connected before a restart fails its
  next call.
- **Events.** `restarted` fires once per successful restart, after the new child is ready. `exited` fires only when a
  child exits on its own (a crash, or an outside kill). A stop or restart this handle started is not reported as
  `exited`. `on()` returns a function that removes the listener.
- **Token.** Generated per launch and passed to the child over fd 3 (`--token-fd 3`). It is never written to argv or
  the environment, and a `--token-fd` host writes no `host.token` file. The client receives it in memory.
- **Readiness.** The start resolves when the child's stderr says "ready". A child that exits first, or does not
  report ready within 10 s, is killed and the start fails.
- **Errors.** Lifecycle failures are `HostError` with a `kind`: `spawn` (missing binary, or the child exited before
  ready), `startTimeout`, `notRunning` (stopped, crashed, or never started), `io`. A host refusal (a JSON-RPC error)
  is a `MonioError` with `code`, `stage`, `retryable`, `nextAction`, `correlationId`, `effect` and `reason`.
- **Refusals.** `code` is one of `ERROR_CODES` (the host's closed set, 20 codes, including `conflict` and
  `internal`). `reason` is a detail. Known values are in `ERROR_REASONS`, such as `notCompiledIn`, `wrongState`,
  `alreadyRecording`, `limitAboveCeiling`, `indicatorMissing`, `storageUnavailable`, `consentNeeded`,
  `alreadyActive`. Branch on `code`, not on `reason` text. A host may add new reasons, so the type admits any string.

Protocol 0.2 (host restart and versions):
- `MonioClient.hostId` is the host process the client pinned at connect (random per host start). `openSession` sends it
  with `protocolVersion: "0.2"`. `MonioClient.hostVersion` is the host's own version. `connect({ expectedHostId })` and
  `host.client(name, { expectedHostId })` refuse a different host with `MonioError` `code: "stopped"`, `reason: "hostRestarted"`.
- `restart()` invalidates every client connected through the handle BEFORE it kills the old child. Their next call
  rejects with that same typed `hostRestarted` error, not a generic connection error.
- A host that needs a newer client (`minClientVersion`) is refused before any session with `code: "unsupported"`,
  `reason: "versionMismatch"`. An unknown capability a newer client asked for is `reason: "unknownCapability"`.

Batching (`batch.run` and `batch.script`, G11):
- `client.batch(steps, { stopOnError, maxSteps, signal })` runs up to 32 `{ method, params }` steps in order on the
  current session through the host's single-call dispatch and returns `{ steps, stoppedAt, stopOnError }`, where each
  step entry is `{ ok: true, result }` or `{ ok: false, error: MonioError }`.
- `client.runScript(steps, { stopOnError, maxSteps, signal })` runs a bounded control-flow script (`batch.script`)
  supporting `call` (with `saveAs` and `$var` / `$var.path` interpolation), `if` (`equals`, `exists`, `truthy`), and
  bounded `repeat` loops, returning `{ steps, vars, executedCalls, stoppedAt, stopOnError }`.

Lifecycle: a child you started keeps the Node event loop alive until it is stopped. Call `stop()` or use
`await using host = ...` (`Symbol.asyncDispose`). If the wrapper is dropped without a stop, a finalizer kills the
child once it is garbage collected, but do not rely on the timing of that.

## Tests

```sh
MONIO_HOST_BIN=/path/to/monio-host node --test test/*.test.ts
```

`MONIO_HOST_BIN` must point to a built `monio-host`. The handle tests run a real child with `--synthetic` and are
skipped with a message when the variable is unset. Build with
`cargo build -p monio-native-host --bin monio-host`. The record refusal test expects the default build, which has no
`record` group.

Typecheck: `tsc --noEmit` with `@types/node` available (the package has no dev dependencies).
