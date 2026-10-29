// The core client of one tab.
//
// One tab per origin opens the database (SYNC §9.4): it holds the Web Lock
// `inza-db`, runs the core worker, and syncs. Other tabs send operations to
// it over the BroadcastChannel `inza` and get the results back. When the
// leader tab closes, the lock passes to the next tab, which announces itself;
// followers then resend requests that had no answer.

import { authConfig, databaseName, getToken, session } from './auth'
import { type SyncStatus, type TabMessage, type WorkerRequest, type WorkerResponse, WRITE_OPS, opKey } from './protocol'
import type { CoreError, SyncReport } from './types'

const TAB = crypto.randomUUID()
const DEBOUNCE_MS = 2_000
const PERIOD_MS = 5 * 60_000

export class CoreCallError extends Error {
  constructor(public core: CoreError & { status?: number }) {
    super(core.message)
  }
}

type Pending = { op: string; args: Record<string, unknown>; resolve: (v: unknown) => void; reject: (e: unknown) => void }

class Core {
  leader = false
  private worker: Worker | null = null
  private workerReady: Promise<void> | null = null
  private workerSeq = 1
  private workerPending = new Map<number, (r: WorkerResponse) => void>()
  private seq = 1
  private pending = new Map<number, Pending>()
  private seen = new Set<string>()
  private bc: BroadcastChannel | null = null
  private changeListeners = new Set<(ops: string[]) => void>()
  private statusListeners = new Set<(s: SyncStatus) => void>()
  status: SyncStatus = { state: 'signed_out', lastSync: null, unacked: 0 }
  persisted: boolean | null = null
  started = false

  start() {
    if (this.started || typeof window === 'undefined') return
    this.started = true
    this.bc = new BroadcastChannel('inza')
    this.bc.onmessage = (e: MessageEvent<TabMessage>) => this.onTab(e.data)
    navigator.storage?.persisted?.().then((p) => (this.persisted = p))
    navigator.locks.request('inza-db', () => this.lead())
    // Followers ask the leader to sync when they come to the foreground.
    const poke = () => {
      if (document.visibilityState !== 'visible') return
      if (this.leader) this.syncSoon(0)
      else this.post({ type: 'poke' })
    }
    window.addEventListener('focus', poke)
    document.addEventListener('visibilitychange', () => {
      if (document.visibilityState === 'visible') poke()
      // Going to the background: send pending changes at once (SYNC §8.7).
      else if (this.leader && this.dirty) this.syncSoon(0)
    })
    window.addEventListener('online', () => (this.leader ? this.syncSoon(0) : this.post({ type: 'poke' })))
    if (!this.leader) this.post({ type: 'poke' })
  }

  // ---- leader ----

  private async lead(): Promise<void> {
    this.leader = true
    this.worker = new Worker(new URL('./core.worker.ts', import.meta.url), { type: 'module', name: 'inza-core' })
    this.worker.onmessage = (e: MessageEvent<WorkerResponse>) => {
      const cb = this.workerPending.get(e.data.id)
      this.workerPending.delete(e.data.id)
      cb?.(e.data)
    }
    this.workerReady = this.toWorker('open', { directory: 'inza', name: databaseName() }).then((r) => {
      if (!r.ok) throw new CoreCallError(r.error)
    })
    // The browser may delete OPFS data unless storage is persistent (SYNC §9.8).
    navigator.storage?.persist?.().then((p) => (this.persisted = p))
    try {
      await this.workerReady
    } catch (e) {
      console.error('inza: cannot open the database', e)
    }
    this.post({ type: 'leader', tab: TAB })
    // Requests this tab sent to a previous leader run here now.
    for (const [id, p] of this.pending) {
      this.pending.delete(id)
      this.exec(p.op, p.args).then(p.resolve, p.reject)
    }
    window.addEventListener('storage', (e) => {
      if (e.key === 'inza.session') this.syncSoon(0)
    })
    // Every 5 minutes while open, if no live socket (SYNC §8.8).
    setInterval(() => !this.live && this.syncSoon(0), PERIOD_MS)
    this.syncSoon(0)
    return new Promise<void>(() => {}) // hold the lock while the tab lives
  }

  private toWorker(op: string, args: Record<string, unknown>, transfer: Transferable[] = []): Promise<WorkerResponse> {
    const id = this.workerSeq++
    return new Promise((resolve) => {
      this.workerPending.set(id, resolve)
      this.worker!.postMessage({ id, op, args } satisfies WorkerRequest, transfer)
    })
  }

  /** Runs an operation in this tab's worker (leader only). */
  private async execRaw(op: string, args: Record<string, unknown>): Promise<WorkerResponse> {
    await this.workerReady
    if (op === 'fetchMedia') {
      // An on-demand download talks to the server: give the worker a token.
      const token = session() ? await getToken() : null
      if (!token) return { id: 0, ok: true, value: null }
      await this.toWorker('setAuth', { base: authConfig.server, token })
    }
    const transfer = Object.values(args).filter((v): v is ArrayBuffer => v instanceof ArrayBuffer)
    const r = await this.toWorker(op, args, transfer)
    if (r.ok && WRITE_OPS.has(opKey(op, args))) {
      const ops = [opKey(op, args)]
      this.post({ type: 'changed', ops })
      this.emitChanged(ops)
      this.dirty = true
      this.syncSoon(DEBOUNCE_MS)
    }
    return r
  }

  private async exec(op: string, args: Record<string, unknown>): Promise<unknown> {
    const r = await this.execRaw(op, args)
    if (!r.ok) throw new CoreCallError(r.error)
    return r.value
  }

  // ---- sync (leader only) ----

  private dirty = false
  private syncTimer: ReturnType<typeof setTimeout> | null = null
  private syncing = false
  private again = false
  private failures = 0

  /** Schedules a sync in `ms` (a sooner request replaces a later one). */
  syncSoon(ms: number) {
    if (!this.leader) {
      this.post({ type: 'poke' })
      return
    }
    if (this.syncTimer) clearTimeout(this.syncTimer)
    this.syncTimer = setTimeout(() => this.runSync(), ms)
  }

  private async runSync() {
    this.syncTimer = null
    if (this.syncing) {
      this.again = true
      return
    }
    if (!session()) {
      this.setStatus({ state: 'signed_out', lastSync: this.status.lastSync, unacked: this.status.unacked })
      return
    }
    this.syncing = true
    this.dirty = false
    this.setStatus({ ...this.status, state: 'syncing', message: undefined })
    try {
      let r = await this.syncOnce(false)
      if (!r.ok && r.error.status === 401) r = await this.syncOnce(true)
      if (r.ok) {
        const rep = r.value as SyncReport
        this.failures = 0
        this.setStatus({ state: 'idle', lastSync: Date.now(), unacked: rep.unacked })
        this.post({ type: 'changed', ops: ['sync'] })
        this.emitChanged(['sync'])
        if (!rep.done) this.syncSoon(1_000)
        else {
          await this.syncMedia()
          this.openLive()
        }
      } else {
        this.failures++
        const offline = r.error.status === 0 && !navigator.onLine
        this.setStatus({
          ...this.status,
          state: offline || r.error.status === 0 ? 'offline' : 'error',
          message: r.error.status === 401 ? 'Sign in again' : r.error.message,
        })
        // Exponential backoff with full jitter, 1 s base, 5 min cap (SYNC §9.7).
        const cap = Math.min(PERIOD_MS, 1_000 * 2 ** Math.min(this.failures, 12))
        this.syncSoon(Math.random() * cap)
      }
    } finally {
      this.syncing = false
      if (this.again) {
        this.again = false
        this.syncSoon(0)
      }
    }
  }

  private async syncOnce(forceToken: boolean): Promise<WorkerResponse> {
    const token = await getToken(forceToken)
    if (!token) return { id: 0, ok: false, error: { kind: 'auth', message: 'Sign in again', status: 401 } }
    await this.toWorker('setAuth', { base: authConfig.server, token })
    return this.execRaw('sync', {})
  }

  /** Media sync after an event sync (SYNC §10): uploads blobs the server
   *  lacks; prefetches the media of cards due soon, except on cellular or
   *  with Save-Data, where media comes on demand only. */
  private async syncMedia() {
    const c = (navigator as Navigator & { connection?: { type?: string; saveData?: boolean } }).connection
    const download = c && (c.saveData || c.type === 'cellular') ? 'none' : 'due_soon'
    const r = await this.toWorker('syncMedia', { download })
    if (!r.ok) {
      console.warn('inza: media sync failed', r.error.message)
      return
    }
    const rep = r.value as { downloaded: number; uploaded: number }
    if (rep.downloaded) {
      this.post({ type: 'changed', ops: ['media'] })
      this.emitChanged(['media'])
    }
  }

  // ---- live channel (SYNC §8.7) ----

  private ws: WebSocket | null = null
  private wsFailures = 0
  private wsTimer: ReturnType<typeof setTimeout> | null = null

  /** True while the live socket is open (then the 5-minute poll pauses). */
  get live(): boolean {
    return this.ws?.readyState === WebSocket.OPEN
  }

  /** Opens `GET /v1/sync/live`. Its first message is a sync request; then
   *  the server pushes new events. A push applies only if its `from_cursor`
   *  is the device cursor (the core checks); else one POST /v1/sync runs.
   *  On failure: POST as usual, and the socket opens again with backoff. */
  private async openLive() {
    if (this.ws || this.wsTimer || !session() || typeof WebSocket === 'undefined') return
    const token = await getToken()
    if (!token || this.ws) return
    const base = authConfig.server || location.origin
    const ws = new WebSocket(`${base.replace(/^http/, 'ws')}/v1/sync/live?access_token=${encodeURIComponent(token)}`)
    ws.binaryType = 'arraybuffer'
    this.ws = ws
    ws.onopen = async () => {
      const r = await this.toWorker('liveRequest', {})
      if (r.ok && ws.readyState === WebSocket.OPEN) ws.send(r.value as ArrayBuffer)
    }
    ws.onmessage = async (e: MessageEvent<ArrayBuffer>) => {
      if (!(e.data instanceof ArrayBuffer)) return
      this.wsFailures = 0
      const r = await this.toWorker('liveMessage', { bytes: e.data }, [e.data])
      if (r.ok && r.value === 'done') {
        this.setStatus({ ...this.status, state: 'idle', lastSync: Date.now(), message: undefined })
        this.post({ type: 'changed', ops: ['sync'] })
        this.emitChanged(['sync'])
        this.syncMedia()
      } else {
        this.syncSoon(0)
      }
    }
    ws.onclose = (e) => {
      if (this.ws === ws) this.ws = null
      if (!session()) return
      // 4001: the token expired; open again at once with a new one.
      const delay = e.code === 4001 ? 0 : Math.random() * Math.min(PERIOD_MS, 1_000 * 2 ** Math.min(++this.wsFailures, 12))
      this.wsTimer = setTimeout(() => {
        this.wsTimer = null
        if (e.code === 4001) getToken(true).then(() => this.openLive())
        else this.syncSoon(0) // POST first; a successful sync opens the socket again
      }, delay)
    }
  }

  private setStatus(s: SyncStatus) {
    this.status = s
    this.post({ type: 'sync-status', status: s })
    for (const l of this.statusListeners) l(s)
  }

  // ---- tabs ----

  private post(m: TabMessage) {
    this.bc?.postMessage(m)
  }

  private onTab(m: TabMessage) {
    switch (m.type) {
      case 'req': {
        if (!this.leader) return
        const key = `${m.tab}:${m.id}`
        if (this.seen.has(key)) return
        this.seen.add(key)
        this.execRaw(m.op, m.args).then((response) => this.post({ type: 'res', tab: m.tab, id: m.id, response }))
        return
      }
      case 'res': {
        if (m.tab !== TAB) return
        const p = this.pending.get(m.id)
        if (!p) return
        this.pending.delete(m.id)
        if (m.response.ok) p.resolve(m.response.value)
        else p.reject(new CoreCallError(m.response.error))
        return
      }
      case 'leader':
        for (const [id, p] of this.pending) this.post({ type: 'req', tab: TAB, id, op: p.op, args: p.args })
        return
      case 'changed':
        this.emitChanged(m.ops)
        return
      case 'sync-status':
        this.status = m.status
        for (const l of this.statusListeners) l(m.status)
        return
      case 'poke':
        if (this.leader) {
          this.setStatus(this.status)
          this.syncSoon(0)
        }
        return
      case 'reload':
        location.reload()
        return
    }
  }

  // ---- public API ----

  /** Runs a core operation in the leader tab's worker. */
  run<T = unknown>(op: string, args: Record<string, unknown> = {}): Promise<T> {
    this.start()
    if (this.leader) return this.exec(op, args) as Promise<T>
    const id = this.seq++
    return new Promise<T>((resolve, reject) => {
      this.pending.set(id, { op, args, resolve: resolve as (v: unknown) => void, reject })
      this.post({ type: 'req', tab: TAB, id, op, args })
    })
  }

  /** `inza_core::api` operation by name. */
  call<T = unknown>(op: string, args: Record<string, unknown> = {}): Promise<T> {
    return this.run<T>('call', { op, args })
  }

  onChanged(f: (ops: string[]) => void): () => void {
    this.changeListeners.add(f)
    return () => this.changeListeners.delete(f)
  }

  onStatus(f: (s: SyncStatus) => void): () => void {
    this.statusListeners.add(f)
    return () => this.statusListeners.delete(f)
  }

  private emitChanged(ops: string[]) {
    for (const l of this.changeListeners) l(ops)
  }

  /** Reloads every tab (after the account, and so the database, changes). */
  reloadAll() {
    this.post({ type: 'reload' })
    location.reload()
  }
}

export const core = new Core()
