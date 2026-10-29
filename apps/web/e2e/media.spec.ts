// Media (SYNC §10): content-addressed blobs. The importing device uploads
// them to the object store; another device downloads them and shows the
// real bytes. Occlusion masks cover the image (DECK_DESIGN §8).

import { type Page, expect, test } from '@playwright/test'
import { account, device, expectSynced, front, importFolder, manifest, png, signIn, wav, writeDeck } from './helpers'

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

/** The decoded size of the card image, once its bytes are shown. */
async function imageSize(page: Page, alt: string) {
  const img = page.getByRole('img', { name: alt })
  await expect(img).toHaveJSProperty('complete', true)
  return img.evaluate((el: HTMLImageElement) => [el.naturalWidth, el.naturalHeight, el.src.startsWith('blob:')])
}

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
