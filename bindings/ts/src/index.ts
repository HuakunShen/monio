// Monio native host client: length-prefixed JSON-RPC 2.0 over a Unix socket.
// Erasable TypeScript only (runs under node >=22.18 and bun without a build step).
import net from "node:net";
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";

export const PROTOCOL_MAJOR = 0;
/** Protocol 0.3: per-connection `connKey` derived at handshake, `connKey`-bound `data.attach` proofs, fail-closed peer binding. */
export const PROTOCOL_MINOR = 3;
export const PROTOCOL_VERSION = `${PROTOCOL_MAJOR}.${PROTOCOL_MINOR}`;
const DATA_CONN_KEY_FEATURE = "data.attach.connKey.v1";
const MAX_FRAME = 256 * 1024;

/** The host's closed code set (wire strings of `monio-native-core` `ErrorCode`, camelCase). */
export const ERROR_CODES = [
  "unsupported", "consentNeeded", "denied", "restartSuggested", "staleTarget", "staleFrame",
  "notAuthorized", "busy", "resourceLimit", "freshUnavailable", "protectedContent",
  "clientTooSlow", "hostRestarted", "versionMismatch", "outcomeUnknown", "badRequest",
  "notFound", "stopped", "conflict", "internal",
] as const;
export type ErrorCode = (typeof ERROR_CODES)[number];

/**
 * Refinement of `code` carried in the wire `reason` field (the code set stays closed). Known values from
 * the record (R2) and trajectory (R7) groups and the desktop-control groups. Branch on `code` first;
 * a reason is a detail, and a host may add new ones, so the type also admits any string.
 */
export const ERROR_REASONS = [
  "notCompiledIn", "backendUnavailable", "staleElementToken", "unknownElementToken", "notGranted",
  "sessionStopped", "hostExit", "secureField", "outsideWindow", "foregroundRequired",
  "accessibilityNotGranted", "targetNotApproved", "elementOutsideWindow", "wrongState",
  "alreadyRecording", "alreadyActive", "limitAboveCeiling", "limitReached", "notSupported",
  "indicatorMissing", "indicatorFailed", "storageUnavailable", "sourceFailed", "finalizeFailed",
  "typedTextNotAllowed", "badParams", "unsupportedManifestVersion", "badManifest", "exists",
  "consentNeeded",
  // Protocol 0.2: `stopped` + `hostRestarted` (a host process was replaced), `unsupported` + `versionMismatch`
  // (client too old or wrong major), and a denied capability this host does not know (`unknownCapability`).
  "hostRestarted", "versionMismatch", "unknownCapability",
  // Batch (G11): `batch.run` step and whole-batch refusals.
  "tooManySteps", "nestedBatch", "notBatchable", "batchResultTooLarge",
  // Protocol 0.3: data-channel peer binding and connKey holder proofs.
  "peerMismatch", "peerIdentityUnavailable", "invalidProof", "challengeRequired",
  // P1-2: host-wide suspension while a consent dialog is active plus post-close grace period.
  "consentDialogActive",
] as const;
export type ErrorReason = (typeof ERROR_REASONS)[number] | (string & {});

export class MonioError extends Error {
  readonly code: ErrorCode;
  readonly stage: string;
  readonly retryable: boolean;
  readonly nextAction: string | null;
  readonly correlationId: string;
  readonly effect: string;
  readonly reason: ErrorReason | null;
  constructor(code: ErrorCode, stage: string, message: string, retryable: boolean,
              nextAction: string | null, correlationId: string, effect: string, reason: ErrorReason | null = null) {
    super(`${code} at ${stage}: ${message}`);
    this.name = "MonioError";
    this.code = code; this.stage = stage; this.retryable = retryable;
    this.nextAction = nextAction; this.correlationId = correlationId; this.effect = effect;
    this.reason = reason;
  }
}

/** Builds the typed error from a JSON-RPC error object's `data` (the host's RpcError). */
export function monioErrorFromData(e: any): MonioError {
  return new MonioError(e.code, e.stage, e.message, e.retryable, e.nextAction ?? null, e.correlationId, e.effect,
    typeof e.reason === "string" ? e.reason : null);
}

/** The typed `stopped` + `hostRestarted` refusal, raised by the client itself (an invalidated client, or a pin that no longer matches). */
export function hostRestartedError(stage: string): MonioError {
  return new MonioError("stopped", stage, "the host restarted; this client's session and ids are void", false,
    "session.open", "", "none", "hostRestarted");
}

/** Parses a protocol version `"M.m"` or `"M.m.p"` (patch ignored). Anything else is null. */
function parseVersion(s: string): { major: number; minor: number } | null {
  const m = /^(\d{1,9})\.(\d{1,9})(?:\.\d{1,9})?$/.exec(s);
  return m ? { major: Number(m[1]), minor: Number(m[2]) } : null;
}

/** Three-state security classification for a UI element (fail-closed: `secure` and `unknown` both redact value/url and refuse input). */
export type SecureState = "secure" | "notSecure" | "unknown";
export interface TargetInfo {
  target: string; kind: string; app: string; geometryRevision: number; title: string | null;
  pid?: number; procStartTime?: string;
}
export interface WindowInfo {
  windowId: string; pid: number; procStartTime?: string; app: string; onScreen: boolean;
  frame: { x: number; y: number; w: number; h: number };
  target: string | null; approved: boolean; title?: string;
}
export interface UiElementInfo {
  elementToken: string; index: number; parent?: number | null; target?: string; depth: number;
  role: string; label: string | null; value: string | null;
  frame: { x: number; y: number; w: number; h: number };
  actionable: boolean; secure: boolean; secureState: SecureState;
  subrole?: string; actions?: string[]; settable?: boolean; focused?: boolean; selected?: boolean; url?: string;
}
export interface BatchStep { method: string; params?: Record<string, unknown> }
export interface BatchOptions { stopOnError?: boolean; maxSteps?: number; signal?: AbortSignal }
export type BatchStepResult = { ok: true; result: unknown } | { ok: false; error: MonioError };
export interface BatchResult { steps: BatchStepResult[]; stoppedAt: number | null; stopOnError: boolean }
export interface ScriptCallOp { op: "call"; method: string; params?: Record<string, unknown>; saveAs?: string }
export interface ScriptIfOp {
  op: "if";
  var: string;
  equals?: unknown;
  exists?: boolean;
  truthy?: boolean;
  then: readonly ScriptOp[];
  else?: readonly ScriptOp[];
}
export interface ScriptRepeatOp { op: "repeat"; times: number; steps: readonly ScriptOp[] }
export type ScriptOp = ScriptCallOp | ScriptIfOp | ScriptRepeatOp;
export type ScriptOptions = BatchOptions;
export type ScriptStepResult =
  ({ ok: true; method: string; result: unknown } | { ok: false; method: string; error: MonioError }) & { saveAs?: string };
export interface ScriptResult {
  steps: ScriptStepResult[];
  vars: Record<string, unknown>;
  executedCalls: number;
  stoppedAt: number | null;
  stopOnError: boolean;
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function toErrorCode(s: string): ErrorCode | null {
  for (const c of ERROR_CODES) {
    if (c === s) return c;
  }
  return null;
}

function parseRpcErrorObject(err: unknown, bad: () => Error): MonioError {
  if (!isRecord(err) || typeof err.code !== "string" || typeof err.stage !== "string" ||
      typeof err.message !== "string" || typeof err.retryable !== "boolean") {
    throw bad();
  }
  const code = toErrorCode(err.code);
  if (!code) throw bad();
  if (err.nextAction !== undefined && err.nextAction !== null && typeof err.nextAction !== "string") {
    throw bad();
  }
  const nextAction = typeof err.nextAction === "string" ? err.nextAction : null;
  const correlationId = err.correlationId === undefined ? "" : err.correlationId;
  if (typeof correlationId !== "string") throw bad();
  const effect = err.effect === undefined ? "none" : err.effect;
  if (typeof effect !== "string") throw bad();
  if (err.reason !== undefined && err.reason !== null && typeof err.reason !== "string") {
    throw bad();
  }
  const reason = typeof err.reason === "string" ? err.reason : null;
  return new MonioError(code, err.stage, err.message, err.retryable, nextAction, correlationId, effect, reason);
}

function parseBatchResult(raw: unknown): BatchResult {
  const bad = () => new Error("malformed batch.run reply");
  if (!isRecord(raw) || !Array.isArray(raw.steps) || typeof raw.stopOnError !== "boolean") throw bad();
  const stoppedAt = raw.stoppedAt;
  if (stoppedAt !== null && (typeof stoppedAt !== "number" || !Number.isSafeInteger(stoppedAt) || stoppedAt < 0)) {
    throw bad();
  }
  const steps: BatchStepResult[] = [];
  for (const entry of raw.steps) {
    if (!isRecord(entry) || typeof entry.ok !== "boolean") throw bad();
    if (entry.ok) {
      steps.push({ ok: true, result: entry.result });
    } else {
      const err = entry.error;
      if (!isRecord(err) || typeof err.code !== "string" || typeof err.stage !== "string" ||
          typeof err.message !== "string" || typeof err.retryable !== "boolean") {
        throw bad();
      }
      steps.push({ ok: false, error: monioErrorFromData(err) });
    }
  }
  return { steps, stoppedAt, stopOnError: raw.stopOnError };
}

/** Validates and decodes a `batch.script` reply into a typed `ScriptResult`. */
export function parseScriptResult(raw: unknown): ScriptResult {
  const bad = () => new Error("malformed batch.script reply");
  if (!isRecord(raw) || !Array.isArray(raw.steps) || !isRecord(raw.vars) ||
      typeof raw.executedCalls !== "number" || !Number.isSafeInteger(raw.executedCalls) || raw.executedCalls < 0 ||
      typeof raw.stopOnError !== "boolean") {
    throw bad();
  }
  const stoppedAt = raw.stoppedAt;
  if (stoppedAt !== null && (typeof stoppedAt !== "number" || !Number.isSafeInteger(stoppedAt) || stoppedAt < 0)) {
    throw bad();
  }
  const steps: ScriptStepResult[] = [];
  for (const entry of raw.steps) {
    if (!isRecord(entry) || typeof entry.ok !== "boolean" || typeof entry.method !== "string") throw bad();
    const saveAs = entry.saveAs;
    if (saveAs !== undefined && typeof saveAs !== "string") throw bad();
    if (entry.ok) {
      steps.push(saveAs === undefined
        ? { ok: true, method: entry.method, result: entry.result }
        : { ok: true, method: entry.method, result: entry.result, saveAs });
    } else {
      const error = parseRpcErrorObject(entry.error, bad);
      steps.push(saveAs === undefined
        ? { ok: false, method: entry.method, error }
        : { ok: false, method: entry.method, error, saveAs });
    }
  }
  return {
    steps,
    vars: raw.vars,
    executedCalls: raw.executedCalls,
    stoppedAt,
    stopOnError: raw.stopOnError,
  };
}
export interface FrameMeta {
  hostEpoch: string; target: string; streamEpoch: number; seq: number; captureMonotonicNs: string;
  droppedBefore: number; ageMs: number; geometryRevision: number; pixelSize: [number, number]; format: string; status: string;
}
export interface Frame extends FrameMeta { payload: Uint8Array }

type Pending = { resolve(v: any): void; reject(e: unknown): void };

export class MonioClient implements AsyncDisposable {
  #sock: net.Socket;
  #sockPath = "";
  #buf = Buffer.alloc(0);
  #parts: Buffer[] = []; // chunks of a partial frame, joined once when the frame is complete
  #partLen = 0;
  #want = 0; // total bytes (header + body) needed before parsing again; 0 = unknown
  #next = 1;
  #pending = new Map<string, Pending>();
  #closed = false;
  #invalidated = false; // set by HostHandle.restart() BEFORE it kills the old child
  #hostId = "";
  #hostVersion = "";
  #connKey = "";
  #dataConnKeySupported = false;
  hello!: { major: number; minor: number; hostEpoch: string; hostProof?: string; features: string[];
    hostId?: string; protocolVersion?: string; minClientVersion?: string };

  private constructor(sock: net.Socket) {
    this.#sock = sock;
    sock.on("data", (d: Buffer) => this.#onData(d)); // typed: TS 5.9 infers string | Buffer
    const fail = () => this.#failAll(this.#invalidated ? hostRestartedError("client") : new Error("host connection closed"));
    sock.on("close", fail);
    sock.on("error", fail);
  }

  /**
   * The host process this client is pinned to (`hostId`, or the epoch when the host is older than 0.2). A restarted
   * host has a new one; every id the old host handed out is void.
   */
  get hostId(): string { return this.#hostId; }
  /** The host's own protocol version `"M.m"`. */
  get hostVersion(): string { return this.#hostVersion; }

  /**
   * Connect with the token file in runtimeDir (same-user filesystem access; see DEF-auth-1). `expectedHostId` pins the
   * host process: a different host id is refused as `stopped` + `hostRestarted`. A host that needs a newer client is
   * refused as `unsupported` + `versionMismatch` before any session.
   */
  static async connect(opts: { runtimeDir: string; name?: string; token?: string; expectedHostId?: string; signal?: AbortSignal }): Promise<MonioClient> {
    assertPrivateEndpoint(opts.runtimeDir);
    // A host started with --token-fd keeps the token in memory (no host.token file): pass it in.
    const token = opts.token ?? fs.readFileSync(path.join(opts.runtimeDir, "host.token"), "utf8");
    const sock = net.createConnection(path.join(opts.runtimeDir, "host.sock"));
    await new Promise<void>((res, rej) => {
      const onAbort = () => { sock.destroy(); rej(opts.signal!.reason ?? new Error("aborted")); };
      opts.signal?.addEventListener("abort", onAbort, { once: true });
      sock.once("connect", () => { opts.signal?.removeEventListener("abort", onAbort); res(); });
      sock.once("error", rej);
    });
    const c = new MonioClient(sock);
    c.#sockPath = path.join(opts.runtimeDir, "host.sock");
    try {
      // Challenge handshake: the token never crosses the socket and the host must prove it has it.
      const name = opts.name ?? "ts";
      const { serverNonce } = await c.call("host.challenge", {});
      const clientNonce = crypto.randomBytes(32).toString("hex");
      c.hello = await c.call("host.hello", {
        major: PROTOCOL_MAJOR, minor: PROTOCOL_MINOR, clientName: name, clientNonce,
        proof: proof(token, "client", [serverNonce, clientNonce, name]),
      });
      const want = proof(token, "host", [clientNonce, serverNonce, c.hello.hostEpoch]);
      const got = Buffer.from(String(c.hello.hostProof ?? ""));
      const exp = Buffer.from(want);
      if (got.length !== exp.length || !crypto.timingSafeEqual(got, exp)) throw new Error("host failed to prove it holds the token");
      // The host says which clients it still serves: refuse here (before any session) when we are too old.
      if (typeof c.hello.minClientVersion === "string") {
        const min = parseVersion(c.hello.minClientVersion);
        if (!min) throw new Error("host sent a malformed minClientVersion");
        if (min.major !== PROTOCOL_MAJOR || min.minor > PROTOCOL_MINOR) {
          throw new MonioError("unsupported", "client", `host needs client protocol ${c.hello.minClientVersion} or newer`,
            false, "upgrade", "", "none", "versionMismatch");
        }
      }
      c.#hostId = c.hello.hostId || c.hello.hostEpoch;
      c.#hostVersion = c.hello.protocolVersion ?? `${c.hello.major}.${c.hello.minor}`;
      // A6.2: check host version/feature support for connKey-bound data channels BEFORE dropping raw token.
      const hv = parseVersion(c.#hostVersion) ?? { major: c.hello.major, minor: c.hello.minor };
      c.#dataConnKeySupported = (hv.major > 0 || hv.minor >= 3) &&
        Array.isArray(c.hello.features) && c.hello.features.includes(DATA_CONN_KEY_FEATURE);
      c.#connKey = proof(token, "conn", [serverNonce, clientNonce]);
      if (opts.expectedHostId !== undefined && opts.expectedHostId !== c.#hostId) throw hostRestartedError("connect");
    } catch (e) { c.dispose(); throw e; }
    return c;
  }

  /** Called by HostHandle.restart() BEFORE it kills the old child: every later call fails `stopped` + `hostRestarted`. */
  invalidateForRestart(): void {
    this.#invalidated = true;
    this.#failAll(hostRestartedError("client"));
    this.#sock.destroy();
  }

  #onData(d: Buffer) {
    this.#parts.push(d);
    this.#partLen += d.length;
    if (this.#want > 0 && this.#partLen < this.#want) return; // still short of the known frame size: no copying
    this.#buf = Buffer.concat([this.#buf, ...this.#parts]);
    this.#parts = []; this.#partLen = 0; this.#want = 0;
    for (;;) {
      if (this.#buf.length < 4) return;
      const n = this.#buf.readUInt32BE(0);
      if (n === 0 || n > MAX_FRAME) { this.#failAll(new Error("illegal frame length")); this.#sock.destroy(); return; }
      if (this.#buf.length < 4 + n) { this.#want = 4 + n - this.#buf.length; return; }
      let msg: any;
      try { msg = JSON.parse(this.#buf.subarray(4, 4 + n).toString("utf8")); }
      catch { this.#failAll(new Error("malformed frame")); this.#sock.destroy(); return; }
      this.#buf = this.#buf.subarray(4 + n);
      const p = this.#pending.get(String(msg.id));
      if (!p) continue; // late reply to an aborted call
      this.#pending.delete(String(msg.id));
      if (msg.error) {
        const e = msg.error.data;
        if (!e || typeof e.code !== "string") { p.reject(new Error(`malformed error: ${JSON.stringify(msg.error)}`)); continue; }
        p.reject(monioErrorFromData(e));
      } else p.resolve(msg.result);
    }
  }
  #failAll(err: Error) {
    this.#closed = true;
    for (const p of this.#pending.values()) p.reject(err);
    this.#pending.clear();
  }

  /** Raw call. An aborted call rejects at once; its late reply is discarded. */
  call<T = any>(method: string, params: object = {}, signal?: AbortSignal): Promise<T> {
    if (this.#invalidated) return Promise.reject(hostRestartedError(method));
    if (this.#closed) return Promise.reject(new Error("client closed"));
    if (signal?.aborted) return Promise.reject(signal.reason);
    const id = String(this.#next++);
    const body = Buffer.from(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
    if (body.length > MAX_FRAME) return Promise.reject(new Error("request too large"));
    const head = Buffer.alloc(4);
    head.writeUInt32BE(body.length);
    return new Promise<T>((resolve, reject) => {
      const onAbort = () => { if (this.#pending.delete(id)) reject(signal!.reason); };
      // Remove the listener when the call settles, or long iterations leak one per read.
      this.#pending.set(id, {
        resolve: (v) => { signal?.removeEventListener("abort", onAbort); resolve(v); },
        reject: (e) => { signal?.removeEventListener("abort", onAbort); reject(e); },
      });
      signal?.addEventListener("abort", onAbort, { once: true });
      this.#sock.write(Buffer.concat([head, body]));
    });
  }

  /** Per-connection key derived at handshake (never the raw host token). Secret credential: MUST NOT be logged. */
  get connKey(): string { return this.#connKey; }

  /** Large-frame channel for a subscription: raw bytes, no base64, no 256 KiB limit. */
  async openDataChannel(subscription: string): Promise<DataChannel> {
    if (!this.#dataConnKeySupported) {
      throw new MonioError("unsupported", "capture.dataChannel",
        "host does not support protocol 0.3 connKey data-channel proofs", false, "upgrade", "", "none", "versionMismatch");
    }
    const t = await this.call("capture.dataChannel", { subscription });
    const p = proof(this.#connKey, "capture", [subscription, t.ticket]);
    return DataChannel.attachWithProof(this.#sockPath, "capture", subscription, t.ticket, p, t.maxFrameBytes);
  }

  /** Opens a session on the pinned host, declaring the protocol version this client speaks (`session.open`). */
  async openSession(request: string[] = ["metadata.list", "target.select", "screen.read"]): Promise<string> {
    return (await this.call("session.open", { purpose: "preview", request, hostId: this.#hostId, protocolVersion: PROTOCOL_VERSION })).session;
  }
  async targets(): Promise<TargetInfo[]> { return (await this.call("targets.list")).targets; }
  /** Ask the host to approve a target (host-side consent); returns it with its title. */
  pick(target: string): Promise<TargetInfo> { return this.call("targets.pick", { target }); }
  async subscribe(target: string, opts: { maxFps?: number } = {}): Promise<Subscription> {
    const r = await this.call("capture.subscribe", { target, maxFps: opts.maxFps ?? 30 });
    return new Subscription(this, r.subscription);
  }
  stop(): Promise<{ stopped: boolean; generation: number; releasedSubscriptions: number }> { return this.call("session.stop"); }
  permission(capability: string) { return this.call("permissions.check", { capability }); }
  /** Runs up to 32 RPC steps in order on this session through the host's single-call dispatch (`batch.run`, G11). */
  async batch(steps: readonly BatchStep[], opts: BatchOptions = {}): Promise<BatchResult> {
    const params: { steps: { method: string; params: Record<string, unknown> }[]; stopOnError?: boolean; maxSteps?: number } = {
      steps: steps.map((s) => ({ method: s.method, params: s.params ?? {} })),
    };
    if (opts.stopOnError !== undefined) params.stopOnError = opts.stopOnError;
    if (opts.maxSteps !== undefined) params.maxSteps = opts.maxSteps;
    const raw = await this.call<unknown>("batch.run", params, opts.signal);
    return parseBatchResult(raw);
  }

  /** Runs a bounded control-flow script (`batch.script`, G11) with `$var` interpolation, `if` branches, and `repeat` loops. */
  async runScript(steps: readonly ScriptOp[], opts: ScriptOptions = {}): Promise<ScriptResult> {
    const params: { steps: readonly ScriptOp[]; stopOnError?: boolean; maxSteps?: number } = { steps };
    if (opts.stopOnError !== undefined) params.stopOnError = opts.stopOnError;
    if (opts.maxSteps !== undefined) params.maxSteps = opts.maxSteps;
    const raw = await this.call<unknown>("batch.script", params, opts.signal);
    return parseScriptResult(raw);
  }

  dispose() { this.#closed = true; this.#connKey = ""; this.#sock.destroy(); }
  async [Symbol.asyncDispose]() { this.dispose(); }
}

/** Data connection bound to one session and subscription by a single-use ticket; pull model (latest wins). */
export class DataChannel implements AsyncDisposable {
  #sock: net.Socket;
  #chunks: Buffer[] = []; // received data, concatenated once per read (no quadratic re-copying)
  #len = 0;
  #waiter: (() => void) | null = null;
  #ended = false;
  #next = 1;
  #max: number;
  private constructor(sock: net.Socket, max: number) {
    this.#sock = sock; this.#max = max;
    sock.on("data", (d: Buffer) => { this.#chunks.push(d); this.#len += d.length; this.#wake(); });
    const end = () => { this.#ended = true; this.#wake(); };
    sock.on("close", end); sock.on("error", end);
  }
  #wake() { const w = this.#waiter; this.#waiter = null; w?.(); }
  async #need(n: number, signal?: AbortSignal): Promise<Buffer> {
    while (this.#len < n) {
      if (this.#ended) throw new Error("data channel closed");
      if (signal?.aborted) throw signal.reason;
      let onAbort: (() => void) | undefined;
      await new Promise<void>((res) => {
        this.#waiter = res;
        if (signal) { onAbort = () => res(); signal.addEventListener("abort", onAbort, { once: true }); }
      });
      if (signal && onAbort) signal.removeEventListener("abort", onAbort); // no listener left behind per wait
    }
    const all = this.#chunks.length === 1 ? this.#chunks[0] : Buffer.concat(this.#chunks, this.#len);
    const out = all.subarray(0, n);
    this.#chunks = all.length > n ? [all.subarray(n)] : [];
    this.#len = all.length - n;
    return out;
  }
  async #rpc(method: string, params: object, signal?: AbortSignal): Promise<any> {
    const id = String(this.#next++);
    const body = Buffer.from(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
    const head = Buffer.alloc(4); head.writeUInt32BE(body.length);
    this.#sock.write(Buffer.concat([head, body]));
    const n = (await this.#need(4, signal)).readUInt32BE(0);
    if (n === 0 || n > MAX_FRAME) { this.#sock.destroy(); throw new Error("illegal frame length"); }
    const msg = JSON.parse((await this.#need(n, signal)).toString("utf8"));
    if (String(msg.id) !== id) { this.#sock.destroy(); throw new Error("id mismatch"); }
    if (msg.error) {
      const e = msg.error.data;
      throw monioErrorFromData(e);
    }
    return msg.result;
  }
  static async attach(sockPath: string, ticket: string, max: number): Promise<DataChannel> {
    const sock = net.createConnection(sockPath);
    await new Promise<void>((res, rej) => { sock.once("connect", () => res()); sock.once("error", rej); });
    const d = new DataChannel(sock, max);
    try { await d.#rpc("data.attach", { ticket }); } catch (e) { d.dispose(); throw e; }
    return d;
  }
  static async attachWithProof(
    sockPath: string,
    kind: string,
    subscription: string,
    ticket: string,
    holderProof: string,
    max: number,
  ): Promise<DataChannel> {
    const sock = net.createConnection(sockPath);
    await new Promise<void>((res, rej) => { sock.once("connect", () => res()); sock.once("error", rej); });
    const d = new DataChannel(sock, max);
    try {
      await d.#rpc("data.attach", { kind, subscription, ticket, proof: holderProof });
    } catch (e) { d.dispose(); throw e; }
    return d;
  }
  /** Next frame; `latest: true` returns the newest without waiting. */
  async next(opts: { timeoutMs?: number; maxAgeMs?: number; latest?: boolean; signal?: AbortSignal } = {}): Promise<Frame> {
    try {
      const r = await this.#rpc("data.read", { timeoutMs: opts.timeoutMs ?? 1000, maxAgeMs: opts.maxAgeMs, latest: opts.latest ?? false }, opts.signal);
      const len = Number(r.len);
      if (!Number.isSafeInteger(len) || len < 0 || len > this.#max) { this.#sock.destroy(); throw new Error("frame larger than advertised cap"); }
      const payload = new Uint8Array(await this.#need(len, opts.signal));
      return { ...r.meta, payload };
    } catch (e) {
      // An abort mid-read leaves the byte stream half consumed: the channel cannot be reused.
      if (opts.signal?.aborted) this.#sock.destroy();
      throw e;
    }
  }
  dispose() { this.#sock.destroy(); }
  async [Symbol.asyncDispose]() { this.dispose(); }
}

export class Subscription implements AsyncIterable<Frame>, AsyncDisposable {
  #done = false;
  readonly id: string;
  readonly c: MonioClient;
  constructor(c: MonioClient, id: string) { this.c = c; this.id = id; }

  async next(opts: { timeoutMs?: number; signal?: AbortSignal } = {}): Promise<Frame> {
    const r = await this.c.call("capture.next", { subscription: this.id, timeoutMs: opts.timeoutMs ?? 1000 }, opts.signal);
    return { ...r.meta, payload: new Uint8Array(Buffer.from(r.payloadB64, "base64")) };
  }
  async latest(): Promise<Frame> {
    const r = await this.c.call("capture.latest", { subscription: this.id });
    return { ...r.meta, payload: new Uint8Array(Buffer.from(r.payloadB64, "base64")) };
  }
  /** Iterate newest-wins frames until aborted or disposed. Must be drained or disposed. */
  async *frames(opts: { signal?: AbortSignal } = {}): AsyncGenerator<Frame> {
    while (!this.#done && !opts.signal?.aborted) {
      try { yield await this.next({ timeoutMs: 250, signal: opts.signal }); }
      catch (e) {
        if (e instanceof MonioError && e.code === "freshUnavailable") continue; // nothing new yet
        if (opts.signal?.aborted || this.#done) return;
        throw e;
      }
    }
  }
  [Symbol.asyncIterator]() { return this.frames(); }
  /** Open the large-frame data channel for this subscription. */
  openDataChannel(): Promise<DataChannel> { return this.c.openDataChannel(this.id); }
  async dispose() {
    if (this.#done) return;
    this.#done = true;
    await this.c.call("capture.unsubscribe", { subscription: this.id }).catch(() => {});
  }
  async [Symbol.asyncDispose]() { await this.dispose(); }
}

/** Refuse to send the token to an impostor: private dir and socket owned by us (as the Rust client does). */
function assertPrivateEndpoint(dir: string) {
  const me = process.getuid?.();
  const d = fs.lstatSync(dir);
  const sock = fs.lstatSync(path.join(dir, "host.sock"));
  const bad = (m: string) => new Error(`untrusted host endpoint: ${m}`);
  if (d.isSymbolicLink() || !d.isDirectory() || d.uid !== me || (d.mode & 0o077) !== 0) throw bad("runtime dir must be a private directory owned by the current user");
  if (sock.isSymbolicLink() || sock.uid !== me || (sock.mode & 0o077) !== 0) throw bad("socket must be owned by the current user and private");
}

/** HMAC-SHA256 over labelled, length-prefixed parts (must match monio-native-core `proof`). */
function proof(token: string, label: string, parts: string[]): string {
  const h = crypto.createHmac("sha256", token);
  for (const p of [label, ...parts]) {
    const b = Buffer.from(p, "utf8");
    const len = Buffer.alloc(4); len.writeUInt32BE(b.length);
    h.update(len); h.update(b);
  }
  return h.digest("hex");
}

// Host lifecycle (spawn, single start per runtime dir, restart, stop, crash detection). See handle.ts.
export * from "./handle.ts";
