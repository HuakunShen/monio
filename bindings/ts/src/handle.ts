// HostHandle: owns one monio-host child process for an embedder (Node or Bun). TS twin of
// native/client/src/handle.rs and swift/Sources/MonioHostHandle. The child is a REAL process; which provider it
// serves depends on `args` (`--synthetic` is the SIMULATED provider). The token is generated per launch and handed
// to the child over fd 3; it is never written to argv or the environment.
// Erasable TypeScript only (node >= 22.18 and bun, no build step).
import { spawn, type ChildProcess } from "node:child_process";
import { EventEmitter } from "node:events";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { MonioClient } from "./index.ts";

const START_TIMEOUT_MS = 10_000;
const KILL_TIMEOUT_MS = 5_000;

/** How to start one host. `--runtime-dir DIR`, `--token-fd 3` and `--require-challenge` are added by `start`. */
export interface HostOptions {
  /** Path to the monio-host binary. */
  hostBin: string;
  /** Private runtime directory (0700, short path: unix socket limit). Created if missing. */
  runtimeDir: string;
  /** Extra host flags, e.g. `["--synthetic", "--approve", "all", "--grant", "screen.read"]`. */
  args?: string[];
  /** Child environment. Defaults to this process's environment. */
  env?: NodeJS.ProcessEnv;
}

export type HostErrorKind = "spawn" | "startTimeout" | "notRunning" | "io";

/** Host lifecycle failure (not a host refusal: those are `MonioError`). */
export class HostError extends Error {
  readonly kind: HostErrorKind;
  constructor(kind: HostErrorKind, message: string) {
    super(message);
    this.name = "HostError";
    this.kind = kind;
  }
}

export interface HostExitStatus { code: number | null; signal: string | null }

/**
 * `restarted` fires once per successful `restart()`, after the new child is ready. `exited` fires only when a
 * child exits on its own (a crash or an outside kill). A stop or restart this handle started is not an exit.
 * Embedders drop sessions, tickets and MCP connections on either event.
 */
export interface HostEvents {
  restarted: (generation: number) => void;
  exited: (status: HostExitStatus) => void;
}

/** Shared state of one host. It never refers to the `HostHandle`, so dropping the handle can stop the child. */
class HostCore {
  readonly opts: HostOptions;
  readonly events = new EventEmitter();
  child: ChildProcess | null = null;
  /** The token handed to the current child over fd 3. Kept in memory only: a --token-fd host writes no token file. */
  token = "";
  generation = 0;
  stopped = false;
  /** Serializes start, restart and stop so they never interleave. */
  queue: Promise<unknown> = Promise.resolve();
  /** Clients connected through this handle (weak: a client the caller drops is forgotten). */
  clients: WeakRef<MonioClient>[] = [];
  constructor(opts: HostOptions) { this.opts = opts; }
}

/**
 * Invalidates every client connected before a restart. It runs BEFORE the old child is killed (fail closed), so their
 * next call fails `stopped` + `hostRestarted`, even when it races the kill, and never reaches the new host.
 */
function invalidateClients(core: HostCore): void {
  const live = core.clients.map((r) => r.deref()).filter((c): c is MonioClient => c !== undefined);
  core.clients = [];
  for (const c of live) c.invalidateForRestart();
}

/** Process-wide registry: resolved runtime dir -> the live handle that owns its child. Weak: never keeps a host alive. */
const registry = new Map<string, WeakRef<HostHandle>>();
/** Single in-flight start per runtime dir, so concurrent starts spawn exactly one child. */
const inflight = new Map<string, Promise<HostHandle>>();
/** Drop without stop/dispose still kills the child once the wrapper is garbage collected. */
const reaper = new FinalizationRegistry<HostCore>((core) => {
  const c = core.child;
  core.child = null;
  if (c && c.exitCode === null && c.signalCode === null) c.kill("SIGKILL");
});

function isLive(c: ChildProcess): boolean {
  return c.exitCode === null && c.signalCode === null;
}

/** Spawns the child with the token on fd 3 and resolves once its stderr says "ready" (as the Rust and Swift handles do). */
function launchChild(o: HostOptions): Promise<{ child: ChildProcess; token: string }> {
  return new Promise<{ child: ChildProcess; token: string }>((resolve, reject) => {
    try {
      fs.mkdirSync(o.runtimeDir, { recursive: true, mode: 0o700 });
    } catch (e) {
      reject(new HostError("spawn", `runtime dir: ${(e as Error).message}`));
      return;
    }
    const token = crypto.randomBytes(32).toString("hex");
    const child = spawn(o.hostBin,
      ["--runtime-dir", o.runtimeDir, "--token-fd", "3", "--require-challenge", ...(o.args ?? [])],
      { stdio: ["ignore", "pipe", "pipe", "pipe"], env: o.env ?? process.env });

    let ready = false;
    let settled = false;
    let window = "";
    const timer = setTimeout(() => fail(new HostError("startTimeout", "host did not report ready within 10 s")), START_TIMEOUT_MS);
    const fail = (err: HostError) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (isLive(child)) child.kill("SIGKILL");
      reject(err);
    };
    child.on("error", (e) => fail(new HostError("spawn", `cannot start host: ${e.message}`)));
    child.once("exit", (code, signal) => {
      if (!ready) fail(new HostError("spawn", `host exited before it was ready (code ${code}, signal ${signal})`));
    });
    // Drain stdout for the child's whole life so the pipe never fills.
    child.stdout?.resume();
    child.stderr?.setEncoding("utf8");
    child.stderr?.on("data", (d: string) => {
      if (ready) return;
      window = (window + d).slice(-256); // "ready" may straddle two chunks
      if (window.includes("ready")) {
        ready = true;
        settled = true;
        clearTimeout(timer);
        resolve({ child, token });
      }
    });
    // The token goes over fd 3, then EOF, so the host's bounded read returns at once.
    const fd3 = child.stdio[3] as NodeJS.WritableStream | null | undefined;
    fd3?.on("error", () => {}); // a child that died first must not turn into an unhandled error
    fd3?.end(token);
  });
}

/** Marks the child as ours (so its exit is not reported as a crash), kills it and waits for the exit. */
function killAndWait(core: HostCore, child: ChildProcess): Promise<void> {
  if (core.child === child) core.child = null;
  if (!isLive(child)) return Promise.resolve();
  return new Promise<void>((resolve, reject) => {
    const timer = setTimeout(() => reject(new HostError("io", "host did not exit after SIGKILL")), KILL_TIMEOUT_MS);
    child.once("exit", () => { clearTimeout(timer); resolve(); });
    child.kill("SIGKILL");
  });
}

/** Records the live child and reports its unexpected exit. Listeners close over the core, never the handle. */
function attach(core: HostCore, child: ChildProcess): void {
  core.child = child;
  child.on("exit", (code, signal) => {
    if (core.child !== child) return; // stop or restart replaced it: our own kill
    core.child = null;
    core.events.emit("exited", { code, signal } satisfies HostExitStatus);
  });
}

/** One monio-host child, shared by every caller that starts the same runtime dir. Dispose (or drop) kills it. */
export class HostHandle implements AsyncDisposable {
  readonly #core: HostCore;

  private constructor(core: HostCore) {
    this.#core = core;
    reaper.register(this, core);
  }

  /**
   * Starts a host for `opts.runtimeDir`, or returns the live handle that already owns it. Concurrent callers share
   * one in-flight start, so only one child is spawned.
   */
  static start(opts: HostOptions): Promise<HostHandle> {
    const key = path.resolve(opts.runtimeDir);
    const pending = inflight.get(key);
    if (pending) return pending;
    const live = registry.get(key)?.deref();
    if (live?.isRunning) return Promise.resolve(live);
    const p = (async () => {
      const core = new HostCore({ ...opts, runtimeDir: key });
      const { child, token } = await launchChild(core.opts);
      attach(core, child);
      core.token = token;
      core.generation = 1;
      const h = new HostHandle(core);
      registry.set(key, new WeakRef(h));
      return h;
    })().finally(() => { inflight.delete(key); });
    inflight.set(key, p);
    return p;
  }

  /** 1 after start, +1 on every successful restart. */
  get generation(): number { return this.#core.generation; }

  /** Process id of the current child (0 when there is none). */
  get pid(): number { return this.#core.child?.pid ?? 0; }

  /** True while the child process is alive and this handle was not stopped. */
  get isRunning(): boolean {
    const c = this.#core.child;
    return !this.#core.stopped && c !== null && isLive(c);
  }

  /**
   * Connects a new authenticated client with the token held in memory (the challenge proves it to the host).
   * `expectedHostId` pins the host process: a restarted host is refused as `stopped` + `hostRestarted`.
   */
  async client(name = "ts", opts: { expectedHostId?: string } = {}): Promise<MonioClient> {
    if (!this.isRunning) throw new HostError("notRunning", "host is not running");
    const c = await MonioClient.connect({ runtimeDir: this.#core.opts.runtimeDir, name, token: this.#core.token,
      expectedHostId: opts.expectedHostId });
    this.#core.clients.push(new WeakRef(c));
    return c;
  }

  /** Kills the old child, starts a new one and bumps the generation. Clients connected before this fail their next call. */
  restart(): Promise<number> {
    return this.#serial(async () => {
      const core = this.#core;
      invalidateClients(core); // before the kill: old clients get `hostRestarted`, never a generic I/O error
      const old = core.child;
      if (old) await killAndWait(core, old);
      const { child, token } = await launchChild(core.opts);
      attach(core, child);
      core.token = token;
      core.stopped = false;
      core.generation += 1;
      core.events.emit("restarted", core.generation);
      return core.generation;
    });
  }

  /** Kills and reaps the child. Idempotent: a second call returns without error. */
  stop(): Promise<void> {
    return this.#serial(async () => {
      const core = this.#core;
      core.stopped = true;
      const old = core.child;
      if (old) await killAndWait(core, old);
    });
  }

  /** Registers a listener for `restarted` or `exited`. Returns the function that removes it. */
  on<K extends keyof HostEvents>(name: K, cb: HostEvents[K]): () => void {
    const events = this.#core.events;
    events.on(name, cb as (...args: unknown[]) => void);
    return () => { events.off(name, cb as (...args: unknown[]) => void); };
  }

  #serial<T>(fn: () => Promise<T>): Promise<T> {
    const core = this.#core;
    const run = core.queue.then(() => fn());
    core.queue = run.then(() => undefined, () => undefined);
    return run;
  }

  async [Symbol.asyncDispose](): Promise<void> {
    await this.stop();
  }
}
