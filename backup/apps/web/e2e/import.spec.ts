// Import (DECK_DESIGN §11): folder and ZIP packages from the pickers and by
// drag and drop, validation errors, and re-import with per-field merge,
// conflicts, missing notes and note type changes.

import { closeSync, ftruncateSync, mkdirSync, openSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { type Page, expect, test } from '@playwright/test'
import { account, deckCounts, device, expectSynced, front, importFolder, manifest, signIn, writeDeck, zipFolder } from './helpers'

/** Drops files or folders on the import drop zone, as the OS does
 *  (CDP drag events carry real paths, so folders arrive as entries). */
async function drop(page: Page, paths: string[]) {
  await page.goto('/import')
  const box = (await page.locator('.drop').boundingBox())!
  const cdp = await page.context().newCDPSession(page)
  const at = { x: box.x + box.width / 2, y: box.y + box.height / 2, data: { items: [], files: paths, dragOperationsMask: 1 } }
  for (const type of ['dragEnter', 'dragOver', 'drop'] as const) await cdp.send('Input.dispatchDragEvent', { type, ...at })
}

const summary = (page: Page) => page.locator('.sum .stat__value')
/** The conflict row of the deck's own fields in the import preview. */
const deckRow = (page: Page) => page.locator('.list__item').filter({ has: page.locator('.list__title', { hasText: /^Deck$/ }) })

test('a folder from the picker: preview, then the deck with its cards', async ({ browser }) => {
  const dir = writeDeck({
    'deck.yaml': manifest('e2e/picker', 'Picked'),
    'notes/b.yaml': 'notes:\n  - {id: two, type: prompt_response, prompt: Second file, answer: B}\n',
    'notes/a.yaml': 'notes:\n  - {id: one, type: prompt_response, prompt: First file, answer: A, reverse: A?}\n',
    '.hidden/notes.yaml': 'not: a package file',
  })
  const { page } = await device(browser)
  await page.goto('/import')
  await page.locator('input[webkitdirectory]').setInputFiles(dir)
  await expect(page.getByRole('heading', { name: 'Picked' })).toBeVisible()
  await expect(page.getByText('A new deck.')).toBeVisible()
  await expect(summary(page)).toHaveText(['2', '0', '0', '0'])
  await expect(page.getByText(/^3 new cards · 0 kept/)).toBeVisible()
  // Nothing is written before the learner confirms.
  await page.getByRole('link', { name: 'Decks' }).click()
  await expect(page.getByText('No decks yet.')).toBeVisible()

  await importFolder(page, dir)
  await expect(page.getByText('2 notes added, 0 updated.')).toBeVisible()
  await page.getByRole('button', { name: 'Study' }).click()
  // Load order: files in path order, so notes/a.yaml first.
  await expect(front(page)).toHaveText('First file')
  await page.goto('/')
  expect(await deckCounts(page, 'Picked')).toEqual([3, 0, 0])
})

test('a dropped folder with more than 100 files in one directory, and a dropped ZIP', async ({ browser }) => {
  // readEntries returns about 100 entries per call: every file must arrive.
  const files: Record<string, string> = { 'deck.yaml': manifest('e2e/many', 'Many files') }
  for (let i = 0; i < 130; i++) files[`notes/n${String(i).padStart(3, '0')}.yaml`] = `notes:\n  - {id: n${i}, type: prompt_response, prompt: Q${i}, answer: A${i}}\n`
  // The dropped folder holds the package one level down, next to a stray file.
  const dir = writeDeck({ ...Object.fromEntries(Object.entries(files).map(([p, b]) => [`pkg/${p}`, b])), 'README.txt': 'stray' })
  const { page } = await device(browser)
  await drop(page, [dir])
  await expect(page.getByRole('heading', { name: 'Many files' })).toBeVisible()
  await expect(summary(page).first()).toHaveText('130')
  await page.getByRole('button', { name: 'Import deck' }).click()
  await expect(page.getByText('130 notes added, 0 updated.')).toBeVisible()

  const zip = zipFolder(writeDeck({ 'deck.yaml': manifest('e2e/dropzip', 'Dropped ZIP'), 'notes/a.yaml': 'notes:\n  - {id: a, type: prompt_response, prompt: P, answer: A}\n' }))
  await drop(page, [zip])
  await expect(page.getByRole('heading', { name: 'Dropped ZIP' })).toBeVisible()
})

test('an invalid package lists every problem with its place and fix, and imports nothing', async ({ browser }) => {
  const dir = writeDeck({
    'deck.yaml': manifest('e2e/bad', 'Bad'),
    'notes/a.yaml': `notes:
  - {id: ok, type: prompt_response, prompt: Fine, answer: Fine}
  - {id: styled, type: prompt_response, prompt: '<span class="x">Hi</span>', answer: A}
  - {id: tagged, type: prompt_response, prompt: P, answer: A, tags: ["jlpt/"]}
`,
  })
  const { page } = await device(browser)
  await page.goto('/import')
  await page.locator('input[webkitdirectory]').setInputFiles(dir)
  const alert = page.getByRole('alert')
  await expect(alert).toContainText('The package has 2 problems. Nothing was imported.')
  await expect(alert.locator('li')).toHaveCount(2)
  await expect(alert.locator('li', { hasText: 'styled' })).toContainText('notes/a.yaml')
  await expect(alert.locator('li', { hasText: 'styled' })).toContainText('prompt')
  // The fix: the element without the class attribute.
  await expect(alert.locator('li', { hasText: 'styled' }).locator('.c-good')).toHaveText('<span>')
  await expect(alert.locator('li', { hasText: 'tagged' })).toContainText('tags')
  await page.goto('/')
  await expect(page.getByText('No decks yet.')).toBeVisible()
})

test('re-import: package edits apply, learner edits stay, conflicts and missing notes ask', async ({ browser }) => {
  const v1 = writeDeck({
    'deck.yaml': manifest('e2e/update', 'Updated deck'),
    'notes/a.yaml': `notes:
  - {id: pkg-only, type: prompt_response, prompt: Capital of France?, answer: Paris}
  - {id: both, type: prompt_response, prompt: Capital of Japan?, answer: Tokyo}
  - {id: mine, type: prompt_response, prompt: Capital of Italy?, answer: Rome}
  - {id: gone, type: prompt_response, prompt: Capital of Spain?, answer: Madrid}
  - {id: gone2, type: prompt_response, prompt: Capital of Peru?, answer: Lima}
`,
  })
  const { page } = await device(browser)
  await importFolder(page, v1)

  // The learner edits two answers.
  for (const [id, text] of [['both', 'Tōkyō (東京)'], ['mine', 'Roma']]) {
    await page.goto(`/edit/${encodeURIComponent(`e2e/update:${id}`)}`)
    await page.getByLabel('Answer', { exact: true }).fill(text)
    await page.getByRole('button', { name: 'Save' }).click()
    await expect(page.getByRole('status')).toHaveText('Saved.')
  }

  const v2 = writeDeck({
    'deck.yaml': manifest('e2e/update', 'Updated deck'),
    'notes/a.yaml': `notes:
  - {id: pkg-only, type: prompt_response, prompt: Capital of France?, answer: Paris (FR)}
  - {id: both, type: prompt_response, prompt: Capital of Japan?, answer: Tokyo (JP)}
  - {id: mine, type: prompt_response, prompt: Capital of Italy?, answer: Rome}
  - {id: new, type: prompt_response, prompt: Capital of Chile?, answer: Santiago}
`,
  })
  await page.goto('/import')
  await page.locator('input[webkitdirectory]').setInputFiles(v2)
  await expect(page.getByText('You already have this deck.')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Update this deck' })).toHaveAttribute('aria-pressed', 'true')
  // Updated counts what the import changes: the conflict keeps the learner's
  // version by default, and the learner-only edit is no package change.
  await expect(summary(page)).toHaveText(['1', '1', '1', '2'])
  // The conflict defaults to the learner's version.
  const conflict = page.locator('.list__item', { hasText: 'both' })
  await expect(conflict.getByRole('button', { name: /Your version/ })).toHaveAttribute('aria-pressed', 'true')
  await expect(conflict.getByRole('button', { name: /Package version/ })).toContainText('Tokyo (JP)')
  // And what the last import had, so each side's change shows.
  await expect(conflict).toContainText('Last import: Tokyo')
  // Missing notes default to Keep; remove one of them.
  const gone = page.getByRole('group', { name: 'Note gone', exact: true })
  await expect(gone.getByRole('button', { name: 'Keep' })).toHaveAttribute('aria-pressed', 'true')
  await gone.getByRole('button', { name: 'Remove' }).click()
  await expect(gone.getByRole('button', { name: 'Remove' })).toHaveAttribute('aria-pressed', 'true')
  await expect(page.getByText(/1 deleted/)).toBeVisible() // never answered: deleted, not archived
  await page.getByRole('button', { name: 'Update deck' }).click()
  await expect(page.getByText('1 note added, 1 updated.')).toBeVisible()

  await page.goto('/browse')
  await expect(page.getByRole('row')).toHaveCount(1 + 5)
  for (const [q, a] of [['France', 'Paris (FR)'], ['Japan', 'Tōkyō (東京)'], ['Italy', 'Roma']]) {
    await page.getByRole('row', { name: new RegExp(`Capital of ${q}`) }).click()
    await expect(page.getByLabel('Answer', { exact: true })).toHaveValue(a)
    await page.goBack()
  }
  await expect(page.getByRole('row', { name: /Spain/ })).toHaveCount(0)
  await expect(page.getByRole('row', { name: /Peru/ })).toHaveCount(1)

  // Keep is remembered: the next import does not ask again.
  await page.goto('/import')
  await page.locator('input[webkitdirectory]').setInputFiles(v2)
  await expect(page.locator('.list__item', { hasText: 'gone2' })).toContainText('Kept earlier')
})

test('re-import: one choice for all conflicts of a note; a new note type keeps history where you map it', async ({ browser }) => {
  const v1 = writeDeck({
    'deck.yaml': manifest('e2e/retype', 'Retyped deck'),
    'notes/a.yaml': `notes:
  - {id: tc, type: prompt_response, prompt: Water boils at, answer: 100 °C, reverse: The boiling point of water}
  - {id: two, type: prompt_response, prompt: P1, answer: A1}
`,
  })
  const { page } = await device(browser)
  await importFolder(page, v1)
  // The forward card of tc gets one answer.
  await page.goto('/study')
  await expect(front(page)).toHaveText('Water boils at')
  await page.keyboard.press('Space')
  await page.keyboard.press('3')
  await expect(front(page)).not.toHaveText('Water boils at')
  await page.goto(`/edit/${encodeURIComponent('e2e/retype:two')}`)
  await page.getByLabel('Prompt', { exact: true }).fill('P mine')
  await page.getByLabel('Answer', { exact: true }).fill('A mine')
  await page.getByRole('button', { name: 'Save' }).click()
  await expect(page.getByRole('status')).toHaveText('Saved.')

  const v2 = writeDeck({
    'deck.yaml': manifest('e2e/retype', 'Retyped deck'),
    'notes/a.yaml': `notes:
  - {id: tc, type: cloze, text: 'Water boils at <span data-cloze="c1">100 °C</span>.'}
  - {id: two, type: prompt_response, prompt: P pkg, answer: A pkg}
`,
  })
  await page.goto('/import')
  await page.locator('input[webkitdirectory]').setInputFiles(v2)
  // Both conflicts of the note take the package version at once.
  const two = page.locator('.list__item', { hasText: 'two' })
  await expect(two.getByRole('button', { name: /Your version/ })).toHaveCount(2)
  await page.getByRole('group', { name: 'Every conflict of two' }).getByRole('button', { name: 'All package' }).click()
  await expect(two.getByRole('button', { name: /Package version/ }).first()).toHaveAttribute('aria-pressed', 'true')
  await expect(two.getByRole('button', { name: /Package version/ }).last()).toHaveAttribute('aria-pressed', 'true')
  // The answered forward card moves to the cloze; no variant ID matches, so
  // nothing is mapped until the learner says so.
  const forward = page.getByLabel('Forward card becomes')
  await expect(forward).toHaveValue('')
  await forward.selectOption({ label: 'Cloze c1' })
  await expect(forward).toHaveValue('c1')
  await expect(page.getByLabel('Reverse card becomes').locator('option', { hasText: 'Cloze c1' })).toHaveJSProperty('disabled', true)
  await page.getByRole('button', { name: 'Update deck' }).click()
  await expect(page.getByText(/^Imported /)).toBeVisible()

  await page.goto('/browse')
  await expect(page.getByRole('row', { name: /Water boils at/ }).locator('td').last()).toHaveText('1')
  await page.goto(`/edit/${encodeURIComponent('e2e/retype:two')}`)
  await expect(page.getByLabel('Prompt', { exact: true })).toHaveValue('P pkg')
  await expect(page.getByLabel('Answer', { exact: true })).toHaveValue('A pkg')
})

test('re-import: a deck field you and the package both changed is a conflict, with the last import shown', async ({ browser }) => {
  const deck = (description: string) => writeDeck({
    'deck.yaml': `${manifest('e2e/deck-fields', 'Deck fields')}description: ${description}\n`,
    'notes/a.yaml': 'notes:\n  - {id: n, type: prompt_response, prompt: Q, answer: A}\n',
  })
  const { page } = await device(browser)
  await signIn(page, account('deck-fields'))
  await importFolder(page, deck('First description'))
  await expectSynced(page)
  // The learner changes the description elsewhere (the API, as MCP or the
  // CLI does); it syncs here.
  const status = await page.evaluate(async () => {
    const token = JSON.parse(localStorage.getItem('inza.session')!).accessToken
    const r = await fetch('/v1/api/tools/edit_deck', {
      method: 'POST',
      headers: { Authorization: `Bearer ${token}`, 'content-type': 'application/json' },
      body: JSON.stringify({ deck: 'e2e/deck-fields', description: 'My description', idempotency_key: 'deck-fields-1' }),
    })
    return r.status
  })
  expect(status).toBe(200)
  await expect(async () => {
    await page.goto('/import')
    await page.locator('input[webkitdirectory]').setInputFiles(deck('Package description'))
    await expect(deckRow(page)).toBeVisible({ timeout: 2_000 })
  }).toPass({ timeout: 30_000 })
  const row = deckRow(page)
  await expect(row).toContainText('description')
  await expect(row).toContainText('Last import: First description')
  await expect(row.getByRole('button', { name: /Your version/ })).toContainText('My description')
  await expect(row.getByRole('button', { name: /Your version/ })).toHaveAttribute('aria-pressed', 'true')
  await expect(summary(page)).toHaveText(['0', '0', '1', '0'])
  await row.getByRole('button', { name: /Package version/ }).click()
  await expect(row.getByRole('button', { name: /Package version/ })).toHaveAttribute('aria-pressed', 'true')
  await page.getByRole('button', { name: 'Update deck' }).click()
  await expect(page.getByText(/^Imported /)).toBeVisible()
})

test('a note you deleted comes back only when you restore it, and the choice can be taken back', async ({ browser }) => {
  const dir = writeDeck({
    'deck.yaml': manifest('e2e/restore', 'Restore deck'),
    'notes/a.yaml': `notes:
  - {id: kept, type: prompt_response, prompt: Kept prompt, answer: Kept}
  - {id: gone, type: prompt_response, prompt: Deleted prompt, answer: Deleted}
`,
  })
  const { page } = await device(browser)
  await importFolder(page, dir)
  await page.goto(`/edit/${encodeURIComponent('e2e/restore:gone')}`)
  await page.getByRole('button', { name: 'Delete note' }).click()
  await page.getByRole('button', { name: 'Delete this note?' }).click()
  await expect(page).not.toHaveURL(/\/edit\//)
  await page.goto('/')
  expect(await deckCounts(page, 'Restore deck')).toEqual([1, 0, 0])

  await page.goto('/import')
  await page.locator('input[webkitdirectory]').setInputFiles(dir)
  const row = page.getByRole('group', { name: 'Deleted note gone', exact: true })
  const cards = page.getByText(/^\d+ new cards? · \d+ kept/)
  await expect(row.getByRole('button', { name: 'Skip' })).toHaveAttribute('aria-pressed', 'true')
  await expect(cards).toHaveText('0 new cards · 1 kept · 1 note unchanged')
  // Restore: the row stays, with Restore chosen, and the note's card comes back.
  await row.getByRole('button', { name: 'Restore' }).click()
  await expect(row.getByRole('button', { name: 'Restore' })).toHaveAttribute('aria-pressed', 'true')
  await expect(cards).toHaveText('0 new cards · 1 kept · 1 restored · 1 note unchanged')
  // Taken back: as before.
  await row.getByRole('button', { name: 'Skip' }).click()
  await expect(row.getByRole('button', { name: 'Skip' })).toHaveAttribute('aria-pressed', 'true')
  await expect(cards).toHaveText('0 new cards · 1 kept · 1 note unchanged')
  await row.getByRole('button', { name: 'Restore' }).click()
  await expect(cards).toHaveText('0 new cards · 1 kept · 1 restored · 1 note unchanged')
  await page.getByRole('button', { name: 'Update deck' }).click()
  await expect(page.getByText(/^Imported /)).toBeVisible()
  await page.goto('/')
  expect(await deckCounts(page, 'Restore deck')).toEqual([2, 0, 0])
})

test('a package with no note file says what is missing and how to fix it', async ({ browser }) => {
  const dir = writeDeck({ 'deck.yaml': manifest('e2e/no-notes', 'No notes') })
  const { page } = await device(browser)
  await page.goto('/import')
  await page.locator('input[webkitdirectory]').setInputFiles(dir)
  const alert = page.getByRole('alert')
  await expect(alert).toContainText('The package has 1 problem. Nothing was imported.')
  const problem = alert.locator('li')
  await expect(problem).toHaveCount(1)
  // The location is the folder: there is no note file to name.
  await expect(problem.locator('.mono').first()).toHaveText('notes/')
  await expect(problem).toContainText('The package has no note file.')
  await expect(problem.locator('.c-good')).toHaveText('notes: []')
})

/** A file of `bytes` zero bytes that takes no disk space (sparse). */
function sparse(path: string, bytes: number) {
  mkdirSync(dirname(path), { recursive: true })
  const fd = openSync(path, 'w')
  ftruncateSync(fd, bytes)
  closeSync(fd)
}

test('a package over the size limits is refused before it is read, with the file named', async ({ browser }) => {
  // A file over 100 MiB, the largest media file sync accepts (SYNC §10).
  const dir = writeDeck({
    'deck.yaml': manifest('e2e/huge', 'Huge media'),
    'notes/a.yaml': `notes:
  - id: talk
    type: prompt_response
    prompt:
      - html: Listen
        media: [{kind: audio, src: assets/audio/talk.mp3}]
    answer: A long talk
`,
  })
  sparse(join(dir, 'assets/audio/talk.mp3'), 100 * 2 ** 20 + 1)
  const { page } = await device(browser)
  await page.goto('/import')
  await page.locator('input[webkitdirectory]').setInputFiles(dir)
  const alert = page.getByRole('alert')
  await expect(alert).toContainText('The package has 1 problem. Nothing was imported.', { timeout: 30_000 })
  await expect(alert.locator('li')).toContainText('`assets/audio/talk.mp3` is larger than 100 MiB.')
  // A ZIP over the 1 GiB a package may unpack to.
  const zip = join(dirname(dir), 'huge.zip')
  sparse(zip, 2 ** 30 + 1)
  await page.locator('input[type=file]:not([webkitdirectory])').setInputFiles(zip)
  await expect(alert.locator('li')).toContainText('`huge.zip` is larger than 1024 MiB.', { timeout: 30_000 })
  await page.goto('/')
  await expect(page.getByText('No decks yet.')).toBeVisible()
})
