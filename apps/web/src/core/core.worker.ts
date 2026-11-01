/// <reference lib="webworker" />
// The core worker: owns the account database (SQLite in OPFS) through the
// Rust core compiled to WASM (crates/wasm). Only the tab that holds the
// `inza-db` Web Lock starts it (SYNC §9.4). The core's sync calls a
// blocking `request` function; a dedicated worker may use synchronous XHR
// for it.

import init, { InzaStore, type PreparedPackage, compareTyped, prepareImportFiles, prepareImportZip } from 'inza-wasm'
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
/** The last HTTP answer, so a failed sync can report why it failed. */
let last = { status: 0, retryAfterMs: undefined as number | undefined }

interface HttpResult {
  status: number
  contentType: string
  body: Uint8Array
  retryAfterMs?: number
}

/** How long one blocking request may take: the worker, and so every
 *  page, waits for it. Server requests carry at most 1 MiB (SYNC §8.6);
 *  media files go to the object store and can be large. */
const SERVER_TIMEOUT_MS = 30_000
const MEDIA_TIMEOUT_MS = 120_000

/** One blocking HTTP request for the core (crates/wasm, crate docs). An
 *  absolute URL is a presigned object-store URL (SYNC §10): it is sent as it
 *  is, without the JWT, and a PUT body has no `Content-Type`, which the
 *  signature does not cover. A server that does not answer in time counts
 *  as one that cannot be reached. */
function request(method: string, path: string, contentType: string | null, range: string | null, body: Uint8Array): HttpResult {
  const absolute = path.startsWith('https://') || path.startsWith('http://')
  const xhr = new XMLHttpRequest()
  xhr.open(method, absolute ? path : server.base + path, false)
  xhr.responseType = 'arraybuffer'
  xhr.timeout = absolute ? MEDIA_TIMEOUT_MS : SERVER_TIMEOUT_MS
  if (!absolute && server.token) xhr.setRequestHeader('Authorization', `Bearer ${server.token}`)
  if (!absolute && contentType) xhr.setRequestHeader('Content-Type', contentType)
  if (range) xhr.setRequestHeader('Range', range)
  const bytes = body as Uint8Array<ArrayBuffer>
  try {
    xhr.send(method === 'GET' ? null : method === 'PUT' ? new Blob([bytes]) : bytes)
  } catch (e) {
    last = { status: 0, retryAfterMs: undefined }
    throw new Error(`the server cannot be reached: ${(e as Error).message}`)
  }
  const retry = xhr.getResponseHeader('Retry-After')
  const retryAfterMs = retry && /^\d+$/.test(retry) ? Number(retry) * 1000 : undefined
  last = { status: xhr.status, retryAfterMs }
  return {
    status: xhr.status,
    contentType: xhr.getResponseHeader('Content-Type') ?? '',
    body: new Uint8Array(xhr.response as ArrayBuffer),
    retryAfterMs,
  }
}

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

function fail(kind: string, message: string): never {
  throw new Error(JSON.stringify({ kind, message }))
}

function db(): InzaStore {
  return store ?? fail('not_open', 'The database is not open.')
}

function pkg(handle: unknown): PreparedPackage {
  return packages.get(Number(handle)) ?? fail('invalid', 'The prepared package is gone. Choose the package again.')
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

/** A copy of wasm bytes as a transferable ArrayBuffer. */
const buffer = (b: Uint8Array | undefined | null) => (b ? (b.buffer as ArrayBuffer) : null)
const json = (s: string) => JSON.parse(s)
const text = (v: unknown) => JSON.stringify(v ?? {})

/** Runs `f`; on failure adds the status of the last HTTP request. */
function network<T>(f: () => T): T {
  last = { status: 0, retryAfterMs: undefined }
  try {
    return f()
  } catch (e) {
    throw new Error(JSON.stringify({ ...failure(e), status: last.status, retryAfterMs: last.retryAfterMs }))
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
      .catch((e) => fail('load', `the core did not load: ${e instanceof Error ? e.message : String(e)}`))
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
  prepareZip: (a) => keep(prepareImportZip(new Uint8Array(a.bytes))),
  prepareFiles: (a) => {
    const files: Record<string, Uint8Array> = {}
    for (const [path, bytes] of Object.entries(a.files as Record<string, ArrayBuffer>)) files[path] = new Uint8Array(bytes)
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
  media: (a) => buffer(db().getMedia(a.sha256)),
  sync: () => network(() => json(db().sync(request))),
  syncMedia: (a) => network(() => json(db().syncMedia(request, JSON.stringify({ download: a.download ?? 'none' })))),
  fetchMedia: (a) => network(() => buffer(db().fetchMedia(request, a.sha256))),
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
    const h = handlers[op] ?? fail('invalid', `Unknown worker operation ${op}.`)
    const t = perf && performance.now()
    res = { id, ok: true, value: await h(args ?? {}) }
    if (t) res.ms = performance.now() - t
  } catch (e) {
    res = { id, ok: false, error: failure(e) }
  }
  self.postMessage(res, res.ok && res.value instanceof ArrayBuffer ? [res.value] : [])
}
