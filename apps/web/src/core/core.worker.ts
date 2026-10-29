/// <reference lib="webworker" />
// The core worker: owns the account database (SQLite in OPFS) through the
// Rust core compiled to WASM. Only the tab that holds the `inza-db` Web Lock
// starts it (SYNC §9.4). Sync uses synchronous XHR, which a dedicated worker
// may do (SYNC §8.2, crates/wasm).

import init, {
  InzaStore,
  type PreparedPackage,
  compareTyped,
  prepareImportFiles,
  prepareImportZip,
} from 'inza-wasm'
import type { CoreError } from './types'
import type { WorkerRequest, WorkerResponse } from './protocol'

declare const self: DedicatedWorkerGlobalScope

let store: InzaStore | null = null
let opening: Promise<void> | null = null
const packages = new Map<number, PreparedPackage>()
let nextHandle = 1
let auth: { base: string; token: string | null } = { base: '', token: null }
let lastStatus = 0

class HttpError extends Error {}

/** One blocking HTTP request for `InzaStore.sync`. */
function request(
  method: string,
  path: string,
  contentType: string | null,
  range: string | null,
  body: Uint8Array,
): { status: number; contentType: string; body: Uint8Array; retryAfterMs?: number } {
  const xhr = new XMLHttpRequest()
  xhr.open(method, auth.base + path, false)
  xhr.responseType = 'arraybuffer'
  if (auth.token) xhr.setRequestHeader('Authorization', `Bearer ${auth.token}`)
  if (contentType) xhr.setRequestHeader('Content-Type', contentType)
  if (range) xhr.setRequestHeader('Range', range)
  try {
    xhr.send(method === 'GET' ? null : (body as Uint8Array<ArrayBuffer>))
  } catch (e) {
    lastStatus = 0
    throw new HttpError(`server unreachable: ${(e as Error).message}`)
  }
  lastStatus = xhr.status
  const retry = xhr.getResponseHeader('Retry-After')
  return {
    status: xhr.status,
    contentType: xhr.getResponseHeader('Content-Type') ?? '',
    body: new Uint8Array(xhr.response as ArrayBuffer),
    retryAfterMs: retry && /^\d+$/.test(retry) ? Number(retry) * 1000 : undefined,
  }
}

function coreError(e: unknown): CoreError {
  const message = e instanceof Error ? e.message : String(e)
  try {
    const j = JSON.parse(message)
    if (j && typeof j.kind === 'string') return j
  } catch {
    /* not core JSON */
  }
  return { kind: 'internal', message }
}

function need(): InzaStore {
  if (!store) throw new Error(JSON.stringify({ kind: 'not_open', message: 'database is not open' }))
  return store
}

function pkg(handle: unknown): PreparedPackage {
  const p = packages.get(Number(handle))
  if (!p) throw new Error(JSON.stringify({ kind: 'invalid', message: 'the prepared package is gone; choose it again' }))
  return p
}

function prepared(p: PreparedPackage) {
  const handle = nextHandle++
  packages.set(handle, p)
  return { handle, deckId: p.deckId(), title: p.title(), noteCount: p.noteCount() }
}

const json = (s: string) => JSON.parse(s)
const str = (v: unknown) => JSON.stringify(v ?? {})

type Handler = (a: Record<string, any>) => unknown | Promise<unknown>

const handlers: Record<string, Handler> = {
  async open(a) {
    if (!opening) {
      opening = (async () => {
        await init()
        store = await InzaStore.openOpfs(a.directory ?? 'inza', a.name ?? 'main.sqlite3')
      })()
    }
    await opening
    return true
  },
  setAuth(a) {
    auth = { base: a.base ?? '', token: a.token ?? null }
    return true
  },
  call: (a) => json(need().call(a.op, str(a.args))),
  queue: (a) => json(need().studyQueue(str(a.filter))),
  next: (a) => need().nextCard(str(a.filter)) ?? null,
  render: (a) => json(need().renderCard(a.card, !!a.back)),
  preview: (a) => json(need().previewAnswers(a.card)),
  answer: (a) => json(need().answer(a.card, a.grade, a.durationMs ?? 0, str(a.filter))),
  undo: () => need().undo(),
  prepareZip: (a) => prepared(prepareImportZip(new Uint8Array(a.bytes))),
  prepareFiles: (a) => {
    const files: Record<string, Uint8Array> = {}
    for (const [k, v] of Object.entries(a.files as Record<string, ArrayBuffer>)) files[k] = new Uint8Array(v)
    return prepared(prepareImportFiles(files))
  },
  previewImport: (a) => json(need().previewImport(pkg(a.handle), str(a.choices))),
  applyImport: (a) => {
    const r = json(need().applyImport(pkg(a.handle), str(a.choices)))
    packages.get(Number(a.handle))?.free()
    packages.delete(Number(a.handle))
    return r
  },
  dropPackage: (a) => {
    packages.get(Number(a.handle))?.free()
    packages.delete(Number(a.handle))
    return true
  },
  media: (a) => {
    const b = need().getMedia(a.sha256)
    return b ? b.buffer : null
  },
  exportZip: (a) => need().exportZip(a.deck, !!a.includePersonal).buffer,
  compareTyped: (a) => json(compareTyped(a.typed ?? '', a.expected ?? '')),
  sync: () => {
    lastStatus = 0
    try {
      return json(need().sync(request))
    } catch (e) {
      const err = coreError(e)
      throw new Error(JSON.stringify({ ...err, status: lastStatus }))
    }
  },
}

self.onmessage = async (ev: MessageEvent<WorkerRequest>) => {
  const { id, op, args } = ev.data
  let res: WorkerResponse
  try {
    const h = handlers[op]
    if (!h) throw new Error(JSON.stringify({ kind: 'invalid', message: `unknown worker op ${op}` }))
    res = { id, ok: true, value: await h(args ?? {}) }
  } catch (e) {
    res = { id, ok: false, error: coreError(e) }
  }
  const transfer = res.ok && res.value instanceof ArrayBuffer ? [res.value] : []
  self.postMessage(res, transfer)
}
