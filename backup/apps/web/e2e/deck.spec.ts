// Deck options and export (deck.$id.tsx): presets shared between decks,
// separate options for one deck, limits that the queue follows, and an
// export that imports again with every ID.

import { readFileSync } from 'node:fs'
import { expect, test } from '@playwright/test'
import { deckCounts, device, front, importFolder, manifest, writeDeck } from './helpers'

const notes = (prefix: string, n: number) =>
  `notes:\n${Array.from({ length: n }, (_, i) => `  - {id: ${prefix}${i}, type: prompt_response, prompt: ${prefix} question ${i}, answer: ${prefix} answer ${i}}`).join('\n')}\n`

const ALPHA = writeDeck({ 'deck.yaml': manifest('e2e/alpha', 'Alpha'), 'notes/a.yaml': notes('a', 5) })
const BETA = writeDeck({ 'deck.yaml': manifest('e2e/beta', 'Beta'), 'notes/b.yaml': notes('b', 5) })

test('separate options for one deck: its limit changes, the other deck keeps the shared one', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, ALPHA)
  await importFolder(page, BETA)
  await page.goto('/')
  await page.getByRole('link', { name: 'Alpha options' }).click()
  await expect(page.getByText('Changes apply to every deck that uses this preset.')).toBeVisible()
  await expect(page.getByText(/shared with Beta/)).toBeVisible()

  await page.getByRole('button', { name: 'Separate options for this deck' }).click()
  await expect(page.getByText('Changes apply to every deck that uses this preset.')).toHaveCount(0)
  await expect(page.getByText('Preset “Alpha”')).toBeVisible()
  await expect(page.locator('.error-text')).toHaveCount(0)

  await page.getByLabel('New cards per day').fill('2')
  await page.getByLabel('New cards per day').press('Enter')
  await page.getByRole('button', { name: 'Save options' }).click()
  await expect(page.getByText('Saved', { exact: true })).toBeVisible()

  await page.goto('/')
  expect(await deckCounts(page, 'Alpha')).toEqual([2, 0, 0])
  expect(await deckCounts(page, 'Beta')).toEqual([5, 0, 0])
  // Reopened, the deck keeps its own preset and value.
  await page.getByRole('link', { name: 'Alpha options' }).click()
  await expect(page.getByLabel('New cards per day')).toHaveValue('2')
  await expect(page.getByText('Changes apply to every deck that uses this preset.')).toHaveCount(0)
})

test('a shared preset changes every deck that uses it', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, ALPHA)
  await importFolder(page, BETA)
  await page.goto('/')
  await page.getByRole('link', { name: 'Beta options' }).click()
  await expect(page.getByRole('button', { name: 'Save options' })).toBeDisabled()
  await page.getByLabel('New cards per day').fill('3')
  await page.getByLabel('New cards per day').blur()
  // A change is marked (design system B.7), and leaving asks first.
  await expect(page.getByText('Unsaved')).toBeVisible()
  page.once('dialog', (d) => d.dismiss())
  await page.getByRole('link', { name: 'Decks' }).click()
  await expect(page.getByLabel('New cards per day')).toHaveValue('3')
  await page.getByRole('button', { name: 'Save options' }).click()
  await expect(page.getByText('Saved', { exact: true })).toBeVisible()
  await expect(page.getByText('Unsaved')).toHaveCount(0)
  await page.goto('/')
  expect(await deckCounts(page, 'Alpha')).toEqual([3, 0, 0])
  expect(await deckCounts(page, 'Beta')).toEqual([3, 0, 0])
})

test('export writes a package that imports on another device with the same notes', async ({ browser }) => {
  const a = await device(browser)
  await importFolder(a.page, ALPHA)
  await a.page.goto('/')
  await a.page.getByRole('link', { name: 'Alpha options' }).click()
  const download = a.page.waitForEvent('download')
  await a.page.getByRole('button', { name: 'Export ZIP' }).click()
  const file = await (await download).path()
  expect((await download).suggestedFilename()).toBe('e2e-alpha.zip')

  const b = await device(browser)
  await b.page.goto('/import')
  await b.page.locator('input[type=file]:not([webkitdirectory])').setInputFiles({ name: 'alpha.zip', mimeType: 'application/zip', buffer: readFileSync(file) })
  await expect(b.page.getByRole('heading', { name: 'Alpha' })).toBeVisible()
  await expect(b.page.locator('.sum .stat__value').first()).toHaveText('5')
  await b.page.getByRole('button', { name: 'Import deck' }).click()
  await b.page.getByRole('button', { name: 'Study' }).click()
  await expect(front(b.page)).toHaveText('a question 0')
  // The same deck ID: importing the original package again updates it.
  await b.page.goto('/import')
  await b.page.locator('input[webkitdirectory]').setInputFiles(ALPHA)
  await expect(b.page.getByText('You already have this deck.')).toBeVisible()
  await expect(b.page.getByText(/5 notes unchanged/)).toBeVisible()
})
