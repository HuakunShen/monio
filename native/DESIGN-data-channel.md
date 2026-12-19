# Large-frame data channel (design, NOT built)

Status: BUILT (protocol 0.3, Option A′). Data channels run on the same socket after `data.attach`, bound by a single-use ticket, fail-closed peer identity (`pid` + macOS `pidversion` double-sample; note macOS `LOCAL_PEERTOKEN` reflects the last process to operate on the peer socket), and a per-connection `connKey`-keyed HMAC `proof` (`proof(connKey, "capture"|"audio"|"snapshot", [resourceId, ticket])`), pull model. Legacy bearer sessions receive `challengeRequired`; sessions `< 0.3` receive `unsupported` + `versionMismatch`. Original design text follows. Today frames are PNG, base64, inside the 256 KiB JSON-RPC control frame, and the Swift helper
shrinks windows to stay under ~150 KB. That is the v0 limit this document removes.

## Goal
Deliver full-resolution window frames (several MB raw, or compressed) without raising the control-frame limit and
without letting a slow frame reader stall control traffic (stop, close, lease renew).

## Design
1. Second Unix socket `data.sock` in the same 0700 runtime dir, 0600, same peer-uid check and `flock` lifetime.
2. A client opens it only after `host.hello`, and sends `{"attach": "<subscription id>", "proof": HMAC(token, "data", subId, serverNonce)}`
   so a data connection is bound to one authenticated control session and one subscription (no token on the wire).
3. Frames on the data socket: 4-byte BE header length, JSON header (`seq`, `w`, `h`, `format`, `len`, `capturedAtMs`), then exactly `len` raw bytes.
   Hard cap per frame (default 64 MiB, host-configurable); a larger frame is dropped with a `frame.dropped` event on the control channel.
4. Latest-wins: the host keeps ONE pending frame per data connection and overwrites it; a slow reader never queues.
5. The control channel keeps carrying small metadata and the existing base64 path as the fallback (`frames.channel: "control" | "data"` in `session.open` result), so v0 clients keep working.
6. Teardown: closing the control connection or stopping the session closes every attached data connection; a data connection that fails `attach` within the pre-auth deadline is closed by the existing deadline watcher.
7. Helper side: `monio-capture-helper` already writes `header line + payload` on stdout; raise MAX_PAYLOAD and add `format: "bgra"|"png"`; the host forwards without re-encoding.

## Tests required before it counts as built
- attach with a wrong proof / another session's subId is refused and closed.
- a stalled data reader does not delay `session.stop` (latency bound asserted) and holds at most one frame in memory.
- frame larger than cap is dropped, with the event, and the next frame is delivered.
- closing the control connection closes the data connection.
- real e2e: a window larger than 150 KB at full resolution arrives intact (colour check) through the TS client.

## Open
- Windows/Linux transport equivalents (named pipe / abstract socket); macOS only for now.
- Shared-memory (IOSurface) path is out of scope for v1.
