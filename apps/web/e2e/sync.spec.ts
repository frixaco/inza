// Sync between devices and tabs (SYNC_DESIGN): live push, local changes
// over the live socket (§8.7), one database per origin with other tabs
// going through it (§9.4), and the device that is offline.

import { type Page, expect, test } from '@playwright/test'
import { account, deckCounts, device, expectSynced, front, importFolder, manifest, signIn, writeDeck } from './helpers'

const DECK = writeDeck({
  'deck.yaml': manifest('e2e/sync', 'Synced deck'),
  'notes/a.yaml': `notes:
  - {id: one, type: prompt_response, prompt: First prompt, answer: First answer}
  - {id: two, type: prompt_response, prompt: Second prompt, answer: Second answer}
`,
})

const NOTE = `/edit/${encodeURIComponent('e2e/sync:one')}`

/** In-app navigation from the top bar. A page load would give up the tab's
 *  database lock (another tab takes it) and needs the network. */
async function go(page: Page, label: 'Decks' | 'Browse' | 'Settings' | 'Conflicts') {
  await page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name: label }).click()
}

/** Opens the first note from Browse, in the app. */
async function openFirstNote(page: Page) {
  await go(page, 'Browse')
  await page.getByRole('row', { name: /First prompt/ }).click()
  await expect(page.getByRole('heading', { name: 'Edit note' })).toBeVisible()
}

async function setAnswer(page: Page, text: string, open = true) {
  if (open) await page.goto(NOTE)
  await page.getByLabel('Answer', { exact: true }).fill(text)
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('status')).toHaveText('Saved.')
}

/** Counts this device's `POST /v1/sync` requests (the worker's XHR) and the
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
  await b.page.goto(NOTE)
  await expect(b.page.getByLabel('Answer', { exact: true })).toHaveValue('First answer')

  // A opens the editor (a page load: its start sync is a POST), then waits
  // until its socket is open and has had its first round.
  await a.page.goto(NOTE)
  const replies = ta.replies
  await expect.poll(() => ta.replies).toBeGreaterThan(replies)
  await expectSynced(a.page)
  const posts = ta.posts
  const frames = ta.frames
  await setAnswer(a.page, 'Changed on A', false)
  const saved = Date.now()
  // B shows it without a reload: the server pushed it (the editor reads
  // the note again only when it opens, so reopen it after the deck list).
  await b.page.goto('/browse')
  await expect(b.page.getByRole('row', { name: /First prompt/ })).toBeVisible()
  await expect(async () => {
    await b.page.goto(NOTE)
    await expect(b.page.getByLabel('Answer', { exact: true })).toHaveValue('Changed on A', { timeout: 500 })
  }).toPass({ timeout: 8_000 })
  // 2 s debounce, then less than 2 s to the other device (SYNC §1).
  expect(Date.now() - saved).toBeLessThan(6_000)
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
  // The service worker has cached the app (src/sw.js).
  await expect.poll(() => a.page.evaluate(() => navigator.serviceWorker.controller !== null)).toBe(true)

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
  await expect(a.page.locator('.topbar__end .badge')).toHaveText('Offline', { timeout: 15_000 })

  await a.ctx.setOffline(false)
  await a.page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expectSynced(a.page, 20_000)
  await b.page.goto('/')
  await expect(b.page.locator('.deck-row .deck-row__main > .counts__row > span')).toHaveText(['1', '0', '0'], { timeout: 15_000 })
  await b.page.goto(NOTE)
  await expect(b.page.getByLabel('Answer', { exact: true })).toHaveValue('Written offline')
})
