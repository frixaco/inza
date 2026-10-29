// Stress (pass 3): big decks, many decks, heavy cards. Each test records its
// numbers as annotations (`numbers`), printed by the list reporter, and
// fails only on a limit far above the measured value, so a slow machine
// does not fail it but a regression by an order of magnitude does.

import { type Page, expect, test } from '@playwright/test'
import { device, front, go, importFolder, manifest, writeDeck } from './helpers'

const BIG = Number(process.env.STRESS_NOTES ?? 20_000)

test.describe.configure({ timeout: 300_000 })

/** Records a number for the report. */
function record(name: string, value: number, unit: string) {
  const v = `${name}: ${Math.round(value * 10) / 10} ${unit}`
  test.info().annotations.push({ type: 'numbers', description: v })
  console.log(`[numbers] ${v}`)
}

async function timed<T>(f: () => Promise<T>): Promise<[T, number]> {
  const t = performance.now()
  const v = await f()
  return [v, performance.now() - t]
}

/** JS heap of the page and of its workers (CDP), in MiB. */
async function heapMiB(page: Page): Promise<number> {
  const cdp = await page.context().newCDPSession(page)
  await cdp.send('Performance.enable')
  const m = await cdp.send('Performance.getMetrics')
  const used = m.metrics.find((x) => x.name === 'JSHeapUsedSize')?.value ?? 0
  return used / 2 ** 20
}

test('many decks: the deck list and the palette load in one pass', async ({ browser }) => {
  const { page } = await device(browser)
  const N = 30
  for (let d = 0; d < N; d++) {
    const notes = Array.from({ length: 200 }, (_, i) => `  - {id: n${i}, type: prompt_response, prompt: 'D${d} Q${i}', answer: A${i}}`).join('\n')
    await importFolder(page, writeDeck({ 'deck.yaml': manifest(`stress/many-${d}`, `Deck ${String(d).padStart(2, '0')}`), 'notes/a.yaml': `notes:\n${notes}\n` }))
  }
  await go(page, 'Browse')
  await expect(page.getByRole('heading', { name: 'Browse' })).toBeVisible()
  const times: number[] = []
  for (let i = 0; i < 3; i++) {
    await go(page, 'Stats')
    await expect(page.getByRole('heading', { name: 'Stats' })).toBeVisible()
    const [, ms] = await timed(async () => {
      await go(page, 'Decks')
      await expect(page.locator('.deck-row')).toHaveCount(N)
      await expect(page.locator('.deck-row__sub strong').first()).toHaveText('0 / 20')
    })
    times.push(ms)
  }
  record(`deck list, ${N} decks × 200 notes (best of 3)`, Math.min(...times), 'ms')
  const [, pal] = await timed(async () => {
    await page.keyboard.press('ControlOrMeta+k')
    await expect(page.locator('.palette__item').filter({ hasText: 'Study Deck 29' })).toBeVisible()
  })
  record(`palette with ${N} decks`, pal, 'ms')
  await page.keyboard.press('Escape')
  expect(Math.min(...times)).toBeLessThan(20_000)
})

test('a deck with tens of thousands of notes: import, deck list, browse, search, study, memory', async ({ browser }) => {
  // Notes over 40 files, with tags, a cloze every tenth note.
  const files: Record<string, string> = { 'deck.yaml': manifest('stress/big', 'Big deck') }
  const per = Math.ceil(BIG / 40)
  for (let f = 0; f < 40; f++) {
    const lines: string[] = []
    for (let i = f * per; i < Math.min(BIG, (f + 1) * per); i++) {
      lines.push(i % 10 === 9
        ? `  - {id: c${i}, type: cloze, tags: [big/t${i % 7}], text: 'Fact ${i}: the <span data-cloze="c1">answer ${i}</span> is here.'}`
        : `  - {id: n${i}, type: prompt_response, tags: [big/t${i % 7}], prompt: 'Question number ${i}', answer: 'Answer ${i}'}`)
    }
    files[`notes/f${String(f).padStart(2, '0')}.yaml`] = `notes:\n${lines.join('\n')}\n`
  }
  const dir = writeDeck(files)
  const { page } = await device(browser)
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))

  await page.goto('/import')
  const [, prepare] = await timed(async () => {
    await page.locator('input[webkitdirectory]').setInputFiles(dir)
    await expect(page.getByRole('heading', { name: 'Big deck' })).toBeVisible({ timeout: 240_000 })
  })
  record(`import ${BIG} notes: read, validate and preview`, prepare, 'ms')
  const [, apply] = await timed(async () => {
    await page.getByRole('button', { name: 'Import deck' }).click()
    await expect(page.getByText(/^Imported /)).toBeVisible({ timeout: 240_000 })
  })
  record(`import ${BIG} notes: apply`, apply, 'ms')

  const [, list] = await timed(async () => {
    await go(page, 'Decks')
    await expect(page.locator('.deck-row__sub')).toContainText(`${BIG.toLocaleString('en-US')} cards`, { timeout: 60_000 })
  })
  record('deck list', list, 'ms')

  // Browse: all cards in one search, the first 500 drawn.
  const [, browse] = await timed(async () => {
    await go(page, 'Browse')
    await expect(page.getByText(/^The first 500 of /)).toBeVisible({ timeout: 60_000 })
  })
  record(`browse all ${BIG} cards`, browse, 'ms')
  const [, scroll] = await timed(async () => {
    for (let i = 0; i < 20; i++) await page.mouse.wheel(0, 2_000)
    await page.locator('table.table tbody tr').last().scrollIntoViewIfNeeded()
  })
  record('browse: scroll 500 rows to the end', scroll, 'ms')
  const [, search] = await timed(async () => {
    await page.getByLabel('Search note text').fill(`Question number ${BIG - 2}`)
    await expect(page.locator('table.table tbody tr')).toHaveCount(1, { timeout: 60_000 })
  })
  record('search one note by text (includes the 200 ms debounce)', search, 'ms')
  const [, many] = await timed(async () => {
    await page.getByLabel('Search note text').fill('Fact')
    await expect(page.getByText(`The first 500 of ${(BIG / 10).toLocaleString('en-US')} cards.`, { exact: false })).toBeVisible({ timeout: 60_000 })
  })
  record(`search a word in ${BIG / 10} notes (includes the debounce)`, many, 'ms')

  // Study: the first card, then answers.
  await go(page, 'Decks')
  await expect(page.locator('.deck-row__sub')).toContainText('cards', { timeout: 60_000 })
  const [, first] = await timed(async () => {
    await page.getByRole('link', { name: /^Study Big deck/ }).click()
    await expect(front(page)).toHaveText('Question number 0', { timeout: 60_000 })
  })
  record('study: first card', first, 'ms')
  const answers = 20
  const [, answering] = await timed(async () => {
    for (let i = 0; i < answers; i++) {
      const before = await front(page).innerText()
      await page.keyboard.press('Space')
      await expect(page.getByRole('group', { name: 'Grade' })).toBeVisible()
      await page.keyboard.press('4')
      await expect(front(page)).not.toHaveText(before)
    }
  })
  record('study: reveal + answer + next card, mean', answering / answers, 'ms')

  record('page JS heap', await heapMiB(page), 'MiB')
  const usage = await page.evaluate(async () => (await navigator.storage.estimate()) as StorageEstimate & { usageDetails?: { fileSystem?: number } })
  record('OPFS database size', (usage.usageDetails?.fileSystem ?? 0) / 2 ** 20, 'MiB')
  expect(errors).toEqual([])
  expect(answering / answers).toBeLessThan(5_000)
})
