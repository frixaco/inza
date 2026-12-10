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
  const { page } = await device(browser, { slowCoreMs: 1 })
  await importFolder(page, DECK)
  await page.goto('/study')
  await expect(front(page)).toHaveText('Symbol for oxygen?')
  await page.keyboard.press('Space')
  await expect(page.locator('.card .cf-back')).toHaveText('O')
  // Each core answer takes 500 ms from now on.
  await page.evaluate(() => ((window as unknown as { slowCoreMs: number }).slowCoreMs = 500))
  // A fast learner: Easy, then Space and Easy once the answer is stored
  // (the session count moves) and the next card still loads, so the
  // answered card is still on show.
  await page.keyboard.press('4')
  await page.waitForFunction(
    () => document.querySelector('.session__count')?.textContent?.startsWith('1 ') && document.querySelector('.card .cf-back')?.textContent === 'O',
    null,
    { polling: 'raf' },
  )
  await page.keyboard.press('Space')
  await page.keyboard.press('4')
  await expect(front(page)).toHaveText('Symbol for hydrogen?')
  // The keys did not reveal the new card either.
  await expect(page.getByRole('button', { name: 'Show answer' })).toBeVisible()
  await page.evaluate(() => ((window as unknown as { slowCoreMs: number }).slowCoreMs = 0))
  await page.goto('/browse')
  await expect(page.getByRole('row', { name: /Symbol for hydrogen\?/ }).locator('td').last()).toHaveText('0')
  await expect(page.getByRole('row', { name: /Symbol for oxygen\?/ }).locator('td').last()).toHaveText('1')
})

test('a sync that ends while the answer shows does not hide it', async ({ browser }) => {
  const { page } = await device(browser, { slowCoreMs: 150 })
  // With inza.perf the page has window.__inzaCore, for the probe below.
  await page.evaluate(() => localStorage.setItem('inza.perf', '1'))
  await signIn(page, account('reveal'))
  await importFolder(page, DECK)
  await expectSynced(page)
  await page.goto('/study')
  await expect(front(page)).toHaveText('Symbol for oxygen?')
  await page.keyboard.press('Space')
  await expect(page.locator('.card .cf-back')).toHaveText('O')
  // A sync that ends while the answer is shown: the tab announces it on the
  // `inza` channel when it ends.
  await page.evaluate(() => new Promise<void>((done) => {
    const bc = new BroadcastChannel('inza')
    bc.onmessage = (e) => e.data.type === 'changed' && e.data.ops.includes('sync') && (bc.close(), done())
    window.dispatchEvent(new Event('focus'))
  }))
  // A reload of the card would then ask the core for the queue, then for
  // the front. The worker answers in order, so two calls in a row made now
  // come back after both.
  for (let i = 0; i < 2; i++) await page.evaluate(() => (window as unknown as { __inzaCore: { run(op: string): Promise<unknown> } }).__inzaCore.run('perf'))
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

test('a tab undoes only its own changes, not those of another tab', async ({ browser }) => {
  const { ctx, page: one } = await device(browser)
  await importFolder(one, DECK)
  // The second tab works through the first, which holds the database.
  const two = await ctx.newPage()
  await two.goto('/study')
  await expect(front(two)).toHaveText('Symbol for oxygen?')
  await two.keyboard.press('Space')
  await two.keyboard.press('4')
  await expect(two.getByRole('button', { name: 'Undo answer' })).toBeEnabled()
  // The first tab reloads, so the second one now holds the database. The
  // first tab's last change is older than that answer: ⌘Z there leaves
  // it.
  await one.goto('/')
  await expect.poll(() => deckCounts(one, 'Chemistry')).toEqual([3, 0, 0])
  await one.keyboard.press('ControlOrMeta+z')
  await expect(one.getByRole('status')).toHaveText('Not undone: another Inza tab changed this account after your last change here.')
  expect(await deckCounts(one, 'Chemistry')).toEqual([3, 0, 0])
  // The tab that answered takes its answer back.
  await two.keyboard.press('z')
  await expect(front(two)).toHaveText('Symbol for oxygen?')
  await expect(two.getByRole('button', { name: 'Undo answer' })).toHaveCount(0)
  await expect.poll(() => deckCounts(one, 'Chemistry')).toEqual([4, 0, 0])
})

test('cloze fronts hide only their own cloze, absent from the page; hints open on request', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, writeDeck({
    'deck.yaml': manifest('e2e/cloze', 'Cloze deck'),
    'notes/a.yaml': `notes:
  - {id: capital, type: cloze, text: '<span data-cloze="c1" title="city">Paris</span> is the capital of <span data-cloze="c2">France</span>.'}
  - {id: tisch, type: prompt_response, prompt: table, hint: Masculine, answer: der Tisch}
`,
  }))
  await page.goto('/study')
  // c1: its own cloze is the hint in brackets; the other cloze shows.
  await expect(front(page)).toHaveText('[city] is the capital of France.')
  await expect(page.getByLabel('Blank, hint: city')).toHaveText('[city]')
  // The hidden answer is not in the page at all (DECK_DESIGN §11 Rendering).
  expect(await page.locator('main').innerHTML()).not.toContain('Paris')
  await page.keyboard.press('Space')
  await expect(front(page)).toHaveText('Paris is the capital of France.')
  await page.keyboard.press('4')
  // c2: without a hint, […].
  await expect(front(page)).toHaveText('Paris is the capital of […].')
  expect(await page.locator('main').innerHTML()).not.toContain('France')
  await page.keyboard.press('Space')
  await expect(front(page)).toHaveText('Paris is the capital of France.')
  await page.keyboard.press('4')

  // A hint is collapsed until the learner opens it.
  await expect(front(page)).toContainText('table')
  const hint = page.getByText('Masculine')
  await expect(hint).toBeHidden()
  await page.getByText('Show hint').click()
  await expect(hint).toBeVisible()
  await expect(page.getByText('Hide hint')).toBeVisible()
})

test('typed answers: trimmed and NFC-equal is correct; a wrong answer shows each difference', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, writeDeck({
    'deck.yaml': manifest('e2e/typed', 'Typed deck'),
    'notes/a.yaml': `notes:
  - {id: cafe, type: prompt_response, prompt: coffee shop, answer: café, typed: café}
  - {id: haus, type: prompt_response, prompt: house, answer: das Haus, typed: das Haus}
  - {id: move, type: cloze, typed: true, text: 'Assigning a value <span data-cloze="c1">moves</span> it.'}
`,
  }))
  await page.goto('/study')
  const result = page.locator('.card .typed-result')
  // Spaces around, and é as e + a combining accent: the same answer.
  await page.getByLabel('Type the answer').fill('  cafe\u0301 ')
  await page.keyboard.press('Enter')
  await expect(result.locator('.c-good')).toHaveText('caf\u00e9')
  await expect(result).not.toContainText('Expected')
  await page.keyboard.press('4')

  await page.getByLabel('Type the answer').fill('der Haus')
  await page.keyboard.press('Enter')
  // The result first: before the reveal there is no result to be wrong.
  await expect(result).toContainText('Expected: das Haus')
  await expect(result.locator('.c-good')).toHaveCount(0)
  // The segments without the missing ones are what was typed; without the
  // extra ones, the expected answer.
  const segs = await result.locator('span > span').evaluateAll((els) => els.map((e) => [e.className, e.textContent]))
  expect(segs.filter(([c]) => c !== 'seg-missing').map(([, t]) => t).join('')).toBe('der Haus')
  expect(segs.filter(([c]) => c !== 'seg-extra').map(([, t]) => t).join('')).toBe('das Haus')
  expect(segs.some(([c]) => c === 'seg-extra') && segs.some(([c]) => c === 'seg-missing')).toBe(true)
  await page.keyboard.press('4')

  // A typed cloze: the input sits in the text, and the answer is not on the page.
  await expect(front(page)).toContainText('Assigning a value')
  expect(await page.locator('main').innerHTML()).not.toContain('moves')
  await page.getByLabel('Type the missing text').fill('moves')
  await page.keyboard.press('Enter')
  await expect(result.locator('.c-good')).toHaveText('moves')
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

test('user study settings: typed answers off, and a new-card limit across decks', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, writeDeck({
    'deck.yaml': manifest('e2e/typedoff', 'Typed off'),
    'notes/a.yaml': `notes:
  - {id: cafe, type: prompt_response, prompt: coffee shop, answer: café, typed: café}
  - {id: haus, type: prompt_response, prompt: house, answer: das Haus}
`,
  }))
  await page.goto('/settings')
  const typed = page.getByRole('switch', { name: 'Typed answers' })
  await expect(typed).toHaveAttribute('aria-checked', 'true')
  await typed.click()
  await expect(typed).toHaveAttribute('aria-checked', 'false')
  await page.getByLabel('New cards, all decks').fill('1')
  await page.getByLabel('New cards, all decks').blur()
  await page.goto('/settings')
  await expect(page.getByLabel('New cards, all decks')).toHaveValue('1')

  await page.goto('/')
  expect(await deckCounts(page, 'Typed off')).toEqual([1, 0, 0])
  await page.goto('/study')
  await expect(front(page)).toHaveText('coffee shop')
  await expect(page.getByLabel('Type the answer')).toHaveCount(0)
  await page.keyboard.press('Space')
  await expect(page.locator('.card .cf-back')).toHaveText('café')
  await expect(page.locator('.card .typed-result')).toHaveCount(0)

  // Empty: no limit.
  await page.goto('/settings')
  await page.getByLabel('New cards, all decks').fill('')
  await page.getByLabel('New cards, all decks').blur()
  await page.goto('/')
  await expect.poll(() => deckCounts(page, 'Typed off')).toEqual([2, 0, 0])
})

test('done for now: a learning card comes back by itself when it is due', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, writeDeck({
    'deck.yaml': manifest('e2e/soon', 'Soon deck'),
    'notes/a.yaml': 'notes:\n  - {id: a, type: prompt_response, prompt: Soon prompt, answer: Soon answer}\n',
  }))
  // No learn-ahead, and a first learning step of 3 s.
  await page.goto('/settings')
  await page.getByLabel('Learn ahead').fill('0')
  await page.getByLabel('Learn ahead').blur()
  await page.goto('/')
  await page.getByRole('link', { name: 'Soon deck options' }).click()
  await page.getByLabel('Learning steps', { exact: true }).fill('0.05')
  await page.getByRole('button', { name: 'Save options' }).click()
  await expect(page.getByText('Saved', { exact: true })).toBeVisible()

  await page.goto('/study')
  await expect(front(page)).toHaveText('Soon prompt')
  await page.keyboard.press('Space')
  await page.keyboard.press('1')
  await expect(page.getByText(/^1 card answered this session\. 1 learning card comes back today, the next in \ds\.$/)).toBeVisible()
  await expect(front(page)).toHaveText('Soon prompt', { timeout: 15_000 })
})
