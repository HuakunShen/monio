# Auth and authorization: what is built, what is designed (DEF-auth-1b, DEF-authz-2b)

Update: Design 2 steps 1-3 (challenge, mutual proof) and Design 3 (lease, approval callback) are built; step 4 (peer code-signing identity) and pid binding are not.

Built (tested): 0700 runtime dir, 0600 socket, peer-uid check on both sides (Rust client only; the TS client checks owner/mode with `lstat`), token (file via rename, or embedder `--token-fd`, min 32 bytes; the CLI fd path itself is untested, DEF-fd-1),
pre-auth deadline, per-session capability grant bounded by the host ceiling (`--grant`), stop is terminal for a connection.

Threat left: any process running as the same user that can read the token file (or that the embedder hands the token to) is trusted.
The host cannot tell the embedding app from a script of the same user.

## Design 1: embedder-owned channel (preferred for Bundled Host, no new code needed in protocol)
Embedder creates a socketpair/pipe, spawns the host with the child end inherited (`--token-fd` already carries the secret; extend to `--conn-fd` carrying
the already-authenticated first connection). No file token, no listening socket for that mode. Only the embedder holds the fd, so identity = fd possession.
Status: token-fd PASS (HostConfig.token test); `--conn-fd` not built.

## Design 2: challenge handshake for Attach mode (DEF-auth-1b)
1. Both sides send a fresh 32-byte nonce (server via the pre-auth `host.challenge` call, client in the `host.hello` request); the token is never a bearer string.
2. Client proves possession with `HMAC-SHA256(token, "client" || serverNonce || clientNonce || clientName)`; the token never crosses the socket, so a rogue host cannot harvest it.
3. Client also verifies the host: host returns `HMAC(token, "host" || clientNonce || serverNonce || hostEpoch)` (labelled inputs, so one proof cannot be replayed as the other); mutual proof.
4. Peer identity: host reads the peer's code-signing identity (macOS audit token via `LOCAL_PEERTOKEN`, never a bare pid because of reuse; Linux `/proc/<pid>/exe` proves a path, not an identity, so treat as weak) and, if the policy lists allowed team/bundle ids, rejects others. Needs a signed embedder, so it is BLOCKED until M02 grants exist.
Tests to write when built: wrong HMAC, replayed nonce, host impersonation (client refuses), policy reject.

## Design 3: leases and per-session consent (DEF-authz-2b)
- `session.open` returns `leaseMs` (default 15 min); every authenticated call renews it up to a hard cap; expiry runs `stop_now` (same path as EOF).
- Granting a capability beyond `metadata.list`/`target.select` requires a host-side approval callback (`HostConfig.approve_session: Fn(&SessionRequest) -> Decision`);
  the sidecar app wires it to a user-visible prompt, headless embedders wire it to policy. Default for the CLI binary stays `--grant` (explicit ceiling).
- Window-level approval (`Approve::Apps`) stays orthogonal: capability says what kind of thing, approval says which windows.
Tests to write when built: expiry releases captures, renewal, denial path, approval callback panics fail closed.
