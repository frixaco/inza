// Faults (pass 3): the network drops in the middle of a sync, the server
// answers 429, 5xx or 426, the live socket closes or goes half-open. The
// app must lose nothing, tell the learner what happens, and recover by
// itself (SYNC §8.5, §8.7, §9.6, §9.7).

import { type ChildProcess, spawn } from 'node:child_process'
import { type BrowserContext, type Page, type Route, expect, test } from '@playwright/test'
import { account, device, expectSynced, front, imageSize, importFolder, manifest, notePath, offlineReady, png, saveField, signIn, syncBadge, writeDeck } from './helpers'

const DECK = writeDeck({
  'deck.yaml': manifest('e2e/fault', 'Fault deck'),
  'notes/a.yaml': `notes:
  - {id: one, type: prompt_response, prompt: First prompt, answer: First answer}
  - {id: two, type: prompt_response, prompt: Second prompt, answer: Second answer}
`,
})

const NOTE = notePath('e2e/fault', 'one')
const badge = syncBadge

async function setAnswer(page: Page, text: string) {
  await page.goto(NOTE)
  await saveField(page, 'Answer', text)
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
    await expect(badge(a.page).and(a.page.locator(`[title^="${text}"]`))).toBeVisible({ timeout: 15_000 })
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
  await expect(badge(a.page).and(a.page.locator('[title^="This version of Inza is too old"]'))).toHaveText('Not synced', { timeout: 15_000 })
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
  const a = await device(browser, { clock: true })
  const b = await device(browser)
  let deaf = false
  let sent = 0
  let heard = 0
  await a.ctx.routeWebSocket(/\/v1\/sync\/live/, (ws) => {
    const server = ws.connectToServer()
    ws.onMessage((m) => {
      sent++
      server.send(m)
    })
    server.onMessage((m) => {
      if (deaf) return
      heard++
      ws.send(m)
    })
  })
  await signIn(a.page, name)
  await importFolder(a.page, DECK)
  await expectSynced(a.page)
  await signIn(b.page, name)
  // A opens the note (a page load), and its new socket has had its first round.
  const h = heard
  await a.page.goto(NOTE)
  await expect.poll(() => heard).toBeGreaterThan(h)
  await expectSynced(a.page)
  deaf = true
  const n = sent
  let posts = 0
  await onSync(a.ctx, async (route) => {
    posts++
    await route.continue()
  })
  await saveField(a.page, 'Answer', 'Through a deaf socket')
  // After the 2 s debounce the change goes on the socket, and no answer
  // comes. After 15 s without one (the clock jumps), it goes by POST.
  await expect.poll(() => sent).toBeGreaterThan(n)
  expect(posts).toBe(0)
  await a.page.clock.fastForward('00:16')
  await expectAnswer(b.page, 'Through a deaf socket')
  expect(posts).toBeGreaterThan(0)
  await expectSynced(a.page)
})

test('a half-open socket on the receiving side: pushes stop, the device still finds out', async ({ browser }) => {
  const name = account('deaf-rx')
  const a = await device(browser)
  const b = await device(browser, { clock: true })
  let deaf = false
  let heard = 0
  let sent = 0
  await b.ctx.routeWebSocket(/\/v1\/sync\/live/, (ws) => {
    const server = ws.connectToServer()
    ws.onMessage((m) => {
      sent++
      server.send(m)
    })
    server.onMessage((m) => {
      if (deaf) return
      heard++
      ws.send(m)
    })
  })
  await signIn(a.page, name)
  await importFolder(a.page, DECK)
  await signIn(b.page, name)
  const h = heard
  await b.page.goto('/')
  await expect(b.page.locator('.deck-row')).toHaveCount(1)
  // B's new socket is open and answered; then it hears nothing more.
  await expect.poll(() => heard).toBeGreaterThan(h)
  await expectSynced(b.page)
  deaf = true
  await importFolder(a.page, writeDeck({ 'deck.yaml': manifest('e2e/fault-2', 'Second deck'), 'notes/a.yaml': 'notes:\n  - {id: x, type: prompt_response, prompt: X, answer: Y}\n' }))
  await expectSynced(a.page)
  // B does nothing: no reload, no focus, no input. After a minute without
  // a message its socket gets a round of its own (the heartbeat); after
  // 15 s more without an answer, a POST brings the change.
  const n = sent
  await b.page.clock.fastForward('01:01')
  await expect.poll(() => sent).toBeGreaterThan(n)
  await expect(b.page.locator('.deck-row')).toHaveCount(1)
  await b.page.clock.fastForward('00:16')
  await expect(b.page.locator('.deck-row')).toHaveCount(2)
})

// ---- the server restarts ----

/** A server of its own (e2e/server.sh) on `port`, so the test can stop and
 *  start it. Same Postgres and MinIO as the main one. */
function ownServer(port: number) {
  let proc: ChildProcess | null = null
  const url = `http://localhost:${port}`
  return {
    url,
    async start() {
      proc = spawn('sh', ['e2e/server.sh'], { env: { ...process.env, E2E_PORT: String(port) }, stdio: 'ignore' })
      await expect.poll(() => fetch(`${url}/.well-known/oauth-protected-resource`).then((r) => r.ok, () => false), { timeout: 30_000 }).toBe(true)
    },
    async stop() {
      const p = proc
      proc = null
      if (!p || p.exitCode !== null) return
      const exited = new Promise((ok) => p.once('exit', ok))
      p.kill('SIGTERM')
      await exited
    },
  }
}

test('the server restarts: devices go offline, keep working, and sync again by themselves', async ({ browser }) => {
  test.setTimeout(120_000)
  const server = ownServer(18320 + test.info().parallelIndex)
  await server.start()
  try {
    const name = account('restart')
    const a = await device(browser, { baseURL: server.url })
    const b = await device(browser, { baseURL: server.url })
    await signIn(a.page, name)
    await importFolder(a.page, DECK)
    await expectSynced(a.page)
    await signIn(b.page, name)
    await b.page.goto('/')
    await expect(b.page.locator('.deck-row')).toHaveCount(1)

    await server.stop()
    // A edits while the server is down: the change stays and waits.
    await setAnswer(a.page, 'Written while the server was down')
    await expect(badge(a.page)).toHaveText(/Offline|Not synced/, { timeout: 15_000 })
    await server.start()
    const t = Date.now()
    // Nobody touches either device: backoff and the socket bring them back.
    await expectSynced(a.page, 60_000)
    await expectAnswer(b.page, 'Written while the server was down', 60_000)
    console.log(`[numbers] server restart: synced again ${Date.now() - t} ms after the server was back`)
  } finally {
    await server.stop()
  }
})

// ---- media in transit ----

const MEDIA = writeDeck({
  'deck.yaml': manifest('e2e/fault-media', 'Fault media'),
  'notes/a.yaml': `notes:
  - id: pic
    type: prompt_response
    prompt:
      - html: Which colour?
        media: [{kind: image, src: assets/red.png, alt: A red square}]
    answer: Red
`,
  'assets/red.png': png(40, 30, [220, 30, 30]),
})


test('uploads cut in transit are sent again; a download that is cut or has wrong bytes is tried again', async ({ browser }) => {
  test.setTimeout(120_000)
  const name = account('media-cut')
  const a = await device(browser)
  // The first two uploads reach the store, but their answers are lost;
  // the third is slow.
  let puts = 0
  await a.ctx.route(/\/uploads\//, async (route) => {
    if (route.request().method() !== 'PUT') return route.continue()
    puts++
    if (puts <= 2) {
      await route.fetch().catch(() => {})
      return route.abort('connectionreset')
    }
    await new Promise((ok) => setTimeout(ok, 2_000))
    return route.continue()
  })
  await signIn(a.page, name)
  await importFolder(a.page, MEDIA)
  await expectSynced(a.page)
  await expect.poll(() => puts, { timeout: 60_000 }).toBeGreaterThanOrEqual(3)

  const b = await device(browser)
  // B's first download is cut, the second brings wrong bytes, the third is
  // the real file.
  let gets = 0
  await b.ctx.route(/\/blobs\//, async (route) => {
    if (route.request().method() !== 'GET') return route.continue()
    gets++
    if (gets === 1) return route.abort('connectionreset')
    if (gets === 2) return route.fulfill({ status: 200, contentType: 'image/png', body: png(10, 10, [0, 0, 0]) })
    return route.continue()
  })
  await signIn(b.page, name)
  await b.page.goto('/study')
  await expect(front(b.page)).toContainText('Which colour?')
  // The real image, never the wrong one.
  expect(await imageSize(b.page, 'A red square', 30_000)).toEqual([40, 30, true])
  expect(gets).toBeGreaterThanOrEqual(3)
})

test('offline: a change survives closing every tab, and goes out when a tab opens online', async ({ browser }) => {
  const { a, b } = await pair(browser)
  await offlineReady(a.page)
  await a.ctx.setOffline(true)
  await setAnswer(a.page, 'Kept across a closed tab')
  await expect(badge(a.page)).toHaveText(/Offline|Not synced/, { timeout: 15_000 })
  // Every tab closes while offline; a new one opens, still offline, from
  // the service worker, with the change.
  await a.page.close()
  const again = await a.ctx.newPage()
  await again.goto(NOTE)
  await expect(again.getByLabel('Answer', { exact: true })).toHaveValue('Kept across a closed tab')
  await a.ctx.setOffline(false)
  await again.evaluate(() => window.dispatchEvent(new Event('online')))
  await expectSynced(again, 30_000)
  await expectAnswer(b.page, 'Kept across a closed tab')
})
