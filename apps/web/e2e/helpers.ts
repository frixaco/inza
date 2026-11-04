// Helpers for the end-to-end tests: deck packages on disk, devices
// (browser contexts) and the steps every test repeats through the UI.

import { mkdtempSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { dirname, join, relative } from 'node:path'
import { crc32, deflateSync } from 'node:zlib'
import { type Browser, type BrowserContext, type Page, expect } from '@playwright/test'

/** A promise a test settles when it wants: a route handler that awaits
 *  `wait` is a server that does not answer until `release()`. */
export function hang(): { wait: Promise<void>; release: () => void } {
  let release!: () => void
  const wait = new Promise<void>((ok) => (release = ok))
  return { wait, release }
}

/** A unique account name per test, so tests share one server. */
export function account(prefix: string): string {
  return `${prefix}-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 7)}`
}

/** Writes a deck package folder (DECK_DESIGN §1) and returns its path. */
export function writeDeck(files: Record<string, string | Uint8Array>): string {
  const dir = join(mkdtempSync(join(tmpdir(), 'inza-e2e-')), 'deck')
  for (const [path, body] of Object.entries(files)) {
    mkdirSync(dirname(join(dir, path)), { recursive: true })
    writeFileSync(join(dir, path), body)
  }
  return dir
}

/** A ZIP (stored, no compression) of a folder, with the folder as its one
 *  top-level directory. */
export function zipFolder(dir: string): string {
  const files: [string, Buffer][] = []
  const walk = (d: string) => {
    for (const name of readdirSync(d).sort()) {
      const p = join(d, name)
      if (statSync(p).isDirectory()) walk(p)
      else files.push([`deck/${relative(dir, p)}`, readFileSync(p)])
    }
  }
  walk(dir)
  const local: Buffer[] = []
  const central: Buffer[] = []
  let offset = 0
  for (const [name, data] of files) {
    const n = Buffer.from(name)
    const crc = crc32(data)
    const h = Buffer.alloc(30)
    h.writeUInt32LE(0x04034b50, 0)
    h.writeUInt16LE(20, 4)
    h.writeUInt16LE(0x0800, 6) // UTF-8 names
    h.writeUInt32LE(crc, 14)
    h.writeUInt32LE(data.length, 18)
    h.writeUInt32LE(data.length, 22)
    h.writeUInt16LE(n.length, 26)
    local.push(h, n, data)
    const c = Buffer.alloc(46)
    c.writeUInt32LE(0x02014b50, 0)
    c.writeUInt16LE(20, 4)
    c.writeUInt16LE(20, 6)
    c.writeUInt16LE(0x0800, 8)
    c.writeUInt32LE(crc, 16)
    c.writeUInt32LE(data.length, 20)
    c.writeUInt32LE(data.length, 24)
    c.writeUInt16LE(n.length, 28)
    c.writeUInt32LE(offset, 42)
    central.push(c, n)
    offset += 30 + n.length + data.length
  }
  const cd = Buffer.concat(central)
  const end = Buffer.alloc(22)
  end.writeUInt32LE(0x06054b50, 0)
  end.writeUInt16LE(files.length, 8)
  end.writeUInt16LE(files.length, 10)
  end.writeUInt32LE(cd.length, 12)
  end.writeUInt32LE(offset, 16)
  const out = join(dirname(dir), 'deck.zip')
  writeFileSync(out, Buffer.concat([...local, cd, end]))
  return out
}

/** A solid-colour RGB PNG of `w`×`h` pixels, so tests can check that the
 *  real bytes arrived (the decoded size). */
export function png(w: number, h: number, rgb: [number, number, number] = [200, 40, 40]): Buffer {
  const chunk = (type: string, data: Buffer) => {
    const len = Buffer.alloc(4)
    len.writeUInt32BE(data.length)
    const td = Buffer.concat([Buffer.from(type), data])
    const crc = Buffer.alloc(4)
    crc.writeUInt32BE(crc32(td))
    return Buffer.concat([len, td, crc])
  }
  const ihdr = Buffer.alloc(13)
  ihdr.writeUInt32BE(w, 0)
  ihdr.writeUInt32BE(h, 4)
  ihdr[8] = 8 // bit depth
  ihdr[9] = 2 // RGB
  const row = Buffer.concat([Buffer.from([0]), Buffer.from(Array.from({ length: w }, () => rgb).flat())])
  const raw = Buffer.concat(Array.from({ length: h }, () => row))
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr),
    chunk('IDAT', deflateSync(raw)),
    chunk('IEND', Buffer.alloc(0)),
  ])
}

/** A short silent WAV. */
export function wav(ms = 200): Buffer {
  const rate = 8000
  const n = Math.round((rate * ms) / 1000)
  const b = Buffer.alloc(44 + n)
  b.write('RIFF', 0)
  b.writeUInt32LE(36 + n, 4)
  b.write('WAVEfmt ', 8)
  b.writeUInt32LE(16, 16)
  b.writeUInt16LE(1, 20)
  b.writeUInt16LE(1, 22)
  b.writeUInt32LE(rate, 24)
  b.writeUInt32LE(rate, 28)
  b.writeUInt16LE(1, 32)
  b.writeUInt16LE(8, 34)
  b.write('data', 36)
  b.writeUInt32LE(n, 40)
  b.fill(128, 44)
  return b
}

export function manifest(id: string, title: string): string {
  return `format: open-deck\nid: ${id}\ntitle: ${title}\n`
}

/** The deck `stress/big` ("Big deck") with `n` notes over 40 files, with
 *  tags and a cloze every tenth note. */
export function bigDeck(n: number): string {
  const files: Record<string, string> = { 'deck.yaml': manifest('stress/big', 'Big deck') }
  const per = Math.ceil(n / 40)
  for (let f = 0; f < 40; f++) {
    const lines: string[] = []
    for (let i = f * per; i < Math.min(n, (f + 1) * per); i++) {
      lines.push(i % 10 === 9
        ? `  - {id: c${i}, type: cloze, tags: [big/t${i % 7}], text: 'Fact ${i}: the <span data-cloze="c1">answer ${i}</span> is here.'}`
        : `  - {id: n${i}, type: prompt_response, tags: [big/t${i % 7}], prompt: 'Question number ${i}', answer: 'Answer ${i}'}`)
    }
    files[`notes/f${String(f).padStart(2, '0')}.yaml`] = lines.length ? `notes:\n${lines.join('\n')}\n` : 'notes: []\n'
  }
  return writeDeck(files)
}

/** A device: a browser context with its own OPFS database, and one tab. */
export async function device(browser: Browser, opts: { slowCoreMs?: number; baseURL?: string; clock?: boolean } = {}): Promise<{ ctx: BrowserContext; page: Page }> {
  const ctx = await browser.newContext(opts.baseURL ? { baseURL: opts.baseURL } : {})
  if (opts.slowCoreMs) await slowCore(ctx, opts.slowCoreMs)
  // A fake clock that runs at real speed until the test moves it on
  // (`page.clock.fastForward`), so waits of the sync loop take no time.
  if (opts.clock) await ctx.clock.install()
  const page = await ctx.newPage()
  page.on('pageerror', (e) => console.error(`[page error] ${e.message}`))
  await page.goto('/')
  await expect(page.getByRole('heading', { name: 'Decks' })).toBeVisible()
  return { ctx, page }
}

/** The control `slowCore` puts on each page's `window`. */
export interface CoreControl {
  /** Delay of every answer of the page's core worker. */
  slowCoreMs: number
  /** While true, answers wait until `releaseCore()`. */
  coreHold: boolean
  releaseCore: () => void
  /** Operations sent to the worker, in order, as `answer`,
   *  `call:edit_note`, ... */
  coreAsked: string[]
  /** Operations the worker has answered (it ran them), in order; held
   *  answers included. */
  coreAnswered: string[]
}

/** Delays every answer of the core worker by `ms` in all tabs of `ctx`
 *  (order is kept), so input that arrives while the app waits for the core
 *  is not a race the test can lose. Call before the first page opens; a
 *  page's `window.slowCoreMs` changes the delay of its worker later, and
 *  `coreHold` keeps answers from the page until `releaseCore()`
 *  (`CoreControl`). */
export async function slowCore(ctx: BrowserContext, ms: number) {
  await ctx.addInitScript((ms: number) => {
    const w = window as unknown as CoreControl
    w.slowCoreMs = ms
    w.coreHold = false
    w.coreAsked = []
    w.coreAnswered = []
    const held: (() => void)[] = []
    w.releaseCore = () => {
      w.coreHold = false
      for (const f of held.splice(0)) f()
    }
    const Base = window.Worker
    window.Worker = class extends Base {
      private ops = new Map<number, string>()
      postMessage(m: unknown, t?: Transferable[] | StructuredSerializeOptions) {
        const r = m as { id?: unknown; op?: string; args?: { op?: string } }
        if (typeof r?.id === 'number') {
          const op = r.op === 'call' ? `call:${r.args?.op}` : String(r.op)
          this.ops.set(r.id, op)
          w.coreAsked.push(op)
        }
        super.postMessage(m, t as Transferable[])
      }
      set onmessage(f: ((e: MessageEvent) => void) | null) {
        super.onmessage = f && ((e: MessageEvent) => {
          w.coreAnswered.push(this.ops.get(e.data?.id) ?? '?')
          const deliver = () => f.call(this, e)
          if (w.coreHold) held.push(deliver)
          else setTimeout(deliver, w.slowCoreMs)
        })
      }
    }
  }, ms)
}

/** Runs `f` in a page with its `CoreControl`. */
export const control = <T>(page: Page, f: (c: CoreControl) => T) =>
  page.evaluate(`(${f.toString()})(window)`) as Promise<T>

/** Signs in with the dev issuer (Settings → Account and sync). Every tab
 *  reloads and opens the account's database. */
export async function signIn(page: Page, name: string) {
  await page.goto('/settings')
  await page.getByLabel('Account name').fill(name)
  await page.getByRole('button', { name: 'Sign in' }).click()
  await expect(page.getByText(name, { exact: true })).toBeVisible()
  await expectSynced(page)
}

/** The sync badge in the top bar. */
export const syncBadge = (page: Page) => page.locator('.topbar__end .badge')

/** The top bar says Synced: nothing waits to be sent and the last sync
 *  worked. */
export async function expectSynced(page: Page, timeout = 15_000) {
  await expect(syncBadge(page)).toHaveText('Synced', { timeout })
}

/** Imports a package folder through the folder picker and confirms. */
export async function importFolder(page: Page, dir: string, confirm = 'Import deck') {
  await page.goto('/import')
  await page.locator('input[webkitdirectory]').setInputFiles(dir)
  // A package with problems fails here, with them, not at the timeout.
  const button = page.getByRole('button', { name: confirm })
  await expect(button.or(page.locator('.notice--error'))).toBeVisible({ timeout: 120_000 })
  if (!(await button.isVisible())) throw new Error(`import refused: ${await page.locator('.notice--error').innerText()}`)
  await button.click()
  await expect(page.getByText(/^Imported /)).toBeVisible({ timeout: 120_000 })
}

/** A pattern for exactly this text. */
export const exactly = (s: string) => new RegExp(`^${s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}$`)

/** The New, Learning and Due counts of a deck row on the deck list. */
export async function deckCounts(page: Page, title: string): Promise<number[]> {
  const row = page.locator('.deck-row').filter({ has: page.locator('.deck-row__title').filter({ hasText: exactly(title) }) })
  await expect(row).toBeVisible()
  return (await row.locator('.deck-row__main > .counts__row > span').allTextContents()).map((t) => Number(t.replace(/,/g, '')))
}

/** The editor page of a note. */
export const notePath = (deck: string, note: string) => `/edit/${encodeURIComponent(`${deck}:${note}`)}`

/** Writes `text` into a field of the open note editor and saves it. */
export async function saveField(page: Page, field: string, text: string) {
  await page.getByLabel(field, { exact: true }).fill(text)
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('status')).toHaveText('Saved.')
}

/** The decoded size of a card image once its bytes are shown, and
 *  whether they come from this device (a blob URL). */
export async function imageSize(page: Page, alt: string, timeout = 10_000) {
  const img = page.getByRole('img', { name: alt })
  await expect(img).toHaveJSProperty('complete', true, { timeout })
  return img.evaluate((el: HTMLImageElement) => [el.naturalWidth, el.naturalHeight, el.src.startsWith('blob:')])
}

/** JS heap of the page after a garbage collection (CDP), in MiB. */
export async function heapMiB(page: Page): Promise<number> {
  const cdp = await page.context().newCDPSession(page)
  await cdp.send('HeapProfiler.collectGarbage')
  await cdp.send('Performance.enable')
  const m = await cdp.send('Performance.getMetrics')
  await cdp.detach()
  return (m.metrics.find((x) => x.name === 'JSHeapUsedSize')?.value ?? 0) / 2 ** 20
}

/** Text of the card's front area (`.cf-front`). */
export function front(page: Page) {
  return page.locator('.card .cf-front')
}

/** In-app navigation from the top bar. A page load would give up the tab's
 *  database lock (another tab takes it). */
export async function go(page: Page, label: 'Decks' | 'Browse' | 'Stats' | 'Import' | 'Sync issues' | 'Settings') {
  await page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name: label }).click()
}

/** Waits until the service worker controls the page, so it opens and
 *  changes screens offline (src/sw.js). */
export async function offlineReady(page: Page) {
  await expect.poll(() => page.evaluate(() => navigator.serviceWorker.controller !== null)).toBe(true)
}
