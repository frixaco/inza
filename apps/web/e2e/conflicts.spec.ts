// Conflicts (SYNC §6): two offline devices change one note. Different
// fields merge; the same field keeps the first push and shows both values
// on every device until the learner chooses; delete against edit asks too.

import { type Page, expect, test } from '@playwright/test'
import { account, device, expectSynced, go, importFolder, manifest, offlineReady, saveField, signIn, syncBadge, writeDeck } from './helpers'

const DECK = writeDeck({
  'deck.yaml': manifest('e2e/conflict', 'Conflict deck'),
  'notes/a.yaml': 'notes:\n  - {id: n, type: prompt_response, prompt: Original prompt, answer: Original answer}\n',
})

/** Two signed-in devices of one account with the deck, both able to work
 *  offline. */
async function twoDevices(browser: import('@playwright/test').Browser) {
  const name = account('conflict')
  const a = await device(browser)
  const b = await device(browser)
  await signIn(a.page, name)
  await importFolder(a.page, DECK)
  await expectSynced(a.page)
  await signIn(b.page, name)
  for (const d of [a, b]) {
    await offlineReady(d.page)
    await openNote(d.page)
  }
  return { a, b }
}

async function openNote(page: Page) {
  await go(page, 'Browse')
  await page.getByRole('row', { name: /prompt/i }).click()
  await expect(page.getByRole('heading', { name: 'Edit note' })).toBeVisible()
}

/** Brings a device online and waits for its sync. */
async function online(d: { ctx: import('@playwright/test').BrowserContext; page: Page }) {
  await d.ctx.setOffline(false)
  await d.page.evaluate(() => window.dispatchEvent(new Event('online')))
  await expectSynced(d.page, 20_000)
}

async function values(page: Page) {
  await openNote(page)
  return [await page.getByLabel('Prompt', { exact: true }).inputValue(), await page.getByLabel('Answer', { exact: true }).inputValue()]
}

test('edits to different fields of one note merge with no conflict', async ({ browser }) => {
  const { a, b } = await twoDevices(browser)
  await a.ctx.setOffline(true)
  await b.ctx.setOffline(true)
  await saveField(a.page, 'Answer', 'Answer from A')
  await saveField(b.page, 'Prompt', 'Prompt from B')
  await online(a)
  await online(b)
  await expect.poll(() => values(a.page), { timeout: 15_000 }).toEqual(['Prompt from B', 'Answer from A'])
  expect(await values(b.page)).toEqual(['Prompt from B', 'Answer from A'])
  await go(b.page, 'Sync issues')
  await expect(b.page.getByText('No sync issues.')).toBeVisible()
})

test('the same field: the first push wins, both devices show both, the choice syncs', async ({ browser }) => {
  const { a, b } = await twoDevices(browser)
  await a.ctx.setOffline(true)
  await b.ctx.setOffline(true)
  await saveField(a.page, 'Answer', 'Answer from A')
  await saveField(b.page, 'Answer', 'Answer from B')
  await online(a)
  await online(b)
  // Nothing is overwritten silently: B now shows the server's value…
  expect(await values(b.page)).toEqual(['Original prompt', 'Answer from A'])
  // …and both devices list the conflict with both values.
  for (const d of [b, a]) {
    await expect(async () => {
      await go(d.page, 'Sync issues')
      await expect(d.page.getByText('Edited on two devices')).toBeVisible({ timeout: 1_000 })
    }).toPass({ timeout: 15_000 })
    await expect(d.page.getByRole('button', { name: /Kept · synced first/ })).toContainText('Answer from A')
    await expect(d.page.getByRole('button', { name: /Not kept · synced later/ })).toContainText('Answer from B')
  }
  // An open conflict does not block study or sync.
  await expect(syncBadge(a.page)).toHaveText('Synced')

  // A writes a new value (SYNC §6.2). Keep is disabled until every field
  // has a choice.
  await expect(a.page.getByRole('button', { name: 'Keep chosen versions' })).toBeDisabled()
  await a.page.getByLabel('New value for Answer').fill('Answer from <b>both</b>')
  await a.page.getByRole('button', { name: 'Keep chosen versions' }).click()
  await expect(a.page.getByText('No sync issues.')).toBeVisible()
  await expectSynced(a.page)
  await expect.poll(() => values(b.page), { timeout: 15_000 }).toEqual(['Original prompt', 'Answer from <b>both</b>'])
  await go(b.page, 'Sync issues')
  await expect(b.page.getByText('No sync issues.')).toBeVisible()
  expect(await values(a.page)).toEqual(['Original prompt', 'Answer from <b>both</b>'])
})

test('the nav counts open sync issues; a new value taken as it is keeps its text', async ({ browser }) => {
  const { a, b } = await twoDevices(browser)
  await a.ctx.setOffline(true)
  await b.ctx.setOffline(true)
  await saveField(a.page, 'Answer', 'Answer from A')
  await saveField(b.page, 'Answer', 'Answer from B')
  await online(a)
  await online(b)
  const nav = b.page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name: /Sync issues/ })
  await expect(nav).toHaveAccessibleName(/1 open/, { timeout: 15_000 })
  await go(b.page, 'Sync issues')
  // The new value starts as the kept text; choosing it unchanged keeps
  // that text (it once saved an empty field).
  await expect(b.page.getByLabel('New value for Answer')).toHaveValue('Answer from A')
  await b.page.getByLabel('New value for Answer').click()
  await b.page.getByRole('button', { name: 'Keep chosen versions' }).click()
  await expect(b.page.getByText('No sync issues.')).toBeVisible()
  await expect(nav).toHaveAccessibleName('Sync issues')
  expect(await values(b.page)).toEqual(['Original prompt', 'Answer from A'])
})

/** Deletes the note on A and edits it on B while both are offline, then
 *  syncs A first: B's edit meets a deleted note. */
async function deleteAndEdit(browser: import('@playwright/test').Browser) {
  const { a, b } = await twoDevices(browser)
  await a.ctx.setOffline(true)
  await b.ctx.setOffline(true)
  // Delete asks once more.
  await a.page.getByRole('button', { name: 'Delete note' }).click()
  await a.page.getByRole('button', { name: 'Delete this note?' }).click()
  await expect(a.page.getByText('No cards match.')).toBeVisible()
  await saveField(b.page, 'Answer', 'Edited while deleted')
  await online(a)
  await online(b)
  await go(b.page, 'Sync issues')
  await expect(b.page.getByText('Deleted on one device, edited on another')).toBeVisible()
  // The edit is the default for a restore.
  await expect(b.page.getByRole('button', { name: /Not kept · synced later/ })).toHaveAttribute('aria-pressed', 'true')
  return { a, b }
}

const KEY = `/edit/${encodeURIComponent('e2e/conflict:n')}`

test('deleted on one device, edited on the other: restore with the edit, and the cards come back', async ({ browser }) => {
  const { a, b } = await deleteAndEdit(browser)
  await b.page.getByRole('button', { name: 'Restore with the edit' }).click()
  await expect(b.page.getByText('No sync issues.')).toBeVisible()
  await expectSynced(b.page)
  await go(b.page, 'Browse')
  await expect(b.page.getByRole('row', { name: /Original prompt/ })).toContainText('new')
  for (const d of [b, a]) {
    await expect(async () => {
      await d.page.goto(KEY)
      await expect(d.page.getByLabel('Answer', { exact: true })).toHaveValue('Edited while deleted', { timeout: 1_000 })
    }).toPass({ timeout: 15_000 })
  }
})

test('deleted on one device, edited on the other: keep deleted', async ({ browser }) => {
  const { a, b } = await deleteAndEdit(browser)
  await b.page.getByRole('button', { name: 'Keep deleted' }).click()
  await expect(b.page.getByText('No sync issues.')).toBeVisible()
  await expectSynced(b.page)
  for (const d of [b, a]) {
    await d.page.goto(KEY)
    await expect(d.page.getByText('This note does not exist any more.')).toBeVisible()
  }
})

test('an import the server rejects shows its reason once, with the number of changes', async ({ browser }) => {
  // The server refuses an ID over 1 KiB (SYNC §9.5), and with it every
  // event of the import's group: one reason for each of them.
  const { page } = await device(browser)
  await signIn(page, account('rejected'))
  const notes = Array.from({ length: 50 }, (_, i) => `  - {id: n${i}, type: prompt_response, prompt: 'Q${i}', answer: A${i}}`).join('\n')
  await importFolder(page, writeDeck({
    'deck.yaml': manifest('e2e/long-id', 'Long ID deck'),
    'notes/a.yaml': `notes:\n  - {id: n${'x'.repeat(1100)}, type: prompt_response, prompt: Long, answer: L}\n${notes}\n`,
  }))
  await expectSynced(page)
  await go(page, 'Sync issues')
  const rows = page.locator('.section').filter({ hasText: 'Rejected changes' }).locator('.list__item')
  await expect(rows).toHaveCount(1)
  await expect(rows).toContainText('an ID is longer than 1024 bytes')
  await expect(rows.locator('.t-meta')).toHaveText(/^\d+ changes$/)
  // The server kept nothing of them: this device shows what they held.
  await rows.getByText(/changes not kept/).click()
  await expect(rows.locator('.lost')).toContainText(`n${'x'.repeat(1100)}`)
  await expect(rows.locator('.lost')).toContainText('Prompt: Long')
})
