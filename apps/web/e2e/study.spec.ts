// Study and undo (DECK_DESIGN §9, §11; SYNC §7): grading moves cards
// between queues, undo takes back exactly the last answer, and the undo
// reaches other devices.

import { expect, test } from '@playwright/test'
import { account, deckCounts, device, expectSynced, front, importFolder, manifest, signIn, writeDeck } from './helpers'

const DECK = writeDeck({
  'deck.yaml': manifest('e2e/chem', 'Chemistry'),
  'notes/a.yaml': `notes:
  - {id: oxygen, type: prompt_response, prompt: Symbol for oxygen?, answer: O}
  - {id: hydrogen, type: prompt_response, prompt: Symbol for hydrogen?, answer: H}
  - {id: iron, type: prompt_response, prompt: Symbol for iron?, answer: Fe, reverse: Fe is the symbol of?}
`,
})

test('grades move cards between queues; undo restores the card and the counts', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, DECK)
  await page.goto('/')
  expect(await deckCounts(page, 'Chemistry')).toEqual([4, 0, 0])

  await page.getByRole('link', { name: 'Study Chemistry' }).click()
  // New cards follow the package order (DECK_DESIGN §9).
  await expect(front(page)).toHaveText('Symbol for oxygen?')
  await expect(page.locator('.card .cf-back')).toHaveCount(0)
  await page.keyboard.press('Space')
  await expect(page.locator('.card .cf-back')).toHaveText('O')
  // Each grade shows its next interval; Again is a learning step in minutes.
  await expect(page.getByRole('button', { name: /^Again, \d+m$/ })).toBeVisible()
  await expect(page.getByRole('button', { name: /^Easy, \d+(d|mo)$/ })).toBeVisible()

  await page.keyboard.press('1') // Again: the card stays in learning
  await expect(front(page)).toHaveText('Symbol for hydrogen?')
  await expect(page.locator('.study .counts__row > span')).toHaveText(['3', '1', '0'])
  // The card answered Again comes back, so it counts again.
  await expect(page.locator('.session__count')).toHaveText('1 / 5')

  await page.keyboard.press('Space')
  await expect(page.locator('.card .cf-back')).toHaveText('H')
  await page.keyboard.press('4') // Easy: hydrogen leaves today's queues
  await expect(front(page)).toHaveText('Symbol for iron?')
  await expect(page.locator('.study .counts__row > span')).toHaveText(['2', '1', '0'])

  // Undo takes back Easy on hydrogen, not Again on oxygen.
  await page.keyboard.press('z')
  await expect(front(page)).toHaveText('Symbol for hydrogen?')
  await expect(page.locator('.study .counts__row > span')).toHaveText(['3', '1', '0'])
  await expect(page.locator('.session__count')).toHaveText('1 / 5')
  // Undo again: oxygen is new again.
  await page.getByRole('button', { name: 'Undo' }).click()
  await expect(front(page)).toHaveText('Symbol for oxygen?')
  await expect(page.locator('.study .counts__row > span')).toHaveText(['4', '0', '0'])
  await expect(page.getByRole('button', { name: 'Undo' })).toBeDisabled()

  await page.goto('/')
  expect(await deckCounts(page, 'Chemistry')).toEqual([4, 0, 0])
})

test('a finished session says so, and no card is graded twice', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, DECK)
  await page.goto('/study')
  for (let i = 0; i < 4; i++) {
    await expect(page.locator('.card')).toHaveAttribute('aria-label', 'Flashcard, front')
    await page.keyboard.press('Space')
    await expect(page.locator('.card')).toHaveAttribute('aria-label', 'Flashcard, answer shown')
    await page.keyboard.press('4')
  }
  await expect(page.getByText('Done for now.')).toBeVisible()
  await expect(page.getByText('4 cards answered this session.')).toBeVisible()
  await page.goto('/')
  expect(await deckCounts(page, 'Chemistry')).toEqual([0, 0, 0])
  await expect(page.locator('.deck-row__sub strong')).toHaveText('4 / 4')
})

test('keys pressed while the next card loads never grade the previous card again', async ({ browser }) => {
  const { page } = await device(browser, { slowCoreMs: 150 })
  await importFolder(page, DECK)
  await page.goto('/study')
  await expect(front(page)).toHaveText('Symbol for oxygen?')
  await page.keyboard.press('Space')
  await expect(page.locator('.card .cf-back')).toHaveText('O')
  // A fast learner: Easy, then Space and Easy while the next card loads
  // (each core answer takes 150 ms here: the answer, then the next front).
  await page.keyboard.press('4')
  await page.waitForTimeout(200)
  await page.keyboard.press('Space')
  await page.waitForTimeout(400)
  await page.keyboard.press('4')
  await expect(front(page)).toHaveText('Symbol for hydrogen?')
  await page.goto('/browse')
  await expect(page.getByRole('row', { name: /Symbol for oxygen\?/ }).locator('td').last()).toHaveText('1')
})

test('the sync at page start does not hide an answer the learner revealed', async ({ browser }) => {
  const { page } = await device(browser, { slowCoreMs: 150 })
  await signIn(page, account('reveal'))
  await importFolder(page, DECK)
  await expectSynced(page)
  await page.goto('/study')
  await expect(front(page)).toHaveText('Symbol for oxygen?')
  await page.keyboard.press('Space')
  await expect(page.locator('.card .cf-back')).toHaveText('O')
  await expectSynced(page)
  await page.waitForTimeout(500)
  await expect(page.locator('.card .cf-back')).toHaveText('O')
})

test('an undone review leaves the other device too (review_undo)', async ({ browser }) => {
  const name = account('undo')
  const a = await device(browser)
  const b = await device(browser)
  await signIn(a.page, name)
  await importFolder(a.page, DECK)
  await signIn(b.page, name)
  await b.page.goto('/browse')
  await expect(b.page.getByRole('row', { name: /Symbol for oxygen\?.*new/ })).toBeVisible()

  await a.page.goto('/study')
  await expect(front(a.page)).toHaveText('Symbol for oxygen?')
  await a.page.keyboard.press('Space')
  await expect(a.page.locator('.card .cf-back')).toHaveText('O')
  await a.page.keyboard.press('3')
  await expect(front(a.page)).toHaveText('Symbol for hydrogen?')
  await expectSynced(a.page)
  await expect(b.page.getByRole('row', { name: /Symbol for oxygen\?.*learning/ })).toBeVisible()

  await a.page.keyboard.press('z')
  await expect(front(a.page)).toHaveText('Symbol for oxygen?')
  await expectSynced(a.page)
  await expect(b.page.getByRole('row', { name: /Symbol for oxygen\?.*new/ })).toBeVisible()
})

test('undo names what it takes back, in study and anywhere with ⌘Z', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, DECK)
  await page.goto('/study')
  await expect(front(page)).toHaveText('Symbol for oxygen?')
  await page.keyboard.press('Space')
  await expect(page.locator('.card .cf-back')).toHaveText('O')
  await page.keyboard.press('4')
  await expect(page.getByRole('button', { name: 'Undo answer' })).toBeEnabled()

  // An edit is the last change now: undo would take back the edit.
  await page.getByRole('link', { name: 'Edit note' }).click()
  await page.getByRole('textbox', { name: 'Answer', exact: true }).fill('H₂')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('status')).toHaveText('Saved.')
  await page.goBack()
  await expect(page.getByRole('button', { name: 'Undo edit note' })).toBeVisible()

  // ⌘Z outside study, then the palette names the answer.
  await page.getByRole('link', { name: 'Decks' }).click()
  await page.keyboard.press('ControlOrMeta+z')
  await expect(page.getByRole('status')).toHaveText('Undone: Edit note.')
  await page.keyboard.press('ControlOrMeta+k')
  await page.getByRole('combobox', { name: 'Search' }).fill('undo')
  await expect(page.getByRole('option').first()).toContainText('Undo answer')
  await page.keyboard.press('Enter')
  await expect(page.getByRole('status')).toHaveText('Undone: Answer.')
  expect(await deckCounts(page, 'Chemistry')).toEqual([4, 0, 0])
  await page.goto(`/edit/${encodeURIComponent('e2e/chem:hydrogen')}`)
  await expect(page.getByRole('textbox', { name: 'Answer', exact: true })).toHaveValue('H')
})

test('the card follows the design system (B.2): deck and note in the bar; answer, example sentence and gloss sizes', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, writeDeck({
    'deck.yaml': manifest('example/kaishi', 'Kaishi 1.5k'),
    'notes/a.yaml': `notes:
  - id: '0312'
    type: prompt_response
    language: ja
    prompt: <ruby>元気<rt>げんき</rt></ruby>
    answer:
      - {html: 'healthy, energetic', language: en}
      - html: 私はアンです。
      - {html: I am Ann., language: en}
`,
  }))
  await page.goto('/study')
  await expect(page.locator('.card__bar .legend')).toHaveText('Kaishi 1.5k · 0312')
  await page.keyboard.press('Space')
  const size = (text: string) => page.locator('.cf-back .cf-part', { hasText: text }).evaluate((el) => getComputedStyle(el).fontSize)
  expect(await size('healthy, energetic')).toBe('22px')
  expect(await size('私はアンです。')).toBe('26px')
  expect(await size('I am Ann.')).toBe('14px')
})
