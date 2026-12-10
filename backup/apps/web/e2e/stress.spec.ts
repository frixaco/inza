// Stress (pass 3): many decks and heavy cards; the deck of 20 000 notes is
// in perf.spec.ts. Each test records its numbers as annotations
// (`numbers`), printed by the list reporter, and fails only on a limit far
// above the measured value, so a slow machine does not fail it but a
// regression by an order of magnitude does.

import { expect, test } from '@playwright/test'
import { device, go, importFolder, manifest, writeDeck } from './helpers'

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
