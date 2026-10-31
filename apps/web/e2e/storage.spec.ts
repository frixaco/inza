// Tabs and browser storage (pass 3, SYNC §9.4, §9.8): many tabs at once,
// the tab that holds the database closes during a write, the storage quota
// is full, and an old tab blocks the database files.

import { type Page, expect, test } from '@playwright/test'
import { deckCounts, device, exactly, front, go, importFolder, manifest, notePath, slowCore, writeDeck } from './helpers'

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

test('the tab that holds the database closes during a write: the other tab says so, then works', async ({ browser }) => {
  const ctx = await browser.newContext()
  await slowCore(ctx, 0)
  const leader = await ctx.newPage()
  await leader.goto('/')
  await expect(leader.getByRole('heading', { name: 'Decks' })).toBeVisible()
  await importFolder(leader, DECK)
  // From now on every answer of the core takes a second, so the close falls
  // inside the write.
  await leader.evaluate(() => ((window as unknown as { slowCoreMs: number }).slowCoreMs = 1_000))
  const other = await ctx.newPage()
  await other.goto(note(0))
  await expect(other.getByLabel('Answer', { exact: true })).toHaveValue('Answer 0')
  await other.getByLabel('Answer', { exact: true }).fill('Written during the close')
  await other.getByRole('button', { name: 'Save' }).click()
  await leader.close()
  // Either the write ran before the close (Saved) or the tab says it may
  // not have: never a silent hang.
  const saved = other.getByRole('status').filter({ hasText: exactly('Saved.') })
  await expect(saved.or(other.getByText('The Inza tab that held the database closed.'))).toBeVisible({ timeout: 15_000 })
  const wasSaved = await saved.isVisible()
  // The other tab now holds the database; a write it saw saved is there.
  await other.reload()
  if (wasSaved) await expect(other.getByLabel('Answer', { exact: true })).toHaveValue('Written during the close')
  await other.getByLabel('Answer', { exact: true }).fill('Written after the close')
  await other.getByRole('button', { name: 'Save' }).click()
  await expect(other.getByRole('status')).toHaveText('Saved.', { timeout: 15_000 })
  await go(other, 'Decks')
  expect(await deckCounts(other, 'Tabs deck')).toEqual([8, 0, 0])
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
