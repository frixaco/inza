// The core client of one tab (SYNC §9.4).
//
// One tab per origin opens the database: it holds the Web Lock `inza-db`,
// runs the core worker, and syncs. Other tabs send their operations to it
// over the BroadcastChannel `inza` and get the results back. When that tab
// closes, the lock passes to the next tab, which announces itself; the
// other tabs then send again the reads that had no answer, and fail the
// writes, which may have run already.

import { session } from './auth'
import { CoreCallError, lostWrite, storageFullError } from './errors'
import { PERF, recordOp } from './perf'
import { type CoreFailure, type Own, type SyncStatus, type TabMessage, type WorkerRequest, type WorkerResponse, isWrite, opName } from './protocol'
import { databaseName, persistStorage, storageFull, storagePersisted } from './storage'
import { SyncLoop } from './sync'

const TAB = crypto.randomUUID()

type Waiting = { op: string; args: Record<string, unknown>; resolve: (v: unknown) => void; reject: (e: unknown) => void }

const sleep = (ms: number) => new Promise((ok) => setTimeout(ok, ms))
const failed = (error: CoreFailure): WorkerResponse => ({ id: 0, ok: false, error })
const isUndo = (op: string, args: Record<string, unknown>) => op === 'undo' || (op === 'call' && args.op === 'undo')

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
  /** The tab that holds the database, as it last announced itself. */
  private leaderTab: string | null = null
  private worker: Worker | null = null
  /** Resolves when the database open finished, opened or not. */
  private ready: Promise<void> | null = null
  private workerSeq = 1
  private workerWaiting = new Map<number, (r: WorkerResponse) => void>()
  private seq = 1
  /** This tab's requests to the tab that holds the database. */
  private waiting = new Map<number, Waiting>()
  /** Requests of other tabs this tab ran (`tab:id`). */
  private answered = new Set<string>()
  private sync: SyncLoop | null = null
  /** The tab that made the newest changes. The tabs share one core
   *  connection, so `undo_own` cannot tell them apart; a tab undoes only
   *  its own changes, as one window of an app does (crates/core,
   *  `Store::undo_own`). The holder keeps it; every change announces it,
   *  so the next holder knows. Null: no change since the first tab opened
   *  the database. */
  private own: Own | null = null
  private changeListeners = new Set<(ops: string[]) => void>()
  private statusListeners = new Set<() => void>()

  constructor() {
    this.opened = new Promise((ok) => (this.markOpened = ok))
  }

  start() {
    if (this.started || typeof window === 'undefined') return
    this.started = true
    this.bc = new BroadcastChannel('inza')
    this.bc.onmessage = (e: MessageEvent<TabMessage>) => this.onTab(e.data)
    storagePersisted().then((p) => (this.persisted = p))
    navigator.locks.request('inza-db', () => this.lead())
    window.addEventListener('focus', () => this.syncNow())
    window.addEventListener('online', () => this.syncNow())
    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState === 'visible') this.syncNow()
      else if (this.leader) this.sync?.background()
    })
    this.post({ type: 'hello' })
  }

  // ---- the tab that holds the database ----

  private async lead(): Promise<void> {
    this.leader = true
    this.leaderTab = TAB
    // The account this database belongs to (null: opened signed out).
    const account = session()?.account ?? null
    this.ready = this.open().then((e) => void (this.fatal = e))
    await this.ready
    if (PERF && !this.fatal) performance.mark('inza:db-open')
    this.markOpened()
    // The browser may delete OPFS data unless storage is persistent (SYNC §9.8).
    persistStorage().then((p) => (this.persisted = p))
    this.sync = new SyncLoop(
      account,
      (op, args = {}, transfer = []) => this.toWorker(op, args, transfer),
      (s) => this.setStatus(s),
      (ops) => this.announce(ops),
    )
    this.publish()
    this.resend()
    // Another tab signed in, out, or as someone else: this database belongs
    // to the old account, so open the right one.
    window.addEventListener('storage', (e) => {
      if (e.key === 'inza.session' && (session()?.account ?? null) !== account) location.reload()
    })
    if (this.fatal) this.reopen()
    else this.sync.soon(0)
    return new Promise<void>(() => {}) // hold the lock while the tab lives
  }

  /** Opens the database; the error when it did not open. Right after a
   *  leader change the old worker may still hold the OPFS files for a
   *  moment, so it tries a few times. */
  private async open(): Promise<CoreFailure | null> {
    let error: CoreFailure | null = null
    for (let attempt = 0; attempt < 5; attempt++) {
      if (attempt) await sleep(250 * 2 ** (attempt - 1))
      const r = await this.toWorker('open', { name: databaseName(), perf: PERF })
      if (r.ok) return null
      error = r.error
    }
    return error
  }

  /** The database did not open (often: another tab, perhaps of an older
   *  Inza without the lock, still holds its files). Try again until it
   *  opens; then every page loads again. */
  private async reopen() {
    while (this.fatal) {
      await sleep(3_000)
      if ((await this.toWorker('open', { name: databaseName(), perf: PERF })).ok) this.fatal = null
    }
    this.publish()
    this.announce(['open'])
    this.sync!.soon(0)
  }

  /** Tells every tab this tab's status and that it holds the database. */
  private publish() {
    this.status = this.fatal ? { state: 'error', lastSync: null, unacked: 0, message: 'The database is not open.' } : this.sync!.status
    this.notifyStatus()
    this.announceLeader()
  }

  private announceLeader() {
    this.post({ type: 'leader', tab: TAB, status: this.status, fatal: this.fatal })
  }

  /** Starts the core worker. If its script does not load (the network,
   *  or a new version of Inza replaced the files), every waiting call fails
   *  with `load` and the next call starts a new worker. */
  private spawn(): Worker {
    const w = new Worker(new URL('./core.worker.ts', import.meta.url), { type: 'module', name: 'inza-core' })
    w.onmessage = (e: MessageEvent<WorkerResponse>) => {
      const done = this.workerWaiting.get(e.data.id)
      this.workerWaiting.delete(e.data.id)
      done?.(e.data)
    }
    let answered = false
    w.addEventListener('message', () => (answered = true))
    w.onerror = (e) => {
      // Only a script that never ran: a worker that answers keeps its
      // database open and reports its own errors.
      if (answered || this.worker !== w) return
      e.preventDefault()
      w.terminate()
      this.worker = null
      const error: CoreFailure = { kind: 'load', message: e.message || 'the core worker script did not load' }
      for (const [id, done] of this.workerWaiting) done({ id, ok: false, error })
      this.workerWaiting.clear()
    }
    return w
  }

  private toWorker(op: string, args: Record<string, unknown> = {}, transfer: Transferable[] = []): Promise<WorkerResponse> {
    const id = this.workerSeq++
    this.worker ??= this.spawn()
    return new Promise((resolve) => {
      const at = performance.now()
      this.workerWaiting.set(id, PERF ? (r) => (recordOp(opName(op, args), at, r), resolve(r)) : resolve)
      this.worker!.postMessage({ id, op, args } satisfies WorkerRequest, transfer)
    })
  }

  /** Runs an operation of tab `from` in the worker. */
  private async execRaw(op: string, args: Record<string, unknown>, from: string): Promise<WorkerResponse> {
    if (this.fatal) return failed(this.fatal)
    await this.ready
    if (this.fatal) return failed(this.fatal)
    const notOwn = this.notOwnUndo(op, args, from)
    if (notOwn) return notOwn
    // An on-demand download talks to the server: the worker needs a token.
    if (op === 'fetchMedia' && !(await this.sync!.authorize())) return { id: 0, ok: true, value: null }
    const transfer = Object.values(args).filter((v): v is ArrayBuffer => v instanceof ArrayBuffer)
    const r = await this.toWorker(op, args, transfer)
    if (!isWrite(op, args)) return r
    if (!r.ok) return (await storageFull(r.error.message)) ? failed(storageFullError(r.error)) : r
    this.ownWrite(op, args, from)
    this.announce([opName(op, args)])
    this.sync!.changed()
    return r
  }

  /** The answer to an undo (or its label) that would take back another
   *  tab's change; null when the operation may run. */
  private notOwnUndo(op: string, args: Record<string, unknown>, from: string): WorkerResponse | null {
    if (!this.own || (this.own.tab === from && this.own.writes > 0)) return null
    if (op === 'call' && args.op === 'undo_label') return { id: 0, ok: true, value: null }
    if (isUndo(op, args)) return failed({ kind: 'undo_blocked', message: 'Not undone: another Inza tab changed this account after your last change here.' })
    return null
  }

  private ownWrite(op: string, args: Record<string, unknown>, from: string) {
    if (isUndo(op, args)) {
      if (this.own) this.own.writes--
      return
    }
    if (this.own?.tab !== from) this.own = { tab: from, writes: 0 }
    this.own.writes++
  }

  private async exec(op: string, args: Record<string, unknown>): Promise<unknown> {
    const r = await this.execRaw(op, args, TAB)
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
    this.post({ type: 'changed', ops, own: this.own })
    for (const l of this.changeListeners) l(ops)
  }

  private notifyStatus() {
    for (const l of this.statusListeners) l()
  }

  /** Requests this tab sent to a holder that is gone: reads go again (to
   *  the new holder, or run here when this tab is it); writes may already
   *  have run there, so they fail instead of running twice. */
  private resend() {
    for (const [id, w] of this.waiting) {
      if (isWrite(w.op, w.args)) {
        this.waiting.delete(id)
        w.reject(lostWrite())
      } else if (this.leader) {
        this.waiting.delete(id)
        this.exec(w.op, w.args).then(w.resolve, w.reject)
      } else {
        this.post({ type: 'req', tab: TAB, id, op: w.op, args: w.args })
      }
    }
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
        this.execRaw(m.op, m.args, m.tab).then((response) => this.post({ type: 'res', tab: m.tab, id: m.id, response }))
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
      case 'leader': {
        this.status = m.status
        this.fatal = m.fatal
        this.notifyStatus()
        // The same tab announces itself again (to a new tab, or after its
        // database opened late): it still runs what it was sent.
        if (m.tab === this.leaderTab) return
        this.leaderTab = m.tab
        this.resend()
        return
      }
      case 'changed':
        this.own = m.own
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
