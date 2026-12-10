// Sync scheduling for the tab that holds the database (SYNC §8.7, §8.8,
// §9.7, §10). The core does the protocol; this decides when it runs and
// carries its messages.
//
// - Triggers: start, foreground, network back, 2 s after the last local
//   change, at once when the tab goes to the background with unsent
//   changes, every 5 minutes while no live socket is open.
// - One sync is a run of rounds. A round is a request the core makes, sent
//   as a live-socket message while the socket is open, else as
//   `POST /v1/sync` with `fetch`, and the answer the core applies (§8.7).
//   The request runs here, so a slow or stuck server never holds up the
//   database. What a round cannot do (a snapshot, a repair, a new device
//   ID) runs the core's own sync in the worker, in steps whose requests go
//   out with `fetch` (core.worker.ts), so it does not hold the database
//   either.
// - Failures back off exponentially with full jitter (1 s base, 5 min cap),
//   or as long as the server's Retry-After says.
// - After a sync that reaches the head: media sync, then the live socket
//   (`/v1/sync/live`). The core applies the server's pushes when they
//   follow the device cursor.
// - Waits use the monotonic clock: the device clock can jump.

import { config, getToken, session } from './auth'
import type { CoreFailure, SyncStatus, WorkerResponse } from './protocol'
import { FULL_STORAGE } from './storage'
import { fmtSecs } from '../lib/format'
import type { SyncReport } from './types'

const DEBOUNCE_MS = 2_000
const PERIOD_MS = 5 * 60_000
/** A live request without an answer in this time falls back to POST. */
const LIVE_REPLY_MS = 15_000
/** A `POST /v1/sync` (at most 1 MiB each way, §8.6) without an answer in
 *  this time: the server counts as not reachable. */
const POST_REPLY_MS = 30_000
/** Socket rounds of one sync before the rest go by POST. */
const MAX_LIVE_ROUNDS = 3
/** Rounds of one sync before the core's own sync takes over. */
const MAX_ROUNDS = 16
/** A socket that brought nothing for this long gets a round of its own: a
 *  half-open socket (nothing comes back) then falls back to POST, so the
 *  device does not wait for pushes that never arrive. */
const HEARTBEAT_MS = 60_000

/** Monotonic milliseconds: unlike `Date.now()`, a clock change does not
 *  move it. */
const now = () => performance.now()

/** Runs one operation in the core worker. */
export type WorkerCall = (op: string, args?: Record<string, unknown>, transfer?: Transferable[]) => Promise<WorkerResponse>

/** What the core says after it applied an answer (`next_name` in
 *  crates/core/src/http.rs). */
type Next = 'done' | 'again' | 'snapshot' | 'reidentify' | 'repair' | 'backoff' | 'blocked'

type Failed = { ok: false; error: CoreFailure }

/** A round's result: what the core says next, or why it failed. */
type Round = { ok: true; next: Next } | Failed

/** How a sync ended. `again`: it made progress, and runs again now.
 *  `unacked`: the local changes still unsent, when known. */
type Ended = { ok: true; next: 'done' | 'again' | 'backoff' | 'blocked'; unacked?: number } | Failed

/** A zstd frame (§12), told by its magic number. */
const isZstd = (b: Uint8Array) => b[0] === 0x28 && b[1] === 0xb5 && b[2] === 0x2f && b[3] === 0xfd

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
  // The server's rate limit for the account (SYNC §9.7).
  if (e.status === 429) return { ...base, state: 'error', message: `This account sent too many requests. Inza tries again ${e.retryAfterMs ? `in ${fmtSecs(e.retryAfterMs / 1000)}` : 'soon'}.` }
  if (e.status && e.status >= 500) return { ...base, state: 'error', message: `The server failed (HTTP ${e.status}). Inza tries again soon.` }
  // Changes from the server could not be written here.
  if (FULL_STORAGE.test(e.message)) return { ...base, state: 'error', message: "This browser's storage is full, so Inza cannot save the changes it syncs. Free some space (other sites' data, or close private windows); Inza tries again." }
  return { ...base, state: 'error', message: e.message }
}

/** Whether a live message answers a request: a `SyncResponse` is a CBOR
 *  map whose key 0 is an integer, a push (a bare `SyncOk`) has the epoch, a
 *  byte string, at key 0 (crates/server/src/live.rs). Null for a zstd frame
 *  (§12), which cannot be told apart without decoding. */
export function liveReply(b: Uint8Array): boolean | null {
  if (isZstd(b)) return null
  // Map header (major type 5): the length is in the first byte up to 23,
  // else in the next 1, 2, 4 or 8 bytes; 0xbf is an indefinite map.
  if (b[0] >> 5 !== 5) return null
  const info = b[0] & 0x1f
  const at = info < 24 || info === 31 ? 1 : info <= 27 ? 1 + 2 ** (info - 24) : -1
  if (at < 0 || b[at] !== 0x00) return null
  return b[at + 1] >> 5 === 0
}

export class SyncLoop {
  status: SyncStatus
  private timer: ReturnType<typeof setTimeout> | null = null
  private running = false
  private again = false
  private dirty = false
  private failures = 0
  /** No sync before this `now()` (backoff, Retry-After; Infinity after 426). */
  private notBefore = 0
  /** Local writes so far. A round that ends `done` leaves unsent only the
   *  writes made after its request was built. */
  private writes = 0
  private ws: WebSocket | null = null
  private wsFailures = 0
  private wsTimer: ReturnType<typeof setTimeout> | null = null
  /** Takes the answer to the live request in flight, or null when the
   *  socket closed or did not answer. Only one sync request is in flight
   *  (§8.5). */
  private reply: ((r: Round | null) => void) | null = null
  /** When the socket last brought a message (`now()`). */
  private heard = 0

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
    setInterval(() => this.live && !this.running && now() - this.heard > HEARTBEAT_MS && this.soon(0), HEARTBEAT_MS / 4)
  }

  /** True while the live socket is open; the 5-minute poll pauses. */
  get live(): boolean {
    return this.ws?.readyState === WebSocket.OPEN
  }

  /** Schedules a sync in `ms`; a sooner request replaces a later one. */
  soon(ms: number) {
    const wait = Math.max(ms, this.notBefore - now())
    if (wait === Infinity) return
    if (this.timer) clearTimeout(this.timer)
    this.timer = setTimeout(() => this.run(), wait)
  }

  /** A local change: send it 2 s after the last one. */
  changed() {
    this.dirty = true
    this.writes++
    if (this.account) this.set({ ...this.status, unacked: this.status.unacked + 1 })
    this.soon(DEBOUNCE_MS)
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

  /** True while the signed-in account is the one whose database is open. */
  private ours(): boolean {
    return this.account !== null && session()?.account === this.account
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
    // A socket round with no local change (a push follow-up, the
    // heartbeat) does not show as syncing: it may wait for an answer.
    if (this.dirty || !this.live) this.set({ ...this.status, state: 'syncing', message: undefined })
    this.dirty = false
    let ok = false
    try {
      ok = await this.finish(await this.sync())
    } finally {
      this.running = false
      if (this.again && ok) {
        this.again = false
        this.soon(0)
      }
    }
  }

  /** One sync: rounds over the socket while it is open (a few), then over
   *  POST; the core's own sync for what rounds cannot do, or after many
   *  rounds that did not finish. */
  private async sync(): Promise<Ended> {
    for (let round = 0; round < MAX_ROUNDS; round++) {
      const from = this.writes
      const r = await this.round(this.live && round < MAX_LIVE_ROUNDS)
      if (!r) continue // the socket closed or did not answer: POST next
      if (!r.ok) return r
      if (r.next === 'done' || r.next === 'again') this.onChanged(['sync'])
      if (r.next === 'again') continue
      // Done means the outbox was empty when the core applied the answer
      // (crates/sync/src/device/pull.rs): only later writes are unsent.
      if (r.next === 'done') return { ok: true, next: 'done', unacked: this.writes - from }
      if (r.next === 'backoff' || r.next === 'blocked') return { ok: true, next: r.next }
      break // a snapshot, a repair, a new device ID
    }
    return this.coreSync()
  }

  /** One round (§8.2): the core's request over the socket or as
   *  `POST /v1/sync`, and the core applies the answer. Null when the
   *  socket closed or did not answer in time. */
  private async round(socket: boolean): Promise<Round | null> {
    const req = await this.worker('liveRequest')
    if (!req.ok) return req
    const body = req.value as ArrayBuffer
    if (socket) return this.overSocket(body)
    let res = await this.post(body, false)
    // A token the server refuses: renew it once and try again.
    if (!res.ok && res.error.status === 401) res = await this.post(body, true)
    if (!res.ok) return res
    const m = await this.worker('liveMessage', { bytes: res.body }, [res.body])
    return m.ok ? { ok: true, next: m.value as Next } : m
  }

  /** Sends a request on the live socket; `ws.onmessage` applies the
   *  answer and hands over what the core says. */
  private overSocket(body: ArrayBuffer): Promise<Round | null> {
    const ws = this.ws
    if (!ws || ws.readyState !== WebSocket.OPEN) return Promise.resolve(null)
    return new Promise((resolve) => {
      const answer = (r: Round | null) => {
        if (this.reply !== answer) return
        clearTimeout(timer)
        this.reply = null
        resolve(r)
      }
      const timer = setTimeout(() => {
        answer(null)
        ws.close()
      }, LIVE_REPLY_MS)
      this.reply = answer
      ws.send(body)
    })
  }

  /** One `POST /v1/sync` with a body the core made (§12: zstd or plain
   *  CBOR, told by the first bytes). */
  private async post(body: ArrayBuffer, renew: boolean): Promise<{ ok: true; body: ArrayBuffer } | Failed> {
    const token = await getToken(renew)
    if (!token) return { ok: false, error: { kind: 'auth', message: 'Sign in again.', status: 401 } }
    try {
      const r = await fetch(`${config.server}/v1/sync`, {
        method: 'POST',
        headers: { Authorization: `Bearer ${token}`, 'Content-Type': `application/vnd.inza.sync+cbor${isZstd(new Uint8Array(body)) ? '+zstd' : ''}` },
        body,
        signal: AbortSignal.timeout(POST_REPLY_MS),
      })
      const answer = await r.arrayBuffer()
      if (r.status === 200) return { ok: true, body: answer }
      const retry = r.headers.get('Retry-After')
      const retryAfterMs = retry && /^\d+$/.test(retry) ? Number(retry) * 1000 : undefined
      return { ok: false, error: { kind: 'http', message: `The server answered HTTP ${r.status}.`, status: r.status, retryAfterMs } }
    } catch (e) {
      const why = e instanceof DOMException && e.name === 'TimeoutError' ? `no answer in ${POST_REPLY_MS / 1000} s` : e instanceof Error ? e.message : String(e)
      return { ok: false, error: { kind: 'network', message: `The server cannot be reached: ${why}`, status: 0 } }
    }
  }

  /** The core's own sync, in steps in the worker (SYNC §8.5). */
  private async coreSync(): Promise<Ended> {
    let r = await this.coreSyncWith(false)
    // A token the server refuses: renew it once and try again.
    if (!r.ok && r.error.status === 401) r = await this.coreSyncWith(true)
    if (!r.ok) return r
    const rep = r.value as SyncReport
    this.onChanged(['sync'])
    const next = rep.blocked ? 'blocked' : rep.backoff ? 'backoff' : rep.done ? 'done' : 'again'
    return { ok: true, next, unacked: rep.unacked }
  }

  private async coreSyncWith(renew: boolean): Promise<WorkerResponse> {
    const token = await getToken(renew)
    if (!token) return { id: 0, ok: false, error: { kind: 'auth', message: 'Sign in again.', status: 401 } }
    await this.worker('setAuth', { base: config.server, token })
    return this.worker('sync')
  }

  /** Shows how the sync ended and schedules the next one; false when it
   *  failed and a backoff is set. */
  private async finish(e: Ended): Promise<boolean> {
    if (!e.ok) {
      this.failures++
      this.set(failedStatus(e.error, this.status))
      this.notBefore = this.status.state === 'outdated' ? Infinity : now() + backoffMs(this.failures, e.error.retryAfterMs)
      this.soon(0)
      return false
    }
    const unacked = e.unacked ?? this.status.unacked
    if (e.next === 'blocked') {
      // Pulled events this version cannot read (SYNC §9.6): local changes
      // are still pushed; try again later.
      this.set({ state: 'blocked', lastSync: Date.now(), unacked, message: 'Another device uses a newer version of Inza. Reload the page to update.' })
      this.notBefore = now() + PERIOD_MS
      this.soon(0)
      return false
    }
    if (e.next === 'backoff') {
      // The server asked to wait, or does not know an event of this
      // version yet (`unsupported`, §9.6): the event stays unsent.
      this.failures++
      this.set({ state: 'error', lastSync: this.status.lastSync, unacked, message: 'The server asked Inza to wait. Inza tries again soon.' })
      this.notBefore = now() + backoffMs(this.failures)
      this.soon(0)
      return false
    }
    this.notBefore = 0
    this.failures = 0
    this.set({ state: 'idle', lastSync: Date.now(), unacked })
    if (e.next === 'again') {
      this.soon(0)
      return true
    }
    await this.media()
    this.openLive()
    return true
  }

  /** Uploads blobs the server lacks; prefetches media of cards due soon,
   *  except on cellular or Save-Data, where media comes on demand only. */
  private async media() {
    const c = (navigator as Navigator & { connection?: { type?: string; saveData?: boolean } }).connection
    const download = c && (c.saveData || c.type === 'cellular') ? 'none' : 'due_soon'
    // The worker's requests carry the token it was given last.
    if (!(await this.authorize())) return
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
    // The first request registers the socket; then the server pushes.
    ws.onopen = () => {
      this.heard = now()
      this.soon(0)
    }
    ws.onmessage = async (e: MessageEvent<ArrayBuffer>) => {
      if (!(e.data instanceof ArrayBuffer)) return
      this.wsFailures = 0
      this.heard = now()
      // Read before the bytes move to the worker.
      const answer = this.reply && liveReply(new Uint8Array(e.data)) !== false ? this.reply : null
      const r = await this.worker('liveMessage', { bytes: e.data }, [e.data])
      // An answer the core could not apply: the round goes by POST.
      if (answer && this.reply === answer) return answer(r.ok ? { ok: true, next: r.value as Next } : null)
      // A push (or a reply nobody waits for any more).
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
      this.reply?.(null)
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
