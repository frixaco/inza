// The note editor (edit.$key.tsx): edits change what study shows, the
// validator explains rejected HTML, card changes follow the identity rules
// (DECK_DESIGN §10, §11), clozes and colors need no markup, and archive
// keeps a note out of study.

import { type Page, expect, test } from '@playwright/test'
import { deckCounts, device, front, importFolder, manifest, writeDeck } from './helpers'

const DECK = writeDeck({
  'deck.yaml': manifest('e2e/edit', 'Editor deck'),
  'notes/a.yaml': `notes:
  - {id: word, type: prompt_response, prompt: 猫, answer: cat}
  - {id: rust, type: cloze, text: 'Rust has <span data-cloze="c1">one owner</span> per value.'}
`,
})

const open = (page: Page, id: string) => page.goto(`/edit/${encodeURIComponent(`e2e/edit:${id}`)}`)
const field = (page: Page, label: string) => page.getByRole('textbox', { name: label, exact: true })

async function save(page: Page, expected: string | RegExp) {
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('status')).toHaveText(expected)
}

test('an edit shows in study; rejected HTML explains the fix and saves nothing', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, DECK)
  await open(page, 'word')
  await expect(page.getByRole('button', { name: 'Save' })).toBeDisabled()
  await field(page, 'Answer').fill('<b>cat</b>, kitty')
  // Color without markup (DECK_DESIGN §11): select a word, pick a color.
  await field(page, 'Answer').evaluate((el: HTMLTextAreaElement) => el.setSelectionRange(el.value.indexOf('kitty'), el.value.length))
  await page.getByRole('combobox', { name: 'Color for Answer' }).selectOption('blue')
  await expect(field(page, 'Answer')).toHaveValue('<b>cat</b>, <span style="color: blue">kitty</span>')
  await expect(page.getByText('Not saved')).toBeVisible()
  await save(page, 'Saved.')
  await expect(page.getByRole('button', { name: 'Save' })).toBeDisabled()

  await field(page, 'Prompt').fill('<span class="big">猫</span>')
  await page.keyboard.press(process.platform === 'darwin' ? 'Meta+Enter' : 'Control+Enter')
  const alert = page.getByRole('alert')
  await expect(alert).toContainText('prompt')
  await expect(alert.locator('.c-good')).toContainText('<span>')

  // Leaving with unsaved changes asks first.
  page.once('dialog', (d) => d.dismiss())
  await page.getByRole('link', { name: 'Decks' }).click()
  await expect(page.getByRole('heading', { name: 'Edit note' })).toBeVisible()
  page.once('dialog', (d) => d.accept())
  await page.getByRole('link', { name: 'Decks' }).click()
  await expect(page.getByRole('heading', { name: 'Decks' })).toBeVisible()

  await page.getByRole('link', { name: /^Study Editor deck/ }).click()
  await expect(front(page)).toHaveText('猫')
  await page.keyboard.press('Space')
  await expect(page.locator('.card .cf-back strong')).toHaveText('cat')
  await expect(page.locator('.card .cf-back')).toHaveText('cat, kitty')
  await expect(page.locator('.card .cf-back .cc-blue')).toHaveText('kitty')
})

test('make cloze adds a card; a reverse adds one; removing an answered card archives it', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, DECK)
  await page.goto('/')
  expect(await deckCounts(page, 'Editor deck')).toEqual([2, 0, 0])

  await open(page, 'rust')
  const text = field(page, 'Text')
  // Select "per value" and make it a cloze: the next ID is c2.
  await text.evaluate((el: HTMLTextAreaElement) => {
    const at = el.value.indexOf('per value')
    el.focus()
    el.setSelectionRange(at, at + 'per value'.length)
  })
  await page.getByRole('button', { name: 'Make cloze' }).click()
  await expect(text).toHaveValue('Rust has <span data-cloze="c1">one owner</span> <span data-cloze="c2">per value</span>.')
  await save(page, 'Saved: 1 new card.')
  await expect(page.getByRole('switch', { name: 'Cloze c2' })).toBeVisible()

  // Answer the forward card, then add and remove a reverse.
  await open(page, 'word')
  await field(page, 'Reverse card').fill('cat (in Japanese)')
  await save(page, 'Saved: 1 new card.')
  await expect(page.getByRole('switch', { name: 'Reverse card' })).toBeVisible()
  // Answer all four cards (Easy).
  await page.goto('/study')
  for (let i = 0; i < 4; i++) {
    await expect(page.locator('.card')).toHaveAttribute('aria-label', 'Flashcard, front')
    await page.keyboard.press('Space')
    await expect(page.locator('.card')).toHaveAttribute('aria-label', 'Flashcard, answer shown')
    await page.keyboard.press('4')
  }
  await expect(page.getByText('Done for now.')).toBeVisible()

  await open(page, 'word')
  await field(page, 'Prompt').fill('犬')
  await field(page, 'Answer').fill('dog')
  await field(page, 'Reverse card').fill('')
  // The answered reverse card goes to the archive with its history; the
  // forward card keeps its history: an edit never changes identity.
  await save(page, 'Saved: 1 archived with their history.')
  await expect(page.getByRole('switch', { name: 'Reverse card' })).toHaveCount(0)
  await page.goto('/browse')
  await expect(page.getByRole('row', { name: /犬/ })).toHaveCount(1)
  await expect(page.getByRole('row', { name: /犬/ }).locator('td').last()).toHaveText('1')
  await page.goto('/stats')
  await expect(page.getByText('1 archived cards keep their history and are not studied.')).toBeVisible()
})

test('suspend a card from its note; archive and restore the note', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, DECK)
  await open(page, 'word')
  const sw = page.getByRole('switch', { name: 'Forward card' })
  await expect(sw).toHaveAttribute('aria-checked', 'true')
  await sw.click()
  await expect(sw).toHaveAttribute('aria-checked', 'false')
  await page.goto('/')
  expect(await deckCounts(page, 'Editor deck')).toEqual([1, 0, 0])
  await page.goto('/browse')
  await page.getByRole('tab', { name: /Suspended/ }).click()
  await expect(page.getByRole('row', { name: /猫/ })).toContainText('suspended')

  await open(page, 'rust')
  await page.getByRole('button', { name: 'Archive note' }).click()
  await expect(page.getByText('This note is in the archive.')).toBeVisible()
  await expect(field(page, 'Text')).toHaveAttribute('readonly', '')
  // Read-only: the empty optional fields are not shown.
  await expect(field(page, 'Extra')).toHaveCount(0)
  await expect(field(page, 'Personal notes')).toHaveCount(0)
  await expect(field(page, 'Tags')).toHaveCount(0)
  await expect(page.getByText('Optional', { exact: true })).toHaveCount(0)
  await page.goto('/')
  expect(await deckCounts(page, 'Editor deck')).toEqual([0, 0, 0])
  await open(page, 'rust')
  await page.getByRole('button', { name: 'Restore note' }).click()
  await expect(page.getByRole('button', { name: 'Archive note' })).toBeVisible()
  await expect(field(page, 'Extra')).toBeEditable()
  await page.goto('/')
  expect(await deckCounts(page, 'Editor deck')).toEqual([1, 0, 0])
})
