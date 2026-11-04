/// <reference lib="webworker" />
// The core worker: owns the account database (SQLite in OPFS) through the
// Rust core compiled to WASM (crates/wasm). Only the tab that holds the
// `inza-db` Web Lock starts it (SYNC §9.4).
//
// HTTP never blocks the worker for sync rounds or media: the tab sends the
// sync rounds (sync.ts), and media runs here in steps (`mediaSync`,
// `mediaFetch`) whose requests go out with `fetch`, so other operations run
// while a transfer waits. Only the core's own sync (a snapshot, a repair, a
// new device ID) calls a blocking `request`, done with synchronous XHR.

import init, {
  InzaStore, type MediaJob, type PreparedPackage,
  compareTyped, maxFileBytes, maxPackageBytes, prepareImportFiles, prepareImportZip,
} from 'inza-wasm'
import wasmUrl from '../../../../crates/wasm/pkg/inza_wasm_bg.wasm?url'
import type { CoreFailure, WorkerRequest, WorkerResponse } from './protocol'

declare const self: DedicatedWorkerGlobalScope

let store: InzaStore | null = null
let opening: Promise<void> | null = null
const packages = new Map<number, PreparedPackage>()
let nextHandle = 1
let server = { base: '', token: null as string | null }
/** Measurements for the performance test (e2e/perf.spec.ts), on only when
 *  the tab opens the database with `perf` (localStorage `inza.perf` = 1). */
let perf: { memory: WebAssembly.Memory | null; writes: number; writeBytes: number; flushes: number; initMs: number; openMs: number } | null = null

/** Counts OPFS writes (the SQLite VFS uses sync access handles). */
function countOpfsWrites() {
  const P = (self as unknown as { FileSystemSyncAccessHandle?: { prototype: { write: (...a: unknown[]) => number; flush: () => void } } }).FileSystemSyncAccessHandle?.prototype
  if (!P || !perf) return
  const p = perf
  const write = P.write
  const flush = P.flush
  P.write = function (this: unknown, ...a: unknown[]) {
    p.writes++
    p.writeBytes += (a[0] as ArrayBufferView).byteLength
    return write.apply(this, a)
  }
  P.flush = function (this: unknown) {
    p.flushes++
    return flush.apply(this)
  }
}

// ---- HTTP ----

/** A request the core makes (crates/core/src/http.rs, `HttpRequest`). */
interface HttpRequest {
  method: string
  path: string
  contentType: string | null
  range: string | null
  body: Uint8Array
}

/** An answer as the core takes it; `error`: the request got no answer. */
type HttpResult = { status: number; contentType: string; body: Uint8Array; retryAfterMs?: number } | { error: string }

/** How long one request may take. Server requests carry at most 1 MiB
 *  (SYNC §8.6); media files go to the object store and can be large. */
const SERVER_TIMEOUT_MS = 30_000
const MEDIA_TIMEOUT_MS = 120_000

/** An absolute URL is a presigned object-store URL (SYNC §10): it is sent
 *  as it is, without the JWT, and a PUT body has no `Content-Type`, which
 *  the signature does not cover. */
const presigned = (path: string) => path.startsWith('https://') || path.startsWith('http://')

function headers(r: HttpRequest): Record<string, string> {
  const h: Record<string, string> = {}
  if (!presigned(r.path) && server.token) h.Authorization = `Bearer ${server.token}`
  if (!presigned(r.path) && r.contentType) h['Content-Type'] = r.contentType
  if (r.range) h.Range = r.range
  return h
}

const retryAfter = (v: string | null) => (v && /^\d+$/.test(v) ? Number(v) * 1000 : undefined)

/** One request with `fetch`. A request without an answer in time counts
 *  as one that did not reach the server. */
async function send(r: HttpRequest): Promise<HttpResult> {
  const timeout = presigned(r.path) ? MEDIA_TIMEOUT_MS : SERVER_TIMEOUT_MS
  try {
    const res = await fetch(presigned(r.path) ? r.path : server.base + r.path, {
      method: r.method,
      headers: headers(r),
      body: r.method === 'GET' ? undefined : (r.body as Uint8Array<ArrayBuffer>),
      signal: AbortSignal.timeout(timeout),
    })
    const body = new Uint8Array(await res.arrayBuffer())
    return { status: res.status, contentType: res.headers.get('Content-Type') ?? '', body, retryAfterMs: retryAfter(res.headers.get('Retry-After')) }
  } catch (e) {
    const timedOut = e instanceof DOMException && e.name === 'TimeoutError'
    return { error: timedOut ? `no answer in ${timeout / 1000} s` : e instanceof Error ? e.message : String(e) }
  }
}

/** The last answer of the blocking request, so a failed sync can report
 *  why it failed. */
let last = { status: 0, retryAfterMs: undefined as number | undefined }

/** The blocking request of the core's own sync (crates/wasm, `sync`):
 *  synchronous XHR, which a dedicated worker may use. Every page waits for
 *  it, so the timeouts are the same as for `send`. */
function request(method: string, path: string, contentType: string | null, range: string | null, body: Uint8Array) {
  const r: HttpRequest = { method, path, contentType, range, body }
  const xhr = new XMLHttpRequest()
  xhr.open(method, presigned(path) ? path : server.base + path, false)
  xhr.responseType = 'arraybuffer'
  xhr.timeout = presigned(path) ? MEDIA_TIMEOUT_MS : SERVER_TIMEOUT_MS
  for (const [k, v] of Object.entries(headers(r))) xhr.setRequestHeader(k, v)
  try {
    xhr.send(method === 'GET' ? null : method === 'PUT' ? new Blob([body as Uint8Array<ArrayBuffer>]) : (body as Uint8Array<ArrayBuffer>))
  } catch (e) {
    last = { status: 0, retryAfterMs: undefined }
    throw new Error(`the server cannot be reached: ${(e as Error).message}`)
  }
  last = { status: xhr.status, retryAfterMs: retryAfter(xhr.getResponseHeader('Retry-After')) }
  return { ...last, contentType: xhr.getResponseHeader('Content-Type') ?? '', body: new Uint8Array(xhr.response as ArrayBuffer) }
}

// ---- media in steps (SYNC §10) ----

/** Runs a media job to its end: each step's requests go out together (up
 *  to 6 presigned transfers), and the worker answers other operations
 *  while they wait. Returns the `MediaSyncReport`. */
async function runJob(job: MediaJob): Promise<{ downloaded: number }> {
  try {
    for (;;) {
      const reqs = db().mediaNext(job) as HttpRequest[]
      if (!reqs.length) return json(job.report())
      const results = await Promise.all(reqs.map(send))
      for (const r of results) {
        if ('status' in r && r.status === 429) mediaPausedUntil = performance.now() + (r.retryAfterMs ?? 60_000)
      }
      db().mediaAnswer(job, results)
    }
  } finally {
    job.free()
  }
}

/** No media request before this time (`performance.now()`): a media route
 *  answered 429, the account's rate limit (SYNC §9.7), with Retry-After
 *  (else a minute). Syncs, pushes and cards on screen would ask again at
 *  once. */
let mediaPausedUntil = 0

/** The media sync running now, and the one asked for while it ran: a
 *  request during a sync runs one more after it, for blobs added since. */
let mediaRunning: Promise<{ downloaded: number }> | null = null
let mediaQueued: Promise<{ downloaded: number }> | null = null

function syncMedia(download: string): Promise<{ downloaded: number }> {
  const wait = mediaPausedUntil - performance.now()
  if (wait > 0) fail({ kind: 'sync', message: 'The server asked to wait (HTTP 429).', status: 429, retryAfterMs: Math.ceil(wait) })
  if (!mediaRunning) {
    mediaRunning = runJob(db().mediaSync(text({ download }))).finally(() => (mediaRunning = null))
    return mediaRunning
  }
  mediaQueued ??= mediaRunning.catch(() => {}).then(() => {
    mediaQueued = null
    return syncMedia(download)
  })
  return mediaQueued
}

/** On-demand downloads in flight, by SHA-256: a card that shows the same
 *  blob twice downloads it once. */
const fetching = new Map<string, Promise<unknown>>()

/** A blob's bytes: local, else downloaded and checked now; null while no
 *  device has uploaded it, or when the download failed. */
async function media(sha256: string, download: boolean) {
  const local = db().getMedia(sha256)
  if (local || !download || performance.now() < mediaPausedUntil) return buffer(local)
  let p = fetching.get(sha256)
  if (!p) {
    p = runJob(db().mediaFetch(sha256)).finally(() => fetching.delete(sha256))
    fetching.set(sha256, p)
  }
  await p
  return buffer(db().getMedia(sha256))
}

// ---- the store ----

/** Fetches and starts the wasm. On a first visit no service worker controls
 *  the page yet: a copy of the response goes to the Cache Storage cache
 *  `inza-files`, where the service worker's install takes it (src/sw.js),
 *  so the 11 MB file is downloaded once. */
async function loadWasm() {
  const [res, cached] = await Promise.all([fetch(wasmUrl), self.caches?.match(wasmUrl).catch(() => undefined)])
  // Done before the database counts as open, so the service worker (it
  // registers then) finds the copy.
  // Clone before init reads the body: a clone of a read body throws.
  const copy = res.ok && !cached && self.caches ? res.clone() : null
  const keep = copy ? caches.open('inza-files').then((c) => c.put(wasmUrl, copy)).catch((e) => console.warn('inza: wasm not kept for the service worker:', e)) : null
  const [wasm] = await Promise.all([init({ module_or_path: res }), keep])
  return wasm
}

/** The core throws `Error`s whose message is its error JSON. */
function failure(e: unknown): CoreFailure {
  const message = e instanceof Error ? e.message : String(e)
  try {
    const j = JSON.parse(message)
    if (j && typeof j.kind === 'string') return j
  } catch {
    // Not the core's JSON: a bug or a browser error.
  }
  return { kind: 'internal', message }
}

function fail(f: CoreFailure): never {
  throw new Error(JSON.stringify(f))
}

function db(): InzaStore {
  return store ?? fail({ kind: 'not_open', message: 'The database is not open.' })
}

function pkg(handle: unknown): PreparedPackage {
  return packages.get(Number(handle)) ?? fail({ kind: 'invalid', message: 'The prepared package is gone. Choose the package again.' })
}

function keep(p: PreparedPackage) {
  const handle = nextHandle++
  packages.set(handle, p)
  return { handle, deckId: p.deckId(), title: p.title(), noteCount: p.noteCount() }
}

function drop(handle: unknown) {
  packages.get(Number(handle))?.free()
  packages.delete(Number(handle))
}

const MiB = 2 ** 20

// A package over the core's size limits (`maxFileBytes`, `maxPackageBytes`)
// is refused before any byte is read, so a huge folder or ZIP does not fill
// the worker's memory. The core checks the limits again as it reads.

function tooLarge(problems: { file?: string; message: string }[]): never {
  fail({ kind: 'invalid', message: problems[0].message, problems: problems.map((p) => ({ code: 'package.too_large', ...p })) })
}

function checkZipSize(f: File) {
  if (f.size > maxPackageBytes()) tooLarge([{ message: `\`${f.name}\` is larger than ${maxPackageBytes() / MiB} MiB.` }])
}

function checkFileSizes(files: [string, File][]) {
  const problems: { file?: string; message: string }[] = files
    .filter(([, f]) => f.size > maxFileBytes())
    .map(([file]) => ({ file, message: `\`${file}\` is larger than ${maxFileBytes() / MiB} MiB.` }))
  if (files.reduce((n, [, f]) => n + f.size, 0) > maxPackageBytes()) problems.push({ message: `The package is larger than ${maxPackageBytes() / MiB} MiB.` })
  if (problems.length) tooLarge(problems)
}

const bytes = async (f: File) => new Uint8Array(await f.arrayBuffer())

/** Wasm bytes as a transferable ArrayBuffer. */
const buffer = (b: Uint8Array | undefined | null) => (b ? (b.buffer as ArrayBuffer) : null)
const json = (s: string) => JSON.parse(s)
const text = (v: unknown) => JSON.stringify(v ?? {})

/** Runs the core's own sync; on failure adds the status of the last HTTP
 *  request. */
function blockingSync() {
  last = { status: 0, retryAfterMs: undefined }
  try {
    return json(db().sync(request))
  } catch (e) {
    fail({ ...failure(e), status: last.status, retryAfterMs: last.retryAfterMs })
  }
}

type Args = Record<string, any>

const handlers: Record<string, (a: Args) => unknown> = {
  open: (a) => {
    if (a.perf && !perf) {
      perf = { memory: null, writes: 0, writeBytes: 0, flushes: 0, initMs: 0, openMs: 0 }
      countOpfsWrites()
    }
    const t0 = performance.now()
    opening ??= loadWasm()
      .catch((e) => fail({ kind: 'load', message: `the core did not load: ${e instanceof Error ? e.message : String(e)}` }))
      .then(async (wasm) => {
        const t1 = performance.now()
        store = await InzaStore.openOpfs('inza', a.name)
        if (perf) Object.assign(perf, { memory: wasm.memory, initMs: t1 - t0, openMs: performance.now() - t1 })
      })
      .catch((e) => {
        opening = null // the next open tries again
        throw e
      })
    return opening.then(() => true)
  },
  setAuth: (a) => {
    server = { base: a.base ?? '', token: a.token ?? null }
    return true
  },
  call: (a) => json(db().call(a.op, text(a.args))),
  queue: (a) => json(db().studyQueue(text(a.filter))),
  next: (a) => db().nextCard(text(a.filter)) ?? null,
  render: (a) => json(db().renderCard(a.card, !!a.back)),
  preview: (a) => json(db().previewAnswers(a.card)),
  answer: (a) => json(db().answer(a.card, a.grade, a.durationMs ?? 0, text(a.filter))),
  undo: () => db().undo(),
  compareTyped: (a) => json(compareTyped(a.typed ?? '', a.expected ?? '')),
  /** `file`: the picked or dropped ZIP. */
  prepareZip: async (a) => {
    checkZipSize(a.file)
    return keep(prepareImportZip(await bytes(a.file)))
  },
  /** `files`: package path → File, the package root's files. */
  prepareFiles: async (a) => {
    const entries = Object.entries(a.files as Record<string, File>)
    checkFileSizes(entries)
    const files: Record<string, Uint8Array> = {}
    for (const [path, f] of entries) files[path] = await bytes(f)
    return keep(prepareImportFiles(files))
  },
  previewImport: (a) => json(db().previewImport(pkg(a.handle), text(a.choices))),
  applyImport: (a) => {
    const r = json(db().applyImport(pkg(a.handle), text(a.choices)))
    drop(a.handle)
    return r
  },
  dropPackage: (a) => {
    drop(a.handle)
    return true
  },
  exportZip: (a) => buffer(db().exportZip(a.deck, !!a.includePersonal)),
  media: (a) => media(a.sha256, false),
  fetchMedia: (a) => media(a.sha256, true),
  sync: () => blockingSync(),
  syncMedia: (a) => syncMedia(a.download ?? 'none'),
  liveRequest: () => buffer(db().liveRequest()),
  liveMessage: (a) => db().liveMessage(new Uint8Array(a.bytes)),
  perf: () => perf && {
    wasmBytes: perf.memory?.buffer.byteLength ?? 0, initMs: perf.initMs, openMs: perf.openMs,
    opfsWrites: perf.writes, opfsWriteBytes: perf.writeBytes, opfsFlushes: perf.flushes,
  },
}

self.onmessage = async (ev: MessageEvent<WorkerRequest>) => {
  const { id, op, args } = ev.data
  let res: WorkerResponse
  try {
    const h = handlers[op] ?? fail({ kind: 'invalid', message: `Unknown worker operation ${op}.` })
    const t = perf && performance.now()
    res = { id, ok: true, value: await h(args ?? {}) }
    if (t) res.ms = performance.now() - t
  } catch (e) {
    res = { id, ok: false, error: failure(e) }
  }
  self.postMessage(res, res.ok && res.value instanceof ArrayBuffer ? [res.value] : [])
}
