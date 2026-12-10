// Browse (browse.tsx): search, deck filter, the state tabs with their
// counts, the archive, and the actions on selected cards.

import { type Page, expect, test } from '@playwright/test'
import { deckCounts, device, front, importFolder, manifest, writeDeck } from './helpers'

const DECK = writeDeck({
  'deck.yaml': manifest('e2e/browse', 'Browse deck'),
  'notes/a.yaml': `notes:
  - {id: apple, type: prompt_response, prompt: "<b>Apple</b> in French?", answer: pomme}
  - {id: pear, type: prompt_response, prompt: Pear in French?, answer: poire}
  - {id: plum, type: prompt_response, prompt: Plum in French?, answer: prune}
  - {id: cherry, type: prompt_response, prompt: Cherry in French?, answer: cerise}
`,
})
const OTHER = writeDeck({
  'deck.yaml': manifest('e2e/other', 'Other deck'),
  'notes/a.yaml': 'notes:\n  - {id: x, type: prompt_response, prompt: Apple tree?, answer: pommier}\n',
})

const rows = (page: Page) => page.locator('.table tbody tr')
const tab = (page: Page, name: string) => page.getByRole('tab', { name: new RegExp(`^${name} `) })
const select = (page: Page, prompt: string) => page.getByRole('checkbox', { name: `Select ${prompt}` })

test('search ignores HTML and case; the deck filter and tabs narrow the list', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, DECK)
  await importFolder(page, OTHER)
  await page.goto('/browse')
  await expect(rows(page)).toHaveCount(5)
  await expect(tab(page, 'All')).toHaveText('All 5')

  await page.getByLabel('Search note text').fill('APPLE')
  await expect(rows(page)).toHaveCount(2)
  await page.getByLabel('Deck').selectOption({ label: 'Browse deck' })
  await expect(rows(page)).toHaveCount(1)
  await expect(rows(page).first()).toContainText('Apple in French?')
  await expect(page).toHaveURL(/deck=e2e%2Fbrowse/)

  await page.getByLabel('Search note text').fill('')
  await expect(rows(page)).toHaveCount(4)
  // Arrow keys move between the tabs.
  await tab(page, 'All').focus()
  await page.keyboard.press('ArrowRight')
  await expect(tab(page, 'New')).toHaveAttribute('aria-selected', 'true')
  await expect(tab(page, 'New')).toBeFocused()
  await page.keyboard.press('ArrowRight')
  await expect(page.getByText('No cards match.')).toBeVisible()

  await tab(page, 'All').click()
  await rows(page).filter({ hasText: 'Pear' }).click()
  await expect(page.getByRole('textbox', { name: 'Answer', exact: true })).toHaveValue('poire')
})

test('set due date, forget and suspend the selected cards', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, DECK)
  await page.goto('/browse')
  await select(page, 'Apple in French?').check()
  await select(page, 'Pear in French?').check()
  await expect(page.getByText('2 cards selected')).toBeVisible()

  // Due today: the new cards become reviews due now.
  await page.getByRole('button', { name: 'Set due date' }).click()
  await page.getByLabel('Due in at least, days').fill('0')
  await page.getByLabel('Due in at most, days').fill('0')
  await page.getByRole('button', { name: 'Set due date' }).last().click()
  await expect(page.getByText('2 cards selected')).toHaveCount(0)
  await expect(tab(page, 'Review')).toHaveText('Review 2')
  await expect(tab(page, 'New')).toHaveText('New 2')
  await page.goto('/')
  expect(await deckCounts(page, 'Browse deck')).toEqual([2, 0, 2])

  // Forget one of them: it is new again.
  await page.goto('/browse')
  await tab(page, 'Review').click()
  await select(page, 'Pear in French?').check()
  await page.getByRole('button', { name: 'Forget' }).click()
  await page.getByRole('button', { name: 'Forget 1 card' }).click()
  await expect(tab(page, 'Review')).toHaveText('Review 1')
  await expect(tab(page, 'New')).toHaveText('New 3')

  // Select all shown, suspend, unsuspend.
  await tab(page, 'All').click()
  await page.getByRole('checkbox', { name: 'Select all shown cards' }).check()
  await page.getByRole('button', { name: 'Suspend' }).click()
  await expect(tab(page, 'Suspended')).toHaveText('Suspended 4')
  await page.goto('/')
  expect(await deckCounts(page, 'Browse deck')).toEqual([0, 0, 0])
  await page.goto('/browse')
  await page.getByRole('checkbox', { name: 'Select all shown cards' }).check()
  await page.getByRole('button', { name: 'Unsuspend' }).click()
  await expect(tab(page, 'Suspended')).toHaveText('Suspended 0')
})

test('reposition new cards changes the order they are studied in', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, DECK)
  await page.goto('/browse')
  await expect(rows(page).first().locator('td').nth(4)).toHaveText('#1')
  await select(page, 'Cherry in French?').check()
  await select(page, 'Plum in French?').check()
  await page.getByRole('button', { name: 'Reposition' }).click()
  await page.getByLabel('Shift other new cards').check()
  await page.getByRole('button', { name: 'Reposition' }).last().click()
  await expect(page.getByText('2 cards selected')).toHaveCount(0)
  // The selected cards keep their order among themselves: plum, cherry.
  const due = async (p: string) => rows(page).filter({ hasText: p }).locator('td').nth(4).textContent()
  await expect.poll(() => due('Plum')).toBe('#1')
  expect(await due('Cherry')).toBe('#2')
  expect(await due('Apple')).toBe('#3')
  await page.goto('/study')
  await expect(front(page)).toHaveText('Plum in French?')

  // Reposition is only for new cards.
  await page.keyboard.press('Space')
  await expect(page.locator('.card .cf-back')).toHaveText('prune')
  await page.keyboard.press('4')
  await expect(front(page)).toHaveText('Cherry in French?')
  await page.goto('/browse')
  await page.getByRole('checkbox', { name: 'Select all shown cards' }).check()
  await expect(page.getByRole('button', { name: 'Reposition' })).toBeDisabled()
})

test('archived cards are listed apart and come back with their note', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, DECK)
  // Only answered cards are archived; a never-answered card is deleted
  // (DECK_DESIGN §11 Cards). Answer apple, pear and plum.
  await page.goto('/study')
  for (const answer of ['pomme', 'poire', 'prune']) {
    await expect(page.locator('.card')).toHaveAttribute('aria-label', 'Flashcard, front')
    await page.keyboard.press('Space')
    await expect(page.locator('.card .cf-back')).toHaveText(answer)
    await page.keyboard.press('4')
  }
  await expect(front(page)).toHaveText('Cherry in French?')
  await page.goto(`/edit/${encodeURIComponent('e2e/browse:plum')}`)
  await page.getByRole('button', { name: 'Archive note' }).click()
  await expect(page.getByText('This note is in the archive.')).toBeVisible()
  await page.goto('/browse')
  await expect(tab(page, 'All')).toHaveText('All 3')
  await expect(tab(page, 'Archived')).toHaveText('Archived 1')
  await tab(page, 'Archived').click()
  await expect(rows(page)).toHaveCount(1)
  await expect(rows(page).first()).toContainText('archived')
  await rows(page).first().click()
  await page.getByRole('button', { name: 'Restore note' }).click()
  await page.goto('/browse')
  await expect(tab(page, 'Archived')).toHaveText('Archived 0')
  await expect(tab(page, 'All')).toHaveText('All 4')
})

test('a long list loads more rows as it scrolls, and keeps them after a change', async ({ browser }) => {
  const { page } = await device(browser)
  const notes = Array.from({ length: 450 }, (_, i) => `  - {id: n${i}, type: prompt_response, prompt: Long ${i}, answer: a${i}}`).join('\n')
  await importFolder(page, writeDeck({ 'deck.yaml': manifest('e2e/long', 'Long deck'), 'notes/a.yaml': `notes:\n${notes}\n` }))
  await page.goto('/browse')
  await expect(page.getByText('200 of 450 cards')).toBeVisible()
  await expect(rows(page)).toHaveCount(200)
  // The next pages load before the end of the list is on screen.
  await rows(page).last().scrollIntoViewIfNeeded()
  await expect(rows(page)).toHaveCount(450)
  await expect(page.getByText(/ of 450 cards/)).toHaveCount(0)
  // A change (suspend a card) reads the loaded rows again: none go away.
  await rows(page).last().getByRole('checkbox').check()
  await page.getByRole('button', { name: 'Suspend' }).click()
  await expect(rows(page).last()).toContainText('suspended')
  await expect(rows(page)).toHaveCount(450)
})
