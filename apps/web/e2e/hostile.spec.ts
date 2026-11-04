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

test('the page refuses script that is not one of its own files (Content Security Policy)', async ({ browser }) => {
  const { page } = await device(browser)
  const ran = await page.evaluate(() => {
    const s = document.createElement('script')
    s.textContent = 'window.__injected = 1'
    document.body.append(s)
    const img = document.createElement('img')
    img.setAttribute('onerror', 'window.__handler = 1')
    img.src = 'data:,x'
    document.body.append(img)
    return new Promise((ok) => setTimeout(() => ok([(window as any).__injected ?? null, (window as any).__handler ?? null]), 300))
  })
  expect(ran).toEqual([null, null])
  // The app itself still works under the policy: the core (WASM) runs.
  await page.goto('/settings')
  await expect(page.getByLabel('Account name')).toBeVisible()
})

test('the command palette keeps focus while open; Tab does not move behind it, and Escape closes it', async ({ browser }) => {
  const { page } = await device(browser)
  await page.keyboard.press('ControlOrMeta+k')
  const dialog = page.getByRole('dialog', { name: 'Command palette' })
  await expect(dialog).toBeVisible()
  for (const key of ['Tab', 'Shift+Tab', 'Tab']) {
    await page.keyboard.press(key)
    expect(await page.evaluate(() => !!document.activeElement?.closest('.palette')), `focus after ${key}`).toBe(true)
  }
  await page.keyboard.press('Escape')
  await expect(dialog).toBeHidden()
})

test('a table whose cells span a huge grid shows its cells quickly', async ({ browser }) => {
  test.setTimeout(180_000)
  // 12 000 cells of colspan 1000 (the HTML maximum): a grid of 12 million
  // columns in a note of about 300 KB, which the core accepts.
  const cells = '<td colspan="1000">x</td>'.repeat(4_000)
  const table = `<table><tr>${cells}</tr><tr>${cells}</tr><tr>${cells}</tr></table>`
  const { page } = await device(browser)
  await importFolder(page, writeDeck({
    'deck.yaml': manifest('e2e/wide', 'Wide table'),
    'notes/a.yaml': `notes:\n  - id: wide\n    type: prompt_response\n    prompt: Wide\n    answer: '${table}'\n`,
  }))
  await page.goto('/study')
  await expect(front(page)).toContainText('Wide')
  const t = Date.now()
  await page.keyboard.press('Space')
  await expect(page.locator('.card .cf-back td').first()).toBeVisible({ timeout: 120_000 })
  // The page answers again (layout is done).
  await page.evaluate(() => new Promise(requestAnimationFrame))
  const ms = Date.now() - t
  console.log(`[numbers] wide table (12 000 cells × colspan 1000): reveal ${ms} ms`)
  expect(ms).toBeLessThan(3_000)
  // The page never scrolls sideways: the table scrolls inside the card.
  expect(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)).toBeLessThanOrEqual(0)
})
