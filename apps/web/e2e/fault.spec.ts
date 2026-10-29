// Faults (pass 3): the network drops in the middle of a sync, the server
// answers 429, 5xx or 426, the live socket closes or goes half-open. The
// app must lose nothing, tell the learner what happens, and recover by
// itself (SYNC §8.5, §8.7, §9.6, §9.7).

import { type BrowserContext, type Page, type Route, expect, test } from '@playwright/test'
import { account, device, expectSynced, importFolder, manifest, signIn, writeDeck } from './helpers'

const DECK = writeDeck({
  'deck.yaml': manifest('e2e/fault', 'Fault deck'),
  'notes/a.yaml': `notes:
  - {id: one, type: prompt_response, prompt: First prompt, answer: First answer}
  - {id: two, type: prompt_response, prompt: Second prompt, answer: Second answer}
`,
})

const NOTE = `/edit/${encodeURIComponent('e2e/fault:one')}`
const badge = (page: Page) => page.locator('.topbar__end .badge')

async function setAnswer(page: Page, text: string) {
  await page.goto(NOTE)
  await page.getByLabel('Answer', { exact: true }).fill(text)
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('status')).toHaveText('Saved.')
}

/** Waits until device `page` shows `text` as the answer of note one. */
async function expectAnswer(page: Page, text: string, timeout = 20_000) {
  await expect(async () => {
    await page.goto(NOTE)
    await expect(page.getByLabel('Answer', { exact: true })).toHaveValue(text, { timeout: 1_000 })
  }).toPass({ timeout })
}

/** Routes this device's `POST /v1/sync` (the worker's XHR) through `f`. */
async function onSync(ctx: BrowserContext, f: (route: Route) => Promise<void>) {
  await ctx.route('**/v1/sync', (route) => (route.request().method() === 'POST' ? f(route) : route.continue()))
}

/** Two devices of one new account, both with the deck, A without a live
 *  socket (every sync is a POST, so the routes see it). */
async function pair(browser: import('@playwright/test').Browser) {
  const name = account('fault')
  const a = await device(browser)
  const b = await device(browser)
  // No live socket on A: its syncs are POSTs that the test can cut.
  await a.ctx.routeWebSocket(/\/v1\/sync\/live/, (ws) => ws.close({ code: 4000, reason: 'test: no socket' }))
  await signIn(a.page, name)
  await importFolder(a.page, DECK)
  await expectSynced(a.page)
  await signIn(b.page, name)
  return { a, b }
}

test('the network drops after the server stored the push: the retry stores it once, nothing is lost', async ({ browser }) => {
  const { a, b } = await pair(browser)
  // The next two syncs reach the server, which commits them, but the
  // answers never come back.
  let cut = 2
  await onSync(a.ctx, async (route) => {
    if (cut > 0) {
      cut--
      await route.fetch()
      return route.abort('connectionreset')
    }
    return route.continue()
  })
  await setAnswer(a.page, 'Sent twice')
  await expect(badge(a.page)).toHaveText(/Offline|Not synced/, { timeout: 15_000 })
  await expectSynced(a.page, 30_000)
  expect(cut).toBe(0)
  await expectAnswer(b.page, 'Sent twice')
  // One edit, not a conflict with itself.
  await b.page.goto('/conflicts')
  await expect(b.page.getByText('No open conflicts.')).toBeVisible()
})

test('a slow network: answers that take seconds still sync, in order', async ({ browser }) => {
  const { a, b } = await pair(browser)
  await onSync(a.ctx, async (route) => {
    await new Promise((ok) => setTimeout(ok, 3_000))
    await route.continue().catch(() => {})
  })
  await setAnswer(a.page, 'Slow one')
  await setAnswer(a.page, 'Slow two')
  await expectSynced(a.page, 30_000)
  await expectAnswer(b.page, 'Slow two')
})

for (const [status, text] of [[429, 'The server is busy'], [503, 'The server failed (HTTP 503)']] as const) {
  test(`HTTP ${status}: the badge says why, and sync tries again by itself`, async ({ browser }) => {
    const { a, b } = await pair(browser)
    let served = 0
    const at: number[] = []
    await onSync(a.ctx, async (route) => {
      at.push(Date.now())
      if (served < 2) {
        served++
        return route.fulfill({ status, headers: status === 429 ? { 'Retry-After': '2' } : {}, body: 'no' })
      }
      return route.continue()
    })
    await setAnswer(a.page, `After ${status}`)
    await expect(a.page.locator(`.topbar__end .badge[title^="${text}"]`)).toBeVisible({ timeout: 15_000 })
    await expectSynced(a.page, 30_000)
    if (status === 429) {
      // Retry-After: 2 s between the refused requests and the next.
      expect(at[1] - at[0]).toBeGreaterThanOrEqual(1_900)
      expect(at[2] - at[1]).toBeGreaterThanOrEqual(1_900)
    }
    await expectAnswer(b.page, `After ${status}`)
  })
}

test('HTTP 426: the app says to update, stops syncing, and keeps the change until it can send it', async ({ browser }) => {
  const { a, b } = await pair(browser)
  let refused = 0
  await onSync(a.ctx, async (route) => {
    refused++
    return route.fulfill({ status: 426, body: 'Update Inza' })
  })
  await setAnswer(a.page, 'Kept for later')
  await expect(a.page.locator('.topbar__end .badge[title^="This version of Inza is too old"]')).toHaveText('Not synced', { timeout: 15_000 })
  // No more tries: focus and network events do not send it again.
  const n = refused
  await a.page.evaluate(() => {
    window.dispatchEvent(new Event('focus'))
    window.dispatchEvent(new Event('online'))
  })
  await a.page.waitForTimeout(3_000)
  expect(refused).toBe(n)
  await a.page.goto('/settings')
  await expect(a.page.getByText('This version of Inza is too old for the server. Reload the page to update.')).toBeVisible()
  // The update: the server accepts the app again, and a reload sends the
  // change that waited.
  await a.ctx.unroute('**/v1/sync')
  await a.page.reload()
  await expectSynced(a.page, 20_000)
  await expectAnswer(b.page, 'Kept for later')
})

test('the live socket closes: changes go by POST, and the socket opens again', async ({ browser }) => {
  const name = account('wsclose')
  const a = await device(browser)
  const b = await device(browser)
  let opened = 0
  let server: import('@playwright/test').WebSocketRoute | null = null
  let client: import('@playwright/test').WebSocketRoute | null = null
  await a.ctx.routeWebSocket(/\/v1\/sync\/live/, (ws) => {
    opened++
    client = ws
    server = ws.connectToServer()
  })
  await signIn(a.page, name)
  await importFolder(a.page, DECK)
  await signIn(b.page, name)
  await expect.poll(() => opened).toBeGreaterThan(0)
  const before = opened
  // The server side goes away without a word.
  await client!.close({ code: 1011, reason: 'test: server gone' })
  await server!.close().catch(() => {})
  await setAnswer(a.page, 'After the socket closed')
  await expectSynced(a.page, 20_000)
  await expectAnswer(b.page, 'After the socket closed')
  await expect.poll(() => opened, { timeout: 30_000 }).toBeGreaterThan(before)
})

test('a half-open socket (requests go out, nothing comes back) falls back to POST', async ({ browser }) => {
  const name = account('halfopen')
  const a = await device(browser)
  const b = await device(browser)
  let deaf = false
  await a.ctx.routeWebSocket(/\/v1\/sync\/live/, (ws) => {
    const server = ws.connectToServer()
    server.onMessage((m) => {
      if (!deaf) ws.send(m)
    })
  })
  await signIn(a.page, name)
  await importFolder(a.page, DECK)
  await expectSynced(a.page)
  await signIn(b.page, name)
  deaf = true
  const saved = Date.now()
  await setAnswer(a.page, 'Through a deaf socket')
  // 2 s debounce + 15 s without an answer, then one POST.
  await expectAnswer(b.page, 'Through a deaf socket', 40_000)
  console.log(`[numbers] half-open socket: change reached the other device after ${Date.now() - saved} ms`)
  await expectSynced(a.page, 20_000)
})

test('a half-open socket on the receiving side: pushes stop, the device still finds out', async ({ browser }) => {
  test.setTimeout(180_000)
  const name = account('deaf-rx')
  const a = await device(browser)
  const b = await device(browser)
  let deaf = false
  let heard = 0
  await b.ctx.routeWebSocket(/\/v1\/sync\/live/, (ws) => {
    const server = ws.connectToServer()
    server.onMessage((m) => {
      if (deaf) return
      heard++
      ws.send(m)
    })
  })
  await signIn(a.page, name)
  await importFolder(a.page, DECK)
  await signIn(b.page, name)
  await b.page.goto('/')
  await expect(b.page.locator('.deck-row')).toHaveCount(1)
  // B's socket is open and answered; then it hears nothing more.
  await expect.poll(() => heard).toBeGreaterThan(0)
  await expectSynced(b.page)
  await b.page.waitForTimeout(1_000)
  deaf = true
  const t = Date.now()
  await importFolder(a.page, writeDeck({ 'deck.yaml': manifest('e2e/fault-2', 'Second deck'), 'notes/a.yaml': 'notes:\n  - {id: x, type: prompt_response, prompt: X, answer: Y}\n' }))
  await expectSynced(a.page)
  // B does nothing: no reload, no focus, no input. It must find out by
  // itself (heartbeat on the socket, then POST).
  await expect(b.page.locator('.deck-row')).toHaveCount(2, { timeout: 120_000 })
  console.log(`[numbers] half-open receive: the change reached the deaf device after ${Date.now() - t} ms`)
})
