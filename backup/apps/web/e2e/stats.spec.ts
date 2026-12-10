// Stats (stats.tsx): today's reviews, the streak and the review heatmap
// (design system B.9), card states, retention and the forecast follow what
// the learner did, per deck and for all decks.

import { expect, test } from '@playwright/test'
import { device, front, importFolder, manifest, writeDeck } from './helpers'

const notes = (p: string, n: number) =>
  `notes:\n${Array.from({ length: n }, (_, i) => `  - {id: ${p}${i}, type: prompt_response, prompt: ${p} q${i}, answer: ${p} a${i}}`).join('\n')}\n`

test('stats count today’s answers, the streak and heatmap, card states, retention and the forecast', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, writeDeck({ 'deck.yaml': manifest('e2e/s1', 'Stats one'), 'notes/a.yaml': notes('s', 3) }))
  await importFolder(page, writeDeck({ 'deck.yaml': manifest('e2e/s2', 'Stats two'), 'notes/a.yaml': notes('t', 2) }))
  await page.goto('/study?deck=e2e%2Fs1')
  // Again on the first card, Easy on the second; the third stays new.
  for (const [p, g] of [['s q0', '1'], ['s q1', '4']]) {
    await expect(front(page)).toHaveText(p)
    await page.keyboard.press('Space')
    await expect(page.locator('.card .cf-back')).toBeVisible()
    await page.keyboard.press(g)
  }
  await expect(front(page)).not.toHaveText('s q1')

  await page.goto('/stats')
  const stat = (section: string, label: string) =>
    page.locator('.section').filter({ has: page.locator('.section__head', { hasText: new RegExp(`^${section}`) }) }).locator('.stat', { has: page.locator('.legend', { hasText: new RegExp(`^${label}$`) }) }).locator('.stat__value')
  await expect(stat('Today', 'Reviews')).toHaveText('2')
  await expect(stat('Today', 'New left')).toHaveText('3')
  await expect(stat('Reviews', 'Today')).toHaveText('2')
  await expect(stat('Reviews', 'Streak')).toHaveText('1 d')
  await expect(stat('Reviews', 'Reviews')).toHaveText('2')
  // A year of days, oldest first; today, the only day with reviews, is the
  // busiest and has the ring; the rest of this week is still to come.
  const cells = page.locator('.heatmap__grid i')
  await expect(page.locator('.heatmap__grid i:not(.is-future)')).toHaveCount(365)
  await expect(page.locator('.heatmap__grid i.h4')).toHaveCount(1)
  await expect(page.locator('.heatmap__grid i.h0')).toHaveCount(364)
  await expect(page.locator('.heatmap__grid i.is-today')).toHaveClass('h4 is-today')
  await expect(page.locator('.heatmap__grid i.is-today')).toHaveAttribute('title', /: 2 reviews$/)
  // Weeks are columns: the last cell (today or a day to come) ends the
  // week in the bottom row.
  const tops = await cells.evaluateAll((es) => es.map((e) => e.getBoundingClientRect().top))
  expect(tops.at(-1)).toBe(Math.max(...tops))
  expect(new Set(tops).size).toBe(7)
  // It opens scrolled to today.
  expect(await page.locator('.heatmap').evaluate((e) => e.scrollLeft + e.clientWidth >= e.scrollWidth - 1)).toBe(true)
  await expect(page.getByText('5 in total')).toBeVisible()
  await expect(stat('Cards', 'New')).toHaveText('3')
  await expect(stat('Cards', 'Learning')).toHaveText('1')
  await expect(stat('Cards', 'Review')).toHaveText('1')
  // Answers of new cards are not retention reviews yet.
  await expect(stat('Retention', 'All')).toHaveText('—')
  // Easy gives a review in a few days: the forecast has it.
  await expect(page.locator('.section', { hasText: 'Forecast' }).locator('.legend').last()).toHaveText(/^[1-9]\d* due in 30 days$/)

  await page.getByLabel('Deck').selectOption({ label: 'Stats two' })
  await expect(page).toHaveURL(/deck=e2e%2Fs2/)
  await expect(stat('Today', 'Reviews')).toHaveText('0')
  await expect(stat('Reviews', 'Streak')).toHaveText('0 d')
  await expect(page.locator('.heatmap__grid i.h0')).toHaveCount(365)
  await expect(page.getByText('2 in total')).toBeVisible()
  await expect(page.getByText('Nothing is due in the next 30 days.')).toBeVisible()
})
