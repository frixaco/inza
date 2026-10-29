// The core client of one tab (SYNC §9.4).
//
// One tab per origin opens the database: it holds the Web Lock `inza-db`,
// runs the core worker, and syncs. Other tabs send their operations to it
// over the BroadcastChannel `inza` and get the results back. When that tab
// closes, the lock passes to the next tab, which announces itself; the
// other tabs then send again the requests that had no answer.

import { databaseName, session } from './auth'
import { type CoreFailure, type SyncStatus, type TabMessage, type WorkerRequest, type WorkerResponse, isWrite, opName } from './protocol'
import { SyncLoop } from './sync'

const TAB = crypto.randomUUID()

/** One worker operation, recorded for the performance test
 *  (e2e/perf.spec.ts) when localStorage `inza.perf` is set: the whole
 *  round trip, the time inside the worker, and (mode `bytes`) the size of
 *  the answer as JSON. */
export interface PerfOp {
  op: string
  at: number
  ms: number
  workerMs: number
  bytes: number
}
const PERF_MODE = typeof localStorage === 'undefined' ? null : localStorage.getItem('inza.perf')
/** `bytes` also measures answer sizes; that costs main-thread time, so the
 *  timing runs use `1`. */
const PERF = PERF_MODE === '1' || PERF_MODE === 'bytes'
const perfOps: PerfOp[] = []
if (PERF) (globalThis as { __inzaPerf?: PerfOp[] }).__inzaPerf = perfOps

/** True when a failed write looks like a full storage: SQLite's own
 *  errors for it (after one, SQLite has already rolled back, so the core's
 *  rollback fails), or a quota that is (nearly) used up. */
async function storageFull(message: string): Promise<boolean> {
  if (/QuotaExceeded|disk is full|SQLITE_FULL|disk I\/O error|cannot rollback - no transaction is active/i.test(message)) return true
  const e = await navigator.storage?.estimate?.().catch(() => null)
  return !!e && e.quota != null && e.usage != null && e.quota - e.usage < 1 << 20
}

export class CoreCallError extends Error {
  constructor(public core: CoreFailure) {
    super(core.message)
  }
}

/** The message of any error a core call can throw. */
export function errorMessage(e: unknown): string {
  return e instanceof Error ? e.message : String(e)
}

/** A write whose answer was lost when the tab holding the database closed. */
function lostWrite(): CoreCallError {
  return new CoreCallError({ kind: 'interrupted', message: 'The Inza tab that held the database closed. Check whether the change was saved, then try again.' })
}

type Waiting = { op: string; args: Record<string, unknown>; resolve: (v: unknown) => void; reject: (e: unknown) => void }

class Core {
  leader = false
  /** The database could not be opened: every call fails with this. */
  fatal: CoreFailure | null = null
  persisted: boolean | null = null
  /** Resolves when this tab opened the database (or failed to): the wasm
   *  and the app files are then in the HTTP cache. */
  opened: Promise<void>
  private markOpened!: () => void
  /** Until the tab that holds the database reports, sync is in progress. */
  status: SyncStatus = { state: session() ? 'syncing' : 'signed_out', lastSync: null, unacked: 0 }

  private started = false
  private bc: BroadcastChannel | null = null
  private worker: Worker | null = null
  private ready: Promise<void> | null = null
  private workerSeq = 1
  private workerWaiting = new Map<number, (r: WorkerResponse) => void>()
  private seq = 1
  private waiting = new Map<number, Waiting>()
  private answered = new Set<string>()
  private sync: SyncLoop | null = null
  private changeListeners = new Set<(ops: string[]) => void>()

  constructor() {
    this.opened = new Promise((ok) => (this.markOpened = ok))
  }
  private statusListeners = new Set<() => void>()

  start() {
    if (this.started || typeof window === 'undefined') return
    this.started = true
    this.bc = new BroadcastChannel('inza')
    this.bc.onmessage = (e: MessageEvent<TabMessage>) => this.onTab(e.data)
    navigator.storage?.persisted?.().then((p) => (this.persisted = p))
    navigator.locks.request('inza-db', () => this.lead())
    const poke = () => (this.leader ? this.sync?.soon(0) : this.post({ type: 'poke' }))
    window.addEventListener('focus', poke)
    window.addEventListener('online', poke)
    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState === 'visible') poke()
      else if (this.leader) this.sync?.background()
    })
    this.post({ type: 'hello' })
  }

  // ---- the tab that holds the database ----

  private async lead(): Promise<void> {
    this.leader = true
    this.worker = new Worker(new URL('./core.worker.ts', import.meta.url), { type: 'module', name: 'inza-core' })
    this.worker.onmessage = (e: MessageEvent<WorkerResponse>) => {
      const done = this.workerWaiting.get(e.data.id)
      this.workerWaiting.delete(e.data.id)
      done?.(e.data)
    }
    // The account this database belongs to (null: opened signed out).
    const account = session()?.account ?? null
    this.ready = this.open(databaseName())
    try {
      await this.ready
      if (PERF) performance.mark('inza:db-open')
    } catch (e) {
      this.fatal = (e as CoreCallError).core
    }
    this.markOpened()
    // The browser may delete OPFS data unless storage is persistent (SYNC §9.8).
    navigator.storage?.persist?.().then((p) => (this.persisted = p))
    this.sync = new SyncLoop(
      account,
      (op, args = {}, transfer = []) => this.toWorker(op, args, transfer),
      (s) => this.setStatus(s),
      (ops) => this.announce(ops),
    )
    this.status = this.fatal ? { state: 'error', lastSync: null, unacked: 0, message: 'The database is not open.' } : this.sync.status
    this.notifyStatus()
    this.announceLeader()
    if (this.fatal) this.reopen()
    // Requests this tab sent to a previous holder: reads run here; writes
    // may already have run there, so they fail instead of running twice.
    for (const [id, w] of this.waiting) {
      this.waiting.delete(id)
      if (isWrite(w.op, w.args)) w.reject(lostWrite())
      else this.exec(w.op, w.args).then(w.resolve, w.reject)
    }
    // Another tab signed in, out, or as someone else: this database belongs
    // to the old account, so open the right one.
    window.addEventListener('storage', (e) => {
      if (e.key === 'inza.session' && (session()?.account ?? null) !== account) location.reload()
    })
    if (!this.fatal) this.sync.soon(0)
    return new Promise<void>(() => {}) // hold the lock while the tab lives
  }

  /** Opens the database. Right after a leader change the old worker may
   *  still hold the OPFS files for a moment, so failures are retried. */
  private async open(name: string): Promise<void> {
    for (let attempt = 0; ; attempt++) {
      const r = await this.toWorker('open', { name, perf: PERF })
      if (r.ok) return
      if (attempt === 4) throw new CoreCallError(r.error)
      await new Promise((ok) => setTimeout(ok, 250 * 2 ** attempt))
    }
  }

  /** The database did not open (often: another tab, perhaps of an older
   *  Inza without the lock, still holds its files). Try again until it
   *  opens; then every page loads again. */
  private async reopen() {
    for (;;) {
      await new Promise((ok) => setTimeout(ok, 3_000))
      const r = await this.toWorker('open', { name: databaseName() })
      if (!r.ok) continue
      this.fatal = null
      this.ready = Promise.resolve()
      this.status = this.sync!.status
      this.notifyStatus()
      this.announceLeader()
      this.announce(['open'])
      this.sync!.soon(0)
      return
    }
  }

  private announceLeader() {
    this.post({ type: 'leader', tab: TAB, status: this.status, fatal: this.fatal })
  }

  private toWorker(op: string, args: Record<string, unknown> = {}, transfer: Transferable[] = []): Promise<WorkerResponse> {
    const id = this.workerSeq++
    return new Promise((resolve) => {
      const t = performance.now()
      this.workerWaiting.set(id, !PERF ? resolve : (r) => {
        const ms = performance.now() - t
        const name = op === 'call' ? `call:${String(args.op)}` : op
        const v = r.ok ? r.value : null
        const bytes = PERF_MODE !== 'bytes' || v == null ? 0 : v instanceof ArrayBuffer ? v.byteLength : JSON.stringify(v).length
        perfOps.push({ op: name, at: t, ms, workerMs: (r.ok && r.ms) || 0, bytes })
        resolve(r)
      })
      this.worker!.postMessage({ id, op, args } satisfies WorkerRequest, transfer)
    })
  }

  private async execRaw(op: string, args: Record<string, unknown>): Promise<WorkerResponse> {
    if (this.fatal) return { id: 0, ok: false, error: this.fatal }
    await this.ready?.catch(() => {})
    if (this.fatal) return { id: 0, ok: false, error: this.fatal }
    // An on-demand download talks to the server: the worker needs a token.
    if (op === 'fetchMedia' && !(await this.sync!.authorize())) return { id: 0, ok: true, value: null }
    const transfer = Object.values(args).filter((v): v is ArrayBuffer => v instanceof ArrayBuffer)
    const r = await this.toWorker(op, args, transfer)
    if (!r.ok && isWrite(op, args) && (await storageFull(r.error.message))) {
      // The core's error for a full disk does not say so (it reports the
      // failed rollback); the learner needs to know why.
      return { ...r, error: { ...r.error, kind: 'storage_full', message: `Inza could not write to this browser's storage, most likely because it is full, so the change was not saved. Free some space (other sites' data, or close private windows) and try again. (${r.error.message})` } }
    }
    if (r.ok && isWrite(op, args)) {
      this.announce([opName(op, args)])
      this.sync!.changed()
    }
    return r
  }

  private async exec(op: string, args: Record<string, unknown>): Promise<unknown> {
    const r = await this.execRaw(op, args)
    if (!r.ok) throw new CoreCallError(r.error)
    return r.value
  }

  private setStatus(s: SyncStatus) {
    this.status = s
    this.post({ type: 'status', status: s })
    this.notifyStatus()
  }

  // ---- tabs ----

  private post(m: TabMessage) {
    this.bc?.postMessage(m)
  }

  /** Tells this tab and the others that data changed. */
  private announce(ops: string[]) {
    this.post({ type: 'changed', ops })
    for (const l of this.changeListeners) l(ops)
  }

  private notifyStatus() {
    for (const l of this.statusListeners) l()
  }

  private onTab(m: TabMessage) {
    switch (m.type) {
      case 'hello':
        if (this.leader && this.sync) this.announceLeader()
        return
      case 'req': {
        if (!this.leader) return
        // A request sent again after a leader change may reach this tab twice.
        const key = `${m.tab}:${m.id}`
        if (this.answered.has(key)) return
        this.answered.add(key)
        this.execRaw(m.op, m.args).then((response) => this.post({ type: 'res', tab: m.tab, id: m.id, response }))
        return
      }
      case 'res': {
        if (m.tab !== TAB) return
        const w = this.waiting.get(m.id)
        if (!w) return
        this.waiting.delete(m.id)
        if (m.response.ok) w.resolve(m.response.value)
        else w.reject(new CoreCallError(m.response.error))
        return
      }
      case 'leader':
        this.status = m.status
        this.fatal = m.fatal
        this.notifyStatus()
        for (const [id, w] of this.waiting) {
          if (!isWrite(w.op, w.args)) {
            this.post({ type: 'req', tab: TAB, id, op: w.op, args: w.args })
            continue
          }
          // The previous holder may have run it: never run a write twice.
          this.waiting.delete(id)
          w.reject(lostWrite())
        }
        return
      case 'changed':
        for (const l of this.changeListeners) l(m.ops)
        return
      case 'status':
        this.status = m.status
        this.notifyStatus()
        return
      case 'poke':
        if (this.leader) this.sync?.soon(0)
        return
      case 'reload':
        location.reload()
        return
    }
  }

  // ---- public API ----

  /** Runs a worker operation in the tab that holds the database. */
  run<T = unknown>(op: string, args: Record<string, unknown> = {}): Promise<T> {
    this.start()
    if (this.leader) return this.exec(op, args) as Promise<T>
    const id = this.seq++
    return new Promise<T>((resolve, reject) => {
      this.waiting.set(id, { op, args, resolve: resolve as (v: unknown) => void, reject })
      this.post({ type: 'req', tab: TAB, id, op, args })
    })
  }

  /** An `inza_core::api` operation by name (crates/core/src/api.rs). */
  call<T = unknown>(op: string, args: Record<string, unknown> = {}): Promise<T> {
    return this.run<T>('call', { op, args })
  }

  /** Syncs now (from any tab). */
  syncNow() {
    if (this.leader) this.sync?.soon(0)
    else this.post({ type: 'poke' })
  }

  onChanged(f: (ops: string[]) => void): () => void {
    this.changeListeners.add(f)
    return () => this.changeListeners.delete(f)
  }

  onStatus(f: () => void): () => void {
    this.statusListeners.add(f)
    return () => this.statusListeners.delete(f)
  }

  /** Reloads every tab: the account, and so the database, changed. */
  reloadAll() {
    this.post({ type: 'reload' })
    location.reload()
  }
}

export const core = new Core()
if (PERF) (globalThis as { __inzaCore?: Core }).__inzaCore = core
