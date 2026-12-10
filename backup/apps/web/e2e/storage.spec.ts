// Tabs and browser storage (SYNC §9.4, §9.8): many tabs at once, the tab
// that holds the database closes after it ran another tab's write, a new
// tab opens during a write, the storage quota is full, an old tab blocks
// the database files, the app's files or OPFS are not there, and the tab
// goes away during an import.

import { type Page, expect, test } from '@playwright/test'
import { account, bigDeck, control, deckCounts, device, expectSynced, front, go, importFolder, manifest, notePath, signIn, slowCore, syncBadge, writeDeck } from './helpers'

const NOTES = Array.from({ length: 8 }, (_, i) => `  - {id: n${i}, type: prompt_response, prompt: Prompt ${i}, answer: Answer ${i}}`).join('\n')
const DECK = writeDeck({ 'deck.yaml': manifest('e2e/tabs', 'Tabs deck'), 'notes/a.yaml': `notes:\n${NOTES}\n` })

const note = (i: number) => notePath('e2e/tabs', `n${i}`)

async function edit(page: Page, i: number, text: string) {
  await page.goto(note(i))
  await page.getByLabel('Answer', { exact: true }).fill(text)
  await page.getByRole('button', { name: 'Save' }).click()
}

test('six tabs write at once through the one that holds the database', async ({ browser }) => {
  const { ctx, page } = await device(browser)
  await importFolder(page, DECK)
  const tabs = [page, ...(await Promise.all(Array.from({ length: 5 }, () => ctx.newPage())))]
  await Promise.all(tabs.map((t, i) => edit(t, i, `From tab ${i}`)))
  await Promise.all(tabs.map((t) => expect(t.getByRole('status')).toHaveText('Saved.')))
  // Every tab reads every write.
  for (const [i, t] of tabs.entries()) {
    await t.goto(note((i + 1) % tabs.length))
    await expect(t.getByLabel('Answer', { exact: true })).toHaveValue(`From tab ${(i + 1) % tabs.length}`)
  }
})

test('the tab that holds the database runs an answer for another tab, then closes: the answer counts once', async ({ browser }) => {
  const ctx = await browser.newContext()
  await slowCore(ctx, 0)
  const leader = await ctx.newPage()
  await leader.goto('/')
  await expect(leader.getByRole('heading', { name: 'Decks' })).toBeVisible()
  await importFolder(leader, DECK)
  const other = await ctx.newPage()
  await other.goto('/study')
  await expect(front(other)).toHaveText('Prompt 0')
  await other.keyboard.press('Space')
  await expect(other.locator('.card .cf-back')).toHaveText('Answer 0')
  // The holder's worker runs the answer (a write that is not idempotent:
  // each run adds a review), but the result never leaves the holder.
  await control(leader, (c) => (c.coreHold = true))
  await other.keyboard.press('1')
  await expect.poll(() => control(leader, (c) => c.coreAnswered.filter((op) => op === 'answer').length)).toBe(1)
  await leader.close()
  // The other tab takes the database. It cannot know whether the answer
  // ran, so it says so, and it never runs it again.
  await expect(other.getByText('The Inza tab that held the database closed.')).toBeVisible({ timeout: 15_000 })
  await other.goto('/stats')
  await expect(other.locator('.stat', { hasText: 'Reviews' }).first().locator('.stat__value')).toHaveText('1')
  await other.goto('/study')
  await expect(other.locator('.study .counts__row > span')).toHaveText(['7', '1', '0'])
  // And it works on: the next answer counts once too.
  await expect(front(other)).toHaveText('Prompt 1')
  await other.keyboard.press('Space')
  await other.keyboard.press('1')
  await expect(other.locator('.study .counts__row > span')).toHaveText(['6', '2', '0'])
  await other.goto('/stats')
  await expect(other.locator('.stat', { hasText: 'Reviews' }).first().locator('.stat__value')).toHaveText('2')
  await ctx.close()
})

test('a new tab opens while another tab saves: the save still says Saved', async ({ browser }) => {
  const ctx = await browser.newContext()
  await slowCore(ctx, 0)
  const leader = await ctx.newPage()
  await leader.goto('/')
  await expect(leader.getByRole('heading', { name: 'Decks' })).toBeVisible()
  await importFolder(leader, DECK)
  const other = await ctx.newPage()
  await other.goto(note(0))
  await expect(other.getByLabel('Answer', { exact: true })).toHaveValue('Answer 0')
  await control(leader, (c) => (c.coreHold = true))
  await other.getByLabel('Answer', { exact: true }).fill('Saved across a new tab')
  await other.getByRole('button', { name: 'Save' }).click()
  await expect.poll(() => control(leader, (c) => c.coreAnswered.includes('call:edit_note'))).toBe(true)
  // A new tab asks who holds the database, and the holder answers, while
  // the save waits for its result. The holder did not change.
  const fresh = await ctx.newPage()
  await fresh.goto('/favicon.svg')
  await fresh.evaluate(() => new Promise<void>((ok) => {
    const bc = new BroadcastChannel('inza')
    bc.onmessage = (e) => e.data.type === 'leader' && ok()
    bc.postMessage({ type: 'hello' })
  }))
  await control(leader, (c) => c.releaseCore())
  await expect(other.getByRole('status')).toHaveText('Saved.')
  await expect(other.getByText('The Inza tab that held the database closed.')).toHaveCount(0)
  await other.reload()
  await expect(other.getByLabel('Answer', { exact: true })).toHaveValue('Saved across a new tab')
  await ctx.close()
})

test('the storage quota is full: an import fails with a message, and nothing is lost', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, DECK)
  await page.goto('/study')
  await expect(front(page)).toHaveText('Prompt 0')
  const cdp = await page.context().newCDPSession(page)
  const origin = new URL(page.url()).origin
  await cdp.send('Storage.overrideQuotaForOrigin', { origin, quotaSize: 1 })
  // A big import needs space the browser does not give.
  const big = Array.from({ length: 3_000 }, (_, i) => `  - {id: b${i}, type: prompt_response, prompt: '${'Long prompt '.repeat(20)}${i}', answer: A${i}}`).join('\n')
  await page.goto('/import')
  await page.locator('input[webkitdirectory]').setInputFiles(writeDeck({ 'deck.yaml': manifest('e2e/big', 'Too big'), 'notes/a.yaml': `notes:\n${big}\n` }))
  await page.getByRole('button', { name: 'Import deck' }).click()
  await expect(page.locator('.notice--error')).toContainText("Inza could not write to this browser's storage, most likely because it is full", { timeout: 30_000 })
  console.log(`[numbers] quota full: import error: ${await page.locator('.notice--error').innerText()}`)
  // The deck that was there is whole, and a small write still works or
  // fails with a message; after the quota comes back, everything works.
  await cdp.send('Storage.overrideQuotaForOrigin', { origin })
  await go(page, 'Decks')
  expect(await deckCounts(page, 'Tabs deck')).toEqual([8, 0, 0])
  await expect(page.locator('.deck-row')).toHaveCount(1)
  await edit(page, 1, 'After the quota')
  await expect(page.getByRole('status')).toHaveText('Saved.')
})

test('an old tab holds the database files: the app says so, and opens when they are free', async ({ browser }) => {
  const { ctx, page } = await device(browser)
  await importFolder(page, DECK)
  // An old tab (a version before the Web Lock) holds every file of the
  // database with a sync access handle, without the lock.
  const old = await ctx.newPage()
  await old.goto('/favicon.svg')
  await page.close()
  await old.evaluate(async () => {
    const src = `
      const handles = []
      async function walk(dir) {
        for await (const [, h] of dir.entries()) {
          if (h.kind === 'directory') await walk(h)
          else handles.push(await h.createSyncAccessHandle())
        }
      }
      onmessage = async (e) => {
        if (e.data === 'hold') { await walk(await navigator.storage.getDirectory()); postMessage(handles.length) }
        else { for (const h of handles) h.close(); postMessage(0) }
      }`
    const w = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })))
    ;(window as unknown as { held: Worker }).held = w
    await new Promise((ok) => {
      w.onmessage = ok
      w.postMessage('hold')
    })
  })
  const tab = await ctx.newPage()
  await tab.goto('/')
  await expect(tab.getByRole('alert')).toContainText('Another Inza tab in this browser still uses the database', { timeout: 30_000 })
  console.log(`[numbers] blocked database: ${await tab.getByRole('alert').innerText()}`)
  // The old tab lets go: the app opens without a reload.
  await old.evaluate(async () => {
    const w = (window as unknown as { held: Worker }).held
    await new Promise((ok) => {
      w.onmessage = ok
      w.postMessage('free')
    })
  })
  await expect(tab.getByRole('alert')).toHaveCount(0, { timeout: 30_000 })
  expect(await deckCounts(tab, 'Tabs deck')).toEqual([8, 0, 0])
})

// ---- the app files, the database files, a crash during a write ----

for (const [what, files] of [['core worker script', /\/assets\/core\.worker-[^/]+\.js$/], ['core wasm', /\/assets\/inza_wasm_bg-[^/]+\.wasm$/]] as const) {
  test(`the ${what} does not load: the app says so, and opens by itself when it loads again`, async ({ browser }) => {
    const ctx = await browser.newContext()
    let blocked = true
    await ctx.route(files, (route) => (blocked ? route.abort('internetdisconnected') : route.continue()))
    const page = await ctx.newPage()
    await page.goto('/')
    await expect(page.getByRole('alert')).toContainText('Inza could not load its files', { timeout: 30_000 })
    console.log(`[numbers] ${what} not loaded: ${await page.getByRole('alert').innerText()}`)
    blocked = false
    await expect(page.getByRole('alert')).toHaveCount(0, { timeout: 30_000 })
    await expect(page.getByText('No decks yet.')).toBeVisible()
    await importFolder(page, DECK)
    await go(page, 'Decks')
    expect(await deckCounts(page, 'Tabs deck')).toEqual([8, 0, 0])
    await ctx.close()
  })
}

test('the browser gives no storage (OPFS refused): the app says why', async ({ browser }) => {
  const ctx = await browser.newContext()
  // The worker's OPFS root is refused, as in a private window of some
  // browsers.
  await ctx.route(/\/assets\/core\.worker-[^/]+\.js$/, async (route) => {
    const r = await route.fetch()
    const refuse = "navigator.storage.getDirectory = () => Promise.reject(new DOMException('The operation is insecure.', 'SecurityError'));\n"
    await route.fulfill({ response: r, body: refuse + (await r.text()) })
  })
  const page = await ctx.newPage()
  await page.goto('/')
  await expect(page.getByRole('alert')).toContainText('which does not allow storage here', { timeout: 30_000 })
  console.log(`[numbers] OPFS refused: ${await page.getByRole('alert').innerText()}`)
  await ctx.close()
})

const BIG = bigDeck(4_000)

for (const how of ['closes', 'reloads'] as const) {
  test(`the tab ${how} while an import writes: the deck is whole or absent, and the database works`, async ({ browser }) => {
    test.setTimeout(180_000)
    const ctx = await browser.newContext()
    await slowCore(ctx, 0)
    let page = await ctx.newPage()
    await page.goto('/import')
    await page.locator('input[webkitdirectory]').setInputFiles(BIG)
    await page.getByRole('button', { name: 'Import deck' }).click({ timeout: 120_000 })
    await expect.poll(() => control(page, (c) => c.coreAsked.includes('applyImport'))).toBe(true)
    const midway = !(await control(page, (c) => c.coreAnswered.includes('applyImport')))
    if (how === 'closes') {
      await page.close()
      page = await ctx.newPage()
      await page.goto('/')
    } else {
      await page.reload()
      await expect(page.getByRole('heading', { name: 'Import' })).toBeVisible()
      await go(page, 'Decks')
    }
    console.log(`[numbers] import ${how}: the tab went away ${midway ? 'during' : 'after'} the write`)
    await expect(page.getByRole('heading', { name: 'Decks' })).toBeVisible()
    await expect(page.getByText('No decks yet.').or(page.locator('.deck-row'))).toBeVisible({ timeout: 30_000 })
    const present = await page.locator('.deck-row').count()
    // A second import shows the state: a new deck, or every note there.
    await page.goto('/import')
    await page.locator('input[webkitdirectory]').setInputFiles(BIG)
    await expect(page.getByRole('button', { name: /^(Import|Update) deck$/ })).toBeVisible({ timeout: 120_000 })
    if (present) {
      await expect(page.getByText('You already have this deck.')).toBeVisible()
      await expect(page.locator('.sum .stat__value').first()).toHaveText('0')
    } else {
      await expect(page.getByText('A new deck.')).toBeVisible()
      await expect(page.locator('.sum .stat__value').first()).toHaveText('4,000')
    }
    await expect(page.getByRole('alert')).toHaveCount(0)
    await page.getByRole('button', { name: /^(Import|Update) deck$/ }).click()
    await expect(page.getByText(/^Imported /)).toBeVisible({ timeout: 120_000 })
    await ctx.close()
  })
}

test('the storage quota is full while another device sends changes: the badge says so, and sync catches up', async ({ browser }) => {
  test.setTimeout(180_000)
  const name = account('quota-sync')
  const a = await device(browser)
  const b = await device(browser)
  await signIn(a.page, name)
  await signIn(b.page, name)
  const cdp = await b.ctx.newCDPSession(b.page)
  const origin = new URL(b.page.url()).origin
  await cdp.send('Storage.overrideQuotaForOrigin', { origin, quotaSize: 1 })
  const lines = Array.from({ length: 3_000 }, (_, i) => `  - {id: q${i}, type: prompt_response, prompt: '${'Long prompt '.repeat(20)}${i}', answer: A${i}}`).join('\n')
  await importFolder(a.page, writeDeck({ 'deck.yaml': manifest('e2e/quota-sync', 'Arrives later'), 'notes/a.yaml': `notes:\n${lines}\n` }))
  await expectSynced(a.page, 60_000)
  const full = syncBadge(b.page).and(b.page.locator(`[title^="This browser's storage is full"]`))
  await expect(full).toHaveText('Not synced', { timeout: 60_000 })
  console.log(`[numbers] quota full during sync: ${await full.getAttribute('title')}`)
  // Space again: sync catches up by itself.
  await cdp.send('Storage.overrideQuotaForOrigin', { origin })
  await expectSynced(b.page, 90_000)
  await go(b.page, 'Decks')
  await expect(b.page.locator('.deck-row')).toHaveCount(1)
})

test('settings warn when the browser does not keep the database (SYNC §9.8)', async ({ browser }) => {
  const ctx = await browser.newContext()
  await ctx.addInitScript(() => {
    navigator.storage.persist = async () => false
    navigator.storage.persisted = async () => false
  })
  const page = await ctx.newPage()
  await page.goto('/settings')
  const warning = page.getByRole('alert').filter({ hasText: 'Not persistent' })
  await expect(warning).toContainText('Everything on this device would be lost. Sign in to sync')
  await signIn(page, account('persist'))
  await expect(warning).toContainText('Changes that have not synced yet would be lost.')
  await expect(warning).not.toContainText('Sign in')

  const kept = await browser.newContext()
  await kept.addInitScript(() => {
    navigator.storage.persist = async () => true
    navigator.storage.persisted = async () => true
  })
  const other = await kept.newPage()
  await other.goto('/settings')
  await expect(other.getByText('Persistent storage is on')).toBeVisible()
  await expect(other.getByText('Not persistent')).toHaveCount(0)
})
