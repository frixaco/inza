// Media (SYNC §10): content-addressed blobs. The importing device uploads
// them to the object store; another device downloads them and shows the
// real bytes. Occlusion masks cover the image (DECK_DESIGN §8).

import { expect, test } from '@playwright/test'
import { account, device, expectSynced, front, imageSize, importFolder, manifest, png, signIn, wav, writeDeck } from './helpers'

const DECK = writeDeck({
  'deck.yaml': manifest('e2e/media', 'Media deck'),
  'notes/a.yaml': `notes:
  - id: picture
    type: prompt_response
    prompt:
      - html: What colour is this?
        media:
          - {kind: image, src: assets/images/red.png, alt: A red square}
          - {kind: audio, src: assets/audio/word.wav, label: Word audio}
    answer: Red
  - id: chart
    type: occlusion
    prompt: Name the covered part.
    image: {src: assets/images/chart.png, alt: A chart}
    masks:
      - {id: left, answer: Left, shapes: [{kind: rect, x: 0, y: 0, w: 20, h: 30}]}
      - {id: right, answer: Right, shapes: [{kind: ellipse, x: 40, y: 0, w: 20, h: 30}]}
`,
  'assets/images/red.png': png(40, 30, [220, 30, 30]),
  'assets/images/chart.png': png(60, 30, [30, 30, 220]),
  'assets/audio/word.wav': wav(),
})


test('media imported on one device shows on another, with the real bytes', async ({ browser }) => {
  const name = account('media')
  const a = await device(browser)
  await signIn(a.page, name)
  await importFolder(a.page, DECK)
  await expectSynced(a.page)
  await a.page.goto('/study')
  await expect(front(a.page)).toContainText('What colour is this?')
  expect(await imageSize(a.page, 'A red square')).toEqual([40, 30, true])

  const b = await device(browser)
  await signIn(b.page, name)
  await b.page.goto('/study')
  await expect(front(b.page)).toContainText('What colour is this?')
  // Downloaded through a presigned URL from the object store and checked.
  expect(await imageSize(b.page, 'A red square')).toEqual([40, 30, true])
  const play = b.page.getByRole('button', { name: 'Word audio' })
  await expect(play).toBeVisible()
  await expect(play).toHaveAttribute('title', 'Word audio')
})

test('occlusion: all masks cover the front; the back uncovers only the active one', async ({ browser }) => {
  const { page } = await device(browser)
  await importFolder(page, DECK)
  await page.goto('/study')
  await expect(front(page)).toContainText('What colour is this?')
  await page.keyboard.press('Space')
  await expect(page.locator('.card .cf-back')).toHaveText('Red')
  await page.keyboard.press('4')
  await expect(front(page)).toContainText('Name the covered part.')
  const masks = page.locator('.occlusion svg')
  // hide: all (default): both masks covered, the active one marked.
  await expect(masks.locator('.mask-active')).toHaveCount(1)
  await expect(masks.locator('.mask-covered')).toHaveCount(1)
  await expect(masks.locator('rect.mask-active')).toHaveAttribute('width', '20')
  await page.keyboard.press('Space')
  await expect(page.locator('.card .cf-back')).toContainText('Left')
  await expect(masks.locator('.mask-active')).toHaveCount(0)
  await expect(masks.locator('ellipse.mask-covered')).toHaveCount(1)
  expect(await imageSize(page, 'A chart')).toEqual([60, 30, true])
})

test('autoplay: front audio when the card shows, the newly visible audio on the reveal; R replays; off in deck options', async ({ browser }) => {
  const ctx = await browser.newContext()
  // Records what plays: the size of each played blob tells the files apart.
  await ctx.addInitScript(() => {
    const w = window as unknown as { played: Promise<number>[] }
    w.played = []
    HTMLMediaElement.prototype.play = function (this: HTMLMediaElement) {
      w.played.push(fetch(this.src).then((r) => r.arrayBuffer()).then((b) => b.byteLength))
      setTimeout(() => this.onended?.(new Event('ended')))
      return Promise.resolve()
    }
  })
  const page = await ctx.newPage()
  const played = () => page.evaluate(() => Promise.all((window as unknown as { played: Promise<number>[] }).played))
  const WORD = wav(100).length
  const SENTENCE = wav(300).length
  const NOTE = (id: string) => `  - id: ${id}
    type: prompt_response
    prompt:
      - html: ${id}
        media: [{kind: audio, src: assets/word.wav, label: Word}]
    answer:
      - html: Answer ${id}
        media: [{kind: audio, src: assets/sentence.wav, label: Sentence}]
`
  await page.goto('/')
  await importFolder(page, writeDeck({
    'deck.yaml': manifest('e2e/autoplay', 'Autoplay deck'),
    'notes/a.yaml': `notes:\n${NOTE('first')}${NOTE('second')}`,
    'assets/word.wav': wav(100),
    'assets/sentence.wav': wav(300),
  }))
  await page.goto('/study')
  await expect(front(page)).toHaveText(/first/)
  await expect.poll(played).toEqual([WORD])
  await page.keyboard.press('Space')
  await expect.poll(played).toEqual([WORD, SENTENCE])
  await page.keyboard.press('r')
  await expect.poll(played).toEqual([WORD, SENTENCE, SENTENCE])

  // Off for this deck: nothing plays by itself, R still plays.
  await page.getByRole('link', { name: 'Decks' }).click()
  await page.getByRole('link', { name: 'Autoplay deck options' }).click()
  await page.getByRole('switch', { name: 'Autoplay audio and video' }).click()
  await page.getByRole('button', { name: 'Save options' }).click()
  await expect(page.getByText('Saved', { exact: true })).toBeVisible()
  await page.goto('/study')
  await expect(page.getByRole('button', { name: 'Word' })).toHaveAttribute('title', 'Word')
  await page.keyboard.press('Space')
  // The audio is loaded (the title has no "not downloaded"), so autoplay
  // would have started.
  await expect(page.getByRole('button', { name: 'Sentence' })).toHaveAttribute('title', 'Sentence')
  await page.keyboard.press('r')
  // The R press is the only play since the options changed.
  await expect.poll(played).toEqual([SENTENCE])
  await ctx.close()
})

test('a card whose media is not uploaded yet shows a placeholder, then the image when it arrives', async ({ browser }) => {
  const name = account('later')
  const a = await device(browser)
  // The object store refuses A's uploads for now.
  let blocked = true
  await a.ctx.route(/\/inza-e2e\/uploads\//, (r) => (blocked ? r.abort() : r.continue()))
  await signIn(a.page, name)
  await importFolder(a.page, DECK)
  await expectSynced(a.page)

  const b = await device(browser)
  await signIn(b.page, name)
  await b.page.goto('/study')
  await expect(front(b.page)).toContainText('What colour is this?')
  await expect(b.page.getByRole('img', { name: 'A red square' })).toHaveText('A red square · not downloaded')

  // A uploads on its next sync; B shows the image without a reload.
  blocked = false
  await a.page.evaluate(() => window.dispatchEvent(new Event('focus')))
  expect(await imageSize(b.page, 'A red square')).toEqual([40, 30, true])
})
