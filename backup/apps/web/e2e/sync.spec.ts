// Sync between devices and tabs (SYNC_DESIGN): live push, local changes
// over the live socket (§8.7), one database per origin with other tabs
// going through it (§9.4), and the device that is offline.

import { type Page, expect, test } from '@playwright/test'
import { account, bigDeck, deckCounts, device, expectSynced, front, go, importFolder, manifest, notePath, offlineReady, saveField, signIn, syncBadge, writeDeck } from './helpers'

const DECK = writeDeck({
  'deck.yaml': manifest('e2e/sync', 'Synced deck'),
  'notes/a.yaml': `notes:
  - {id: one, type: prompt_response, prompt: First prompt, answer: First answer}
  - {id: two, type: prompt_response, prompt: Second prompt, answer: Second answer}
`,
})

const NOTE = notePath('e2e/sync', 'one')

/** Opens the first note from Browse, in the app. */
async function openFirstNote(page: Page) {
  await go(page, 'Browse')
  await page.getByRole('row', { name: /First prompt/ }).click()
  await expect(page.getByRole('heading', { name: 'Edit note' })).toBeVisible()
}

async function setAnswer(page: Page, text: string, open = true) {
  if (open) await page.goto(NOTE)
  await saveField(page, 'Answer', text)
}

/** Counts this device's `POST /v1/sync` requests (the tab's and the worker's) and the
 *  binary messages its tabs send on the live socket. */
function traffic(page: Page) {
  const t = { posts: 0, frames: 0, replies: 0 }
  page.context().on('request', (r) => {
    if (r.method() === 'POST' && new URL(r.url()).pathname === '/v1/sync') t.posts++
  })
  page.on('websocket', (ws) => {
    if (!ws.url().includes('/v1/sync/live')) return
    ws.on('framesent', (f) => typeof f.payload !== 'string' && t.frames++)
    ws.on('framereceived', (f) => typeof f.payload !== 'string' && t.replies++)
  })
  return t
}

test('a change on one device reaches the other in seconds, sent over the live socket', async ({ browser }) => {
  const name = account('live')
  const a = await device(browser)
  const b = await device(browser)
  const ta = traffic(a.page)
  await signIn(a.page, name)
  // The first sync is a POST (no socket yet): the counter sees the worker.
  expect(ta.posts).toBeGreaterThan(0)
  await importFolder(a.page, DECK)
  await expectSynced(a.page)
  await signIn(b.page, name)
  await b.page.goto('/')
  expect(await deckCounts(b.page, 'Synced deck')).toEqual([2, 0, 0])
  // B waits on Browse, whose rows show the prompt.
  await b.page.goto('/browse')
  await expect(b.page.getByRole('row', { name: /First prompt/ })).toBeVisible()
  await expectSynced(b.page)

  // A opens the editor (a page load: its start sync is a POST), then waits
  // until its socket is open and has had its first round.
  await a.page.goto(NOTE)
  const replies = ta.replies
  await expect.poll(() => ta.replies).toBeGreaterThan(replies)
  await expectSynced(a.page)
  const posts = ta.posts
  const frames = ta.frames
  await saveField(a.page, 'Prompt', 'Changed on A')
  const saved = Date.now()
  // B shows it without a reload or any input: the server pushed it.
  await expect(b.page.getByRole('row', { name: /Changed on A/ })).toBeVisible({ timeout: 10_000 })
  const ms = Date.now() - saved
  console.log(`[numbers] live change: saved on A, shown on B after ${ms} ms`)
  // Sent 2 s after the change (the debounce), then on the other device in
  // less than 2 s (SYNC §1, §8.7).
  expect(ms).toBeGreaterThanOrEqual(1_900)
  expect(ms).toBeLessThan(4_000)
  await expectSynced(a.page)
  // The change went as a socket message, and the server answered it there.
  expect(ta.frames).toBeGreaterThan(frames)
  expect(ta.posts).toBe(posts)
})

test('the study page of another device follows reviews as they sync', async ({ browser }) => {
  const name = account('follow')
  const a = await device(browser)
  const b = await device(browser)
  await signIn(a.page, name)
  await importFolder(a.page, DECK)
  await signIn(b.page, name)
  await b.page.goto('/')
  expect(await deckCounts(b.page, 'Synced deck')).toEqual([2, 0, 0])

  await a.page.goto('/study')
  for (const p of ['First prompt', 'Second prompt']) {
    await expect(front(a.page)).toHaveText(p)
    await a.page.keyboard.press('Space')
    await expect(a.page.locator('.card .cf-back')).toBeVisible()
    await a.page.keyboard.press('4')
  }
  await expect(a.page.getByText('Done for now.')).toBeVisible()
  // B's deck list refreshes by itself when the reviews arrive.
  await expect(b.page.locator('.deck-row .deck-row__main > .counts__row > span')).toHaveText(['0', '0', '0'], { timeout: 15_000 })
  await expect(b.page.locator('.deck-row__sub strong')).toHaveText('2 / 2')
})

test('two tabs share one database: the second tab works through the first', async ({ browser }) => {
  const { ctx, page: one } = await device(browser)
  await signIn(one, account('tabs'))
  const two = await ctx.newPage()
  await two.goto('/settings')
  await expect(two.getByText('this tab uses the database of another Inza tab')).toBeVisible()
  await go(one, 'Settings')
  await expect(one.getByText('this tab holds the database')).toBeVisible()

  // A write in the second tab runs in the first and shows in both.
  await importFolder(two, DECK)
  await go(one, 'Decks')
  expect(await deckCounts(one, 'Synced deck')).toEqual([2, 0, 0])
  await two.goto('/study')
  await expect(front(two)).toHaveText('First prompt')
  await two.keyboard.press('Space')
  await expect(two.locator('.card .cf-back')).toHaveText('First answer')
  await two.keyboard.press('4')
  await expect(front(two)).toHaveText('Second prompt')
  // The first tab's deck list follows without a reload.
  await expect(one.locator('.deck-row .deck-row__main > .counts__row > span')).toHaveText(['1', '0', '0'])
  // The sync status is the same in both tabs.
  await expectSynced(two)
  await expectSynced(one)

  // The tab that held the database closes: the other takes over, with the
  // data, and keeps syncing.
  await one.close()
  await two.goto('/settings')
  await expect(two.getByText('this tab holds the database')).toBeVisible()
  await two.goto('/')
  expect(await deckCounts(two, 'Synced deck')).toEqual([1, 0, 0])
  await setAnswer(two, 'After the takeover')
  await expectSynced(two)
})

test('an offline device opens, keeps working and sends its changes when the network is back', async ({ browser }) => {
  const name = account('offline')
  const a = await device(browser)
  const b = await device(browser)
  await signIn(a.page, name)
  await importFolder(a.page, DECK)
  await expectSynced(a.page)
  await signIn(b.page, name)
  await offlineReady(a.page)

  await a.ctx.setOffline(true)
  // The app opens without a network, and every screen loads.
  await a.page.goto('/')
  expect(await deckCounts(a.page, 'Synced deck')).toEqual([2, 0, 0])
  await openFirstNote(a.page)
  await setAnswer(a.page, 'Written offline', false)
  await go(a.page, 'Decks')
  await a.page.getByRole('link', { name: /^Study Synced deck/ }).click()
  await expect(front(a.page)).toHaveText('First prompt')
  await a.page.keyboard.press('Space')
  await expect(a.page.locator('.card .cf-back')).toHaveText('Written offline')
  await a.page.keyboard.press('4')
  await expect(front(a.page)).toHaveText('Second prompt')
  await expect(syncBadge(a.page)).toHaveText('Offline', { timeout: 15_000 })

  await a.ctx.setOffline(false)
  await a.page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expectSynced(a.page, 20_000)
  await b.page.goto('/')
  await expect(b.page.locator('.deck-row .deck-row__main > .counts__row > span')).toHaveText(['1', '0', '0'], { timeout: 15_000 })
  await b.page.goto(NOTE)
  await expect(b.page.getByLabel('Answer', { exact: true })).toHaveValue('Written offline')
})

test('the worker answers while a snapshot download waits: the learner imports and studies', async ({ browser }) => {
  test.setTimeout(180_000)
  const name = account('snapshot')
  const a = await device(browser)
  await signIn(a.page, name)
  // Over 1000 events: a new device of the account starts from a snapshot
  // (SYNC §11), which the core's own sync downloads in the worker.
  await importFolder(a.page, bigDeck(1000))
  await expectSynced(a.page, 60_000)

  const b = await device(browser)
  // The snapshot's bytes come only when the test lets them.
  let release = () => {}
  const gate = new Promise<void>((r) => (release = r))
  let held = 0
  let failed = 0
  b.ctx.on('requestfailed', (r) => r.url().includes('/v1/snapshot/') && failed++)
  await b.ctx.route(/\/v1\/snapshot\/[0-9a-f]+$/, async (route) => {
    held++
    await gate
    await route.continue()
  })
  await b.page.goto('/settings')
  await b.page.getByLabel('Account name').fill(name)
  await b.page.getByRole('button', { name: 'Sign in' }).click()
  await expect(b.page.getByText(name, { exact: true })).toBeVisible()
  await expect.poll(() => held).toBe(1)
  const waiting = Date.now()

  // While that request waits, the worker imports a deck and stores an
  // answer. In-app navigation only: a page load would end the sync.
  await go(b.page, 'Import')
  await b.page.locator('input[webkitdirectory]').setInputFiles(DECK)
  await b.page.getByRole('button', { name: 'Import deck' }).click()
  await expect(b.page.getByText(/^Imported /)).toBeVisible()
  await go(b.page, 'Decks')
  await b.page.getByRole('link', { name: /^Study Synced deck/ }).click()
  await expect(front(b.page)).toHaveText('First prompt')
  await b.page.keyboard.press('Space')
  await expect(b.page.locator('.card .cf-back')).toHaveText('First answer')
  await b.page.keyboard.press('4')
  await expect(front(b.page)).toHaveText('Second prompt')
  await expect(syncBadge(b.page)).not.toHaveText('Synced')
  // Still the first range of the snapshot, in flight all along (a blocked
  // worker would wait for its 30 s timeout).
  expect(held).toBe(1)
  expect(failed).toBe(0)
  expect(Date.now() - waiting).toBeLessThan(15_000)

  // The snapshot comes in (in ranges); the local deck and the answer are
  // kept on top.
  release()
  await expectSynced(b.page, 60_000)
  await go(b.page, 'Decks')
  await expect(b.page.locator('.deck-row__title', { hasText: 'Big deck' })).toBeVisible()
  expect(await deckCounts(b.page, 'Synced deck')).toEqual([1, 0, 0])
})
