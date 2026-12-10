// Performance (pass 4): first load, time to first card, interaction latency,
// main-thread long tasks, worker traffic, React commits, memory over a long
// study session, OPFS size and writes, with a deck of 20 000 notes.
//
//   bun run e2e --project perf --no-deps
//
// | Variable | Default | Use |
// |---|---|---|
// | `PERF_NOTES` | `20000` | Notes in the big deck. |
// | `PERF_ANSWERS` | `200` | Answers in the study session. |
// | `PERF_MODE` | `1` | `bytes` also measures the size of each worker answer (costs main-thread time, so timings are less exact). |
// | `PERF_OUT` | `perf-results/<time>.json` | Where the numbers go. |
//
// Every number also prints as a `[numbers]` line, with the machine load at
// the start and the end. The app records worker operations only with
// localStorage `inza.perf` set (src/core/client.ts). Limits are far above
// the measured values: a slow machine passes, an order of magnitude fails.

import { mkdirSync, writeFileSync } from 'node:fs'
import { cpus, loadavg } from 'node:os'
import { dirname } from 'node:path'
import { type BrowserContext, type Page, expect, test } from '@playwright/test'
import { bigDeck, front, go, heapMiB } from './helpers'

const NOTES = Number(process.env.PERF_NOTES ?? 20_000)
const ANSWERS = Number(process.env.PERF_ANSWERS ?? 200)
const MODE = process.env.PERF_MODE ?? '1'
const OUT = process.env.PERF_OUT ?? `perf-results/${new Date().toISOString().replace(/[:.]/g, '-')}.json`

test.describe.configure({ mode: 'serial', timeout: 900_000 })

const results: Record<string, unknown> = {
  notes: NOTES,
  answers: ANSWERS,
  mode: MODE,
  cpus: cpus().length,
  loadStart: loadavg(),
}

function record(name: string, value: number, unit: string) {
  const v = Math.round(value * 10) / 10
  results[name] = unit ? `${v} ${unit}` : v
  console.log(`[numbers] ${name}: ${v} ${unit}`)
}

interface PerfOp { op: string; at: number; ms: number; workerMs: number; bytes: number }

/** Observers in every page: long tasks, slow interactions (Event Timing),
 *  React commits (through the DevTools hook) and the last key press. */
function instrument(mode: string) {
  localStorage.setItem('inza.perf', mode)
  const w = window as any
  const p = (w.__perf = { longtasks: [] as number[][], events: [] as number[][], commits: 0, key: 0 })
  new PerformanceObserver((l) => {
    for (const e of l.getEntries()) p.longtasks.push([e.startTime, e.duration])
  }).observe({ type: 'longtask', buffered: true })
  new PerformanceObserver((l) => {
    for (const e of l.getEntries() as PerformanceEventTiming[]) if (e.interactionId) p.events.push([e.startTime, e.duration])
  }).observe({ type: 'event', durationThreshold: 16, buffered: true } as PerformanceObserverInit)
  w.__REACT_DEVTOOLS_GLOBAL_HOOK__ = {
    supportsFiber: true,
    isDisabled: false,
    renderers: new Map(),
    inject: () => 1,
    checkDCE() {},
    onScheduleFiberRoot() {},
    onCommitFiberRoot() {
      p.commits++
    },
    onCommitFiberUnmount() {},
    onPostCommitFiberRoot() {},
  }
  addEventListener('keydown', (e) => (p.key = e.timeStamp), true)
}

/** Milliseconds from the last key press to the first frame where `cond` holds. */
async function afterKey(page: Page, cond: string, arg?: unknown): Promise<number> {
  const h = await page.waitForFunction(
    ([c, a]) => (new Function('a', `return (${c})`)(a) ? performance.now() - (window as any).__perf.key : 0),
    [cond, arg] as const,
    { polling: 'raf', timeout: 60_000 },
  )
  return (await h.jsonValue()) as number
}

/** Milliseconds from navigation start to the first frame where `cond` holds. */
async function afterNav(page: Page, cond: string): Promise<number> {
  const h = await page.waitForFunction((c) => (new Function(`return (${c})`)() ? performance.now() : 0), cond, { polling: 'raf', timeout: 60_000 })
  return (await h.jsonValue()) as number
}

const ops = (page: Page) => page.evaluate(() => ((window as any).__inzaPerf as PerfOp[]).slice())
const workerPerf = (page: Page) =>
  page.evaluate(() => (window as any).__inzaCore.run('perf') as Promise<{ wasmBytes: number; initMs: number; openMs: number; opfsWrites: number; opfsWriteBytes: number; opfsFlushes: number }>)


async function opfsMiB(page: Page): Promise<number> {
  const u = await page.evaluate(async () => (await navigator.storage.estimate()) as StorageEstimate & { usageDetails?: { fileSystem?: number } })
  return (u.usageDetails?.fileSystem ?? 0) / 2 ** 20
}

/** Per operation: calls, mean round trip, mean time in the worker, bytes. */
function summarize(list: PerfOp[], per = 1) {
  const by: Record<string, { calls: number; ms: number; workerMs: number; bytes: number }> = {}
  for (const o of list) {
    const s = (by[o.op] ??= { calls: 0, ms: 0, workerMs: 0, bytes: 0 })
    s.calls++
    s.ms += o.ms
    s.workerMs += o.workerMs
    s.bytes += o.bytes
  }
  const r = (x: number) => Math.round(x * 10) / 10
  return Object.fromEntries(Object.entries(by).map(([k, s]) => [k, {
    callsPer: r(s.calls / per), meanMs: r(s.ms / s.calls), meanWorkerMs: r(s.workerMs / s.calls), bytesPer: Math.round(s.bytes / per),
  }]))
}

const pct = (xs: number[], p: number) => [...xs].sort((a, b) => a - b)[Math.min(xs.length - 1, Math.floor((xs.length * p) / 100))] ?? 0
const mean = (xs: number[]) => xs.reduce((a, b) => a + b, 0) / Math.max(1, xs.length)

let ctx: BrowserContext
let page: Page
const pageErrors: string[] = []

test.beforeAll(async ({ browser }) => {
  // `afterNav` evaluates its condition with `new Function`, which the app's
  // Content Security Policy refuses.
  ctx = await browser.newContext({ bypassCSP: true })
  await ctx.addInitScript(instrument, MODE)
  page = await ctx.newPage()
  page.on('pageerror', (e) => {
    console.error(`[page error] ${e.message}`)
    pageErrors.push(e.message)
  })
})

test.afterAll(async () => {
  results.loadEnd = loadavg()
  mkdirSync(dirname(OUT), { recursive: true })
  writeFileSync(OUT, `${JSON.stringify(results, null, 2)}\n`)
  console.log(`[numbers] machine load (1, 5, 15 min) start ${(results.loadStart as number[]).map((x) => x.toFixed(1)).join(' ')}, end ${loadavg().map((x) => x.toFixed(1)).join(' ')}; ${cpus().length} CPUs; written to ${OUT}`)
  await ctx?.close()
})

test('first load: bytes, wasm, time to the deck list (empty account, no cache)', async () => {
  const bytes: Record<string, number> = {}
  let requests = 0
  let wasmRequests = 0
  const onDone = async (req: import('@playwright/test').Request) => {
    const s = await req.sizes().catch(() => null)
    if (!s) return
    requests++
    if (new URL(req.url()).pathname.endsWith('.wasm')) wasmRequests++
    const path = new URL(req.url()).pathname
    const kind = path.endsWith('.wasm') ? 'wasm' : path.endsWith('.js') ? 'js' : path.endsWith('.css') ? 'css' : /\.woff2?$/.test(path) ? 'font' : 'other'
    // The page's own downloads, apart from the service worker's precache.
    const key = `${req.serviceWorker() ? 'service worker precache' : 'page'}, ${kind}`
    bytes[key] = (bytes[key] ?? 0) + s.responseBodySize + s.responseHeadersSize
  }
  ctx.on('requestfinished', onDone)
  await page.goto('/')
  const decks = await afterNav(page, `document.querySelector('.empty') || document.querySelector('.deck-row')`)
  // Until the service worker has its precache: its downloads count too.
  await expect.poll(() => page.evaluate(() => navigator.serviceWorker.controller !== null), { timeout: 30_000 }).toBe(true)
  await page.waitForLoadState('networkidle')
  ctx.off('requestfinished', onDone)
  const nav = await page.evaluate(() => {
    const paint = performance.getEntriesByName('first-contentful-paint')[0]?.startTime ?? 0
    const open = performance.getEntriesByName('inza:db-open')[0]?.startTime ?? 0
    return { paint, open }
  })
  const w = await workerPerf(page)
  record('cold: first contentful paint', nav.paint, 'ms')
  record('cold: database open (mark)', nav.open, 'ms')
  record('cold: wasm fetch + compile + instantiate (worker)', w.initMs, 'ms')
  record('cold: OPFS database open (worker)', w.openMs, 'ms')
  record('cold: deck list shown', decks, 'ms')
  for (const [k, v] of Object.entries(bytes)) record(`cold: bytes over the network, ${k}`, v / 1024, 'KiB')
  record('cold: requests', requests, '')
  record('cold: wasm downloads (page, worker and service worker)', wasmRequests, '')
  expect(decks).toBeLessThan(30_000)
})

test('warm load: the service worker serves the app', async () => {
  await expect.poll(() => page.evaluate(() => navigator.serviceWorker.controller !== null)).toBe(true)
  let network = 0
  const onDone = async (req: import('@playwright/test').Request) => {
    const r = await req.response()
    if (r && !r.fromServiceWorker()) network += ((await req.sizes().catch(() => null))?.responseBodySize ?? 0)
  }
  ctx.on('requestfinished', onDone)
  await page.reload()
  const decks = await afterNav(page, `document.querySelector('.empty') || document.querySelector('.deck-row')`)
  ctx.off('requestfinished', onDone)
  const w = await workerPerf(page)
  record('warm: wasm fetch + compile + instantiate (worker)', w.initMs, 'ms')
  record('warm: deck list shown', decks, 'ms')
  record('warm: bytes over the network (not the service worker)', network / 1024, 'KiB')
})

test(`a deck of ${NOTES} notes: deck list, first card, browse`, async () => {
  const dir = bigDeck(NOTES)
  await page.goto('/import')
  let t0 = Date.now()
  await page.locator('input[webkitdirectory]').setInputFiles(dir)
  await expect(page.getByRole('heading', { name: 'Big deck' })).toBeVisible({ timeout: 240_000 })
  record(`import ${NOTES} notes: read, validate and preview`, Date.now() - t0, 'ms')
  t0 = Date.now()
  await page.getByRole('button', { name: 'Import deck' }).click()
  await expect(page.getByText(`${NOTES.toLocaleString('en-US')} notes added, 0 updated.`)).toBeVisible({ timeout: 240_000 })
  record(`import ${NOTES} notes: apply`, Date.now() - t0, 'ms')
  record(`OPFS after import of ${NOTES} notes`, await opfsMiB(page), 'MiB')

  // A page load straight onto the deck list and onto the study screen.
  await page.goto('/')
  record(`warm load, ${NOTES} notes: deck rows with due counts shown`, await afterNav(page, `document.querySelector('.deck-row .counts__row')`), 'ms')
  record(`warm load, ${NOTES} notes: deck list complete (answers today, card count)`, await afterNav(page, `document.querySelector('.deck-row__sub')?.textContent.includes('cards')`), 'ms')
  await page.goto('/study?deck=stress%2Fbig')
  record(`warm load, ${NOTES} notes: first card shown`, await afterNav(page, `document.querySelector('.card .cf-front')`), 'ms')

  // In the app: deck list → study.
  const rows: number[] = []
  const lists: number[] = []
  const firsts: number[] = []
  for (let i = 0; i < 3; i++) {
    const n0 = (await ops(page)).length
    await go(page, 'Stats')
    await expect(page.getByRole('heading', { name: 'Stats' })).toBeVisible({ timeout: 60_000 })
    await go(page, 'Decks')
    const t = Date.now()
    await expect(page.locator('.deck-row .counts__row')).toBeVisible({ timeout: 60_000 })
    rows.push(Date.now() - t)
    await expect(page.locator('.deck-row__sub')).toContainText('cards', { timeout: 60_000 })
    lists.push(Date.now() - t)
    const t2 = Date.now()
    await page.getByRole('link', { name: /^Study Big deck/ }).click()
    await expect(front(page)).toBeVisible({ timeout: 60_000 })
    firsts.push(Date.now() - t2)
    if (i === 0) results['deck list + first card: worker operations'] = summarize((await ops(page)).slice(n0))
  }
  record('in app: deck rows with due counts shown (median of 3)', pct(rows, 50), 'ms')
  record('in app: deck list complete (median of 3)', pct(lists, 50), 'ms')
  record('in app: click Study → first card (median of 3)', pct(firsts, 50), 'ms')

  const n0 = (await ops(page)).length
  const t = Date.now()
  await go(page, 'Browse')
  await expect(page.locator('table.table tbody tr').first()).toBeVisible({ timeout: 60_000 })
  record(`browse: all ${NOTES} cards shown`, Date.now() - t, 'ms')
  results['browse: worker operations'] = summarize((await ops(page)).slice(n0))
  const browseRows = page.locator('table.table tbody tr')
  await expect(page.getByText(`200 of ${NOTES.toLocaleString('en-US')} cards`)).toBeVisible()
  let t1 = Date.now()
  while ((await browseRows.count()) < 1_000) await page.mouse.wheel(0, 4_000)
  record('browse: scroll until 1,000 rows are loaded', Date.now() - t1, 'ms')
  t1 = Date.now()
  await page.getByLabel('Search note text').fill(`Question number ${NOTES - 2}`)
  await expect(browseRows).toHaveCount(1, { timeout: 60_000 })
  await expect(browseRows).toContainText(`Question number ${NOTES - 2}`)
  record('browse: search one note by text (includes the 200 ms debounce)', Date.now() - t1, 'ms')
  t1 = Date.now()
  await page.getByLabel('Search note text').fill('Fact')
  await expect(page.getByText(`200 of ${(NOTES / 10).toLocaleString('en-US')} cards`)).toBeVisible({ timeout: 60_000 })
  record(`browse: search a word in ${NOTES / 10} notes (includes the debounce)`, Date.now() - t1, 'ms')
})

test(`a study session of ${ANSWERS} answers: latency, long tasks, traffic, renders, memory, OPFS writes`, async () => {
  // Enough new cards for the whole session.
  await go(page, 'Decks')
  await page.getByRole('link', { name: 'Big deck options' }).click()
  await page.getByLabel('New cards per day').fill('9999')
  await page.getByLabel('New cards per day').press('Enter')
  await page.getByRole('button', { name: 'Save options' }).click()
  await expect(page.getByText('Saved', { exact: true })).toBeVisible()
  await go(page, 'Decks')
  await page.getByRole('link', { name: /^Study Big deck/ }).click()
  await expect(front(page)).toBeVisible({ timeout: 60_000 })
  // Let the first sync and media checks settle (signed out: none).
  await page.waitForTimeout(1_000)

  const heap0 = await heapMiB(page)
  const w0 = await workerPerf(page)
  const opfs0 = await opfsMiB(page)
  const p0 = await page.evaluate(() => {
    const p = (window as any).__perf
    return { longtasks: p.longtasks.length, events: p.events.length, commits: p.commits }
  })
  const n0 = (await ops(page)).length

  const reveal: number[] = []
  const answer: number[] = []
  const memory: { answers: number; heapMiB: number; wasmMiB: number }[] = []
  for (let i = 0; i < ANSWERS; i++) {
    await page.keyboard.press('Space')
    reveal.push(await afterKey(page, `document.querySelector('[role=group][aria-label=Grade]')`))
    // Grades in a mix, mostly Good, so learning cards come back.
    await page.keyboard.press(String([3, 3, 3, 1, 3, 4, 2, 3][i % 8]))
    answer.push(await afterKey(page, `!document.querySelector('[role=group][aria-label=Grade]') && (document.querySelector('.btn--answer') || document.querySelector('.empty'))`))
    if (await page.getByText('Done for now.').isVisible()) break
    if ((i + 1) % 50 === 0) {
      const w = await workerPerf(page)
      memory.push({ answers: i + 1, heapMiB: Math.round((await heapMiB(page)) * 10) / 10, wasmMiB: Math.round((w.wasmBytes / 2 ** 20) * 10) / 10 })
    }
  }
  const n = answer.length
  const list = (await ops(page)).slice(n0)
  const p1 = await page.evaluate(() => (window as any).__perf)
  const longtasks = (p1.longtasks as number[][]).slice(p0.longtasks)
  const events = (p1.events as number[][]).slice(p0.events)
  const w1 = await workerPerf(page)

  record('study: reveal, key → grades shown, median', pct(reveal, 50), 'ms')
  record('study: reveal, p95', pct(reveal, 95), 'ms')
  record('study: answer, key → next card shown, median', pct(answer, 50), 'ms')
  record('study: answer, p95', pct(answer, 95), 'ms')
  record('study: answer, mean', mean(answer), 'ms')
  record('study: slowest interaction (Event Timing, INP-like)', Math.max(0, ...events.map((e) => e[1])), 'ms')
  record('study: long tasks on the main thread per answer', longtasks.length / n, '')
  record('study: long-task time on the main thread per answer', longtasks.reduce((a, t) => a + t[1], 0) / n, 'ms')
  record('study: React commits per answer (reveal + answer)', (p1.commits - p0.commits) / n, '')
  record('study: worker messages per answer', list.length / n, '')
  results['study: worker operations per answer'] = summarize(list, n)
  record('study: OPFS writes per answer', (w1.opfsWrites - w0.opfsWrites) / n, '')
  record('study: OPFS bytes written per answer', (w1.opfsWriteBytes - w0.opfsWriteBytes) / n / 1024, 'KiB')
  record('study: OPFS flushes per answer', (w1.opfsFlushes - w0.opfsFlushes) / n, '')
  record(`study: OPFS growth over ${n} answers`, (await opfsMiB(page)) - opfs0, 'MiB')
  record('study: page JS heap at start', heap0, 'MiB')
  record(`study: page JS heap after ${n} answers`, await heapMiB(page), 'MiB')
  record('study: wasm memory at start', w0.wasmBytes / 2 ** 20, 'MiB')
  record(`study: wasm memory after ${n} answers`, w1.wasmBytes / 2 ** 20, 'MiB')
  results['study: memory every 50 answers'] = memory
  expect(pct(answer, 50)).toBeLessThan(10_000)
  expect(pageErrors).toEqual([])
})
