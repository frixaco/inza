// Sync scheduling for the tab that holds the database (SYNC §8.7, §8.8,
// §9.7, §10). The core does the protocol; this decides when it runs.
//
// - Triggers: start, foreground, network back, 2 s after the last local
//   change, at once when the tab goes to the background with unsent
//   changes, every 5 minutes while no live socket is open.
// - Failures back off exponentially with full jitter (1 s base, 5 min cap),
//   or as long as the server's Retry-After says.
// - After a sync that reaches the head: media sync, then the live socket
//   (`/v1/sync/live`), whose pushes the core applies when they follow the
//   device cursor. Anything else falls back to one POST.

import { config, getToken, session } from './auth'
import type { CoreFailure, SyncStatus, WorkerResponse } from './protocol'

const DEBOUNCE_MS = 2_000
const PERIOD_MS = 5 * 60_000

/** Runs one operation in the core worker. */
export type WorkerCall = (op: string, args?: Record<string, unknown>, transfer?: Transferable[]) => Promise<WorkerResponse>

interface SyncReport {
  done: boolean
  backoff: boolean
  blocked: boolean
  unacked: number
}

/** Full jitter: a random delay below `min(cap, base · 2^n)`. */
export function backoffMs(failures: number, retryAfterMs?: number): number {
  if (retryAfterMs) return retryAfterMs
  return Math.random() * Math.min(PERIOD_MS, 1_000 * 2 ** Math.min(failures, 12))
}

/** What a failed sync means for the learner. */
export function failedStatus(e: CoreFailure, prev: SyncStatus): SyncStatus {
  const base = { lastSync: prev.lastSync, unacked: prev.unacked }
  if (e.status === 0) return { ...base, state: 'offline', message: navigator.onLine ? 'The server cannot be reached.' : 'This device is offline.' }
  if (e.status === 401) return { ...base, state: 'error', message: 'The sign-in expired. Sign in again.' }
  if (e.status === 426) return { ...base, state: 'outdated', message: 'This version of Inza is too old for the server. Reload the page to update.' }
  if (e.status === 429) return { ...base, state: 'error', message: 'The server is busy. Inza tries again soon.' }
  if (e.status && e.status >= 500) return { ...base, state: 'error', message: `The server failed (HTTP ${e.status}). Inza tries again soon.` }
  return { ...base, state: 'error', message: e.message }
}

export class SyncLoop {
  status: SyncStatus
  private timer: ReturnType<typeof setTimeout> | null = null
  private running = false
  private again = false
  private dirty = false
  private failures = 0
  private ws: WebSocket | null = null
  private wsFailures = 0
  private wsTimer: ReturnType<typeof setTimeout> | null = null
  /** No sync before this time (backoff, Retry-After; Infinity after 426). */
  private notBefore = 0

  constructor(
    /** The account whose database the worker has open; null when it was
     *  opened signed out. Sync runs only while that account is signed in. */
    private account: string | null,
    private worker: WorkerCall,
    private onStatus: (s: SyncStatus) => void,
    private onChanged: (ops: string[]) => void,
  ) {
    this.status = { state: account ? 'syncing' : 'signed_out', lastSync: null, unacked: 0 }
    setInterval(() => !this.live && this.soon(0), PERIOD_MS)
  }

  /** True while the live socket is open; the 5-minute poll pauses. */
  get live(): boolean {
    return this.ws?.readyState === WebSocket.OPEN
  }

  /** Schedules a sync in `ms`; a sooner request replaces a later one. */
  soon(ms: number) {
    const wait = Math.max(ms, this.notBefore - Date.now())
    if (wait === Infinity) return
    if (this.timer) clearTimeout(this.timer)
    this.timer = setTimeout(() => this.run(), wait)
  }

  /** A local change: send it 2 s after the last one. */
  changed() {
    this.dirty = true
    if (this.account) this.set({ ...this.status, unacked: this.status.unacked + 1 })
    this.soon(DEBOUNCE_MS)
  }

  /** True while the signed-in account is the one whose database is open. */
  private ours(): boolean {
    return this.account !== null && session()?.account === this.account
  }

  /** The tab goes to the background: send unsent changes now. */
  background() {
    if (this.dirty) this.soon(0)
  }

  /** Gives the worker a fresh token, for requests other than sync. */
  async authorize(): Promise<boolean> {
    const token = await getToken()
    if (!token) return false
    await this.worker('setAuth', { base: config.server, token })
    return true
  }

  private set(s: SyncStatus) {
    this.status = s
    this.onStatus(s)
  }

  private async run() {
    this.timer = null
    if (this.running) {
      this.again = true
      return
    }
    if (!this.ours()) {
      // Signed out, or another account signed in: this database must never
      // sync with its token. The tab reloads with the right database.
      this.set({ ...this.status, state: 'signed_out', message: undefined })
      return
    }
    this.running = true
    this.dirty = false
    this.set({ ...this.status, state: 'syncing', message: undefined })
    let ok = false
    try {
      ok = await this.once()
    } finally {
      this.running = false
      if (this.again && ok) {
        this.again = false
        this.soon(0)
      }
    }
  }

  /** One sync; false when it failed and a backoff is set. */
  private async once(): Promise<boolean> {
    let r = await this.sync(false)
    // A token the server refuses: renew it once and try again.
    if (!r.ok && r.error.status === 401) r = await this.sync(true)
    if (!r.ok) {
      this.failures++
      this.set(failedStatus(r.error, this.status))
      this.notBefore = this.status.state === 'outdated' ? Infinity : Date.now() + backoffMs(this.failures, r.error.retryAfterMs)
      this.soon(0)
      return false
    }
    this.notBefore = 0
    const rep = r.value as SyncReport
    this.onChanged(['sync'])
    if (rep.blocked) {
      // Pulled events this version cannot read (SYNC §9.6): local changes
      // are still pushed; try again later.
      this.set({ state: 'blocked', lastSync: Date.now(), unacked: rep.unacked, message: 'Another device uses a newer version of Inza. Reload the page to update.' })
      this.notBefore = Date.now() + PERIOD_MS
      this.soon(0)
      return false
    }
    if (rep.backoff) {
      this.failures++
      this.set({ state: 'error', lastSync: this.status.lastSync, unacked: rep.unacked, message: 'The server asked Inza to wait. Inza tries again soon.' })
      this.notBefore = Date.now() + backoffMs(this.failures)
      this.soon(0)
      return false
    }
    this.failures = 0
    this.set({ state: 'idle', lastSync: Date.now(), unacked: rep.unacked })
    if (!rep.done) {
      this.soon(0)
      return true
    }
    await this.media()
    this.openLive()
    return true
  }

  private async sync(renew: boolean): Promise<WorkerResponse> {
    const token = await getToken(renew)
    if (!token) return { id: 0, ok: false, error: { kind: 'auth', message: 'Sign in again.', status: 401 } }
    await this.worker('setAuth', { base: config.server, token })
    return this.worker('sync')
  }

  /** Uploads blobs the server lacks; prefetches media of cards due soon,
   *  except on cellular or Save-Data, where media comes on demand only. */
  private async media() {
    const c = (navigator as Navigator & { connection?: { type?: string; saveData?: boolean } }).connection
    const download = c && (c.saveData || c.type === 'cellular') ? 'none' : 'due_soon'
    const r = await this.worker('syncMedia', { download })
    if (!r.ok) {
      console.warn('inza: media sync failed:', r.error.message)
      return
    }
    if ((r.value as { downloaded: number }).downloaded) this.onChanged(['media'])
  }

  private async openLive() {
    if (this.ws || this.wsTimer || !this.ours() || typeof WebSocket === 'undefined') return
    const token = await getToken()
    if (!token || this.ws) return
    const base = config.server || location.origin
    const ws = new WebSocket(`${base.replace(/^http/, 'ws')}/v1/sync/live?access_token=${encodeURIComponent(token)}`)
    ws.binaryType = 'arraybuffer'
    this.ws = ws
    ws.onopen = async () => {
      // The first message is a sync request; then the server pushes.
      if (this.running) return // a POST is in flight; the server pushes after it anyway
      const r = await this.worker('liveRequest')
      if (r.ok && ws.readyState === WebSocket.OPEN) ws.send(r.value as ArrayBuffer)
    }
    ws.onmessage = async (e: MessageEvent<ArrayBuffer>) => {
      if (!(e.data instanceof ArrayBuffer)) return
      this.wsFailures = 0
      const r = await this.worker('liveMessage', { bytes: e.data }, [e.data])
      if (r.ok && r.value === 'done') {
        this.set({ ...this.status, state: 'idle', lastSync: Date.now(), message: undefined })
        this.onChanged(['sync'])
        this.media()
      } else {
        this.soon(0)
      }
    }
    ws.onclose = (e) => {
      if (this.ws === ws) this.ws = null
      if (!this.ours()) return
      // 4001: the token expired. Open again at once with a new one.
      const expired = e.code === 4001
      this.wsTimer = setTimeout(
        () => {
          this.wsTimer = null
          if (expired) getToken(true).then(() => this.openLive())
          else this.soon(0) // a POST first; when it succeeds, the socket opens again
        },
        expired ? 0 : backoffMs(++this.wsFailures),
      )
    }
  }
}
