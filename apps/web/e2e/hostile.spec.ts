// Hostile content (pass 10): a deck package is untrusted input. Its media
// and HTML must not run script in the app's origin, where the sign-in
// tokens are, and a card the core accepts must not hang the tab.

import { expect, test } from '@playwright/test'
import { device, front, importFolder, manifest, writeDeck } from './helpers'

test('an SVG image with a script cannot run it in the app origin, also when opened on its own', async ({ browser }) => {
  // The script names the origin it runs in; in the app's origin it could
  // read the session tokens from localStorage.
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"><script>try{document.title='origin:'+localStorage.length}catch(e){document.title='no storage'}</script><rect width="40" height="30" fill="red"/></svg>`
  const { ctx, page } = await device(browser)
  await importFolder(page, writeDeck({
    'deck.yaml': manifest('e2e/svg', 'SVG deck'),
    'notes/a.yaml': `notes:
  - id: svg
    type: prompt_response
    prompt:
      - html: Which shape?
        media:
          - {kind: image, src: assets/images/evil.svg, alt: A red box}
    answer: A box
`,
    'assets/images/evil.svg': svg,
  }))
  await page.goto('/study')
  await expect(front(page)).toContainText('Which shape?')
  const img = page.getByRole('img', { name: 'A red box' })
  await expect(img).toHaveJSProperty('complete', true)
  expect(await img.evaluate((el: HTMLImageElement) => [el.naturalWidth, el.naturalHeight])).toEqual([40, 30])
  // "Open image in new tab".
  const src = await img.getAttribute('src')
  const tab = await ctx.newPage()
  await tab.goto(src!).catch(() => {})
  await tab.waitForTimeout(500)
  expect(await tab.title().catch(() => '')).not.toMatch(/^origin:/)
})
