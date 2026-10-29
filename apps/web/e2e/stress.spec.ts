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

// ---- heavy cards ----

const rows = Array.from({ length: 300 }, (_, i) => `<tr><td>${i}</td><td>Row ${i} text</td><td><code>x${i}</code></td><td><mark>m${i}</mark></td></tr>`).join('')
const deepDiv = `${'<blockquote>'.repeat(30)}${'<div>'.repeat(30)}Deep inside${'</div>'.repeat(30)}${'</blockquote>'.repeat(30)}`
const deepList = `${'<ul><li>level'.repeat(30)}${'</li></ul>'.repeat(30)}`
const matrix = `<math display="block"><mrow><mo>(</mo><mtable>${Array.from({ length: 20 }, (_, r) => `<mtr>${Array.from({ length: 20 }, (_, c) => `<mtd><msub><mi>a</mi><mn>${r}${c}</mn></msub></mtd>`).join('')}</mtr>`).join('')}</mtable><mo>)</mo></mrow></math>`
const fracs = `<math display="block">${'<mfrac><mn>1</mn><mrow><mn>1</mn><mo>+</mo>'.repeat(20)}<mi>x</mi>${'</mrow></mfrac>'.repeat(20)}</math>`
const roots = `<math>${'<msqrt><mn>2</mn><mo>+</mo>'.repeat(25)}<mn>2</mn>${'</msqrt>'.repeat(25)}</math>`
const zalgo = 'Z' + '\u0301\u0302\u0303\u0304\u0305\u0306\u0307\u0308\u0309\u030a'.repeat(8) + 'algo'
const unicode = [
  zalgo,
  'עברית mixed with English and <span dir="rtl" lang="ar">العربية ١٢٣</span>',
  '👩‍👩‍👧‍👦 🏳️‍🌈 🇺🇿 🇯🇵 👍🏽 ',
  '𠮷野家 𩸽 <ruby>𠮷<rt>よし</rt></ruby>',
  'ภาษาไทยไม่มีช่องว่างระหว่างคำเลยแม้แต่น้อย',
  'हिन्दी देवनागरी क्षत्रिय',
  'zero\u200bwidth\u200djoin\u2060word&#xFEFF;bom',
].join('<br>')
const longWord = 'x'.repeat(2_000)

const HEAVY: [string, string][] = [
  ['table', `<table><thead><tr><th>#</th><th>Text</th><th>Code</th><th>Mark</th></tr></thead><tbody>${rows}</tbody></table>`],
  ['deep', deepDiv],
  ['lists', deepList],
  ['matrix', matrix],
  ['fractions', fracs],
  ['roots', roots],
  ['unicode', unicode],
  ['longword', longWord],
]

test('heavy cards: big and deep HTML, big and deep MathML, odd Unicode', async ({ browser }) => {
  const notes = HEAVY.map(([id, html]) => `  - id: ${id}\n    type: prompt_response\n    prompt: |\n      ${html}\n    answer: Answer ${id}\n`).join('')
  const { page } = await device(browser)
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  await importFolder(page, writeDeck({ 'deck.yaml': manifest('stress/heavy', 'Heavy cards'), 'notes/a.yaml': `notes:\n${notes}` }))
  await page.goto('/study')
  for (const [id] of HEAVY) {
    await expect(page.locator('.card')).toBeVisible()
    const [, ms] = await timed(async () => {
      await page.keyboard.press('Space')
      await expect(page.locator('.card .cf-back')).toHaveText(`Answer ${id}`)
    })
    record(`heavy card ${id}: reveal`, ms, 'ms')
    // The page never scrolls sideways: wide content scrolls inside the card.
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)
    expect(overflow, `page overflow on ${id}`).toBeLessThanOrEqual(0)
    if (process.env.SHOTS) {
      for (const theme of ['light', 'dark']) {
        await page.evaluate((t) => document.documentElement.setAttribute('data-theme', t), theme)
        await page.waitForTimeout(300) // colour transitions
        await page.screenshot({ path: `${process.env.SHOTS}/heavy-${id}-${theme}.png` })
      }
      await page.evaluate(() => document.documentElement.setAttribute('data-theme', 'light'))
    }
    await page.keyboard.press('4')
    await expect(page.getByRole('button', { name: 'Show answer' }).or(page.getByText('Done for now.'))).toBeVisible()
  }
  await expect(page.getByText('Done for now.')).toBeVisible()
  expect(errors).toEqual([])
})
