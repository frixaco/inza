// Fuzz of the import path (pass 3): broken ZIPs and broken YAML through the
// ZIP picker. Every package must end in a preview or an error the learner
// can read, never a crash or a hang, and the app must keep working. Seeded:
// FUZZ_SEED and FUZZ_CASES repeat or widen a run.

import { crc32 } from 'node:zlib'
import { type Page, expect, test } from '@playwright/test'
import { device, front, importFolder, manifest, png, writeDeck, zipFolder } from './helpers'

const SEED = Number(process.env.FUZZ_SEED ?? 20261029)
const CASES = Number(process.env.FUZZ_CASES ?? 60)

/** mulberry32: a small seeded PRNG. */
function rng(seed: number) {
  let a = seed >>> 0
  const next = () => {
    a = (a + 0x6d2b79f5) >>> 0
    let t = a
    t = Math.imul(t ^ (t >>> 15), t | 1)
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61)
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296
  }
  return { next, int: (n: number) => Math.floor(next() * n), pick: <T>(xs: T[]) => xs[Math.floor(next() * xs.length)] }
}

const NOTES = `notes:
  - {id: one, type: prompt_response, prompt: 'What is <b>one</b>?', answer: One, tags: [a/b]}
  - id: two
    type: cloze
    text: 'Rust has <span data-cloze="c1" title="count">one owner</span>.'
  - id: pic
    type: prompt_response
    prompt:
      - html: Colour?
        media: [{kind: image, src: assets/red.png, alt: Red}]
    answer: Red
`

/** A ZIP of `entries` (stored), names as given, so names can be hostile. */
function zip(entries: [string, Buffer][], lie = false): Buffer {
  const local: Buffer[] = []
  const central: Buffer[] = []
  let offset = 0
  for (const [name, data] of entries) {
    const n = Buffer.from(name)
    const size = lie ? 0x7fffffff : data.length
    const h = Buffer.alloc(30)
    h.writeUInt32LE(0x04034b50, 0)
    h.writeUInt16LE(20, 4)
    h.writeUInt16LE(0x0800, 6)
    h.writeUInt32LE(crc32(data), 14)
    h.writeUInt32LE(data.length, 18)
    h.writeUInt32LE(size, 22)
    h.writeUInt16LE(n.length, 26)
    local.push(h, n, data)
    const c = Buffer.alloc(46)
    c.writeUInt32LE(0x02014b50, 0)
    c.writeUInt16LE(20, 4)
    c.writeUInt16LE(20, 6)
    c.writeUInt16LE(0x0800, 8)
    c.writeUInt32LE(crc32(data), 16)
    c.writeUInt32LE(data.length, 20)
    c.writeUInt32LE(size, 24)
    c.writeUInt16LE(n.length, 28)
    c.writeUInt32LE(offset, 42)
    central.push(c, n)
    offset += 30 + n.length + data.length
  }
  const cd = Buffer.concat(central)
  const end = Buffer.alloc(22)
  end.writeUInt32LE(0x06054b50, 0)
  end.writeUInt16LE(entries.length, 8)
  end.writeUInt16LE(entries.length, 10)
  end.writeUInt32LE(cd.length, 12)
  end.writeUInt32LE(offset, 16)
  return Buffer.concat([...local, cd, end])
}

const files = (notes: string): [string, Buffer][] => [
  ['deck/deck.yaml', Buffer.from(manifest('fuzz/deck', 'Fuzz deck'))],
  ['deck/notes/a.yaml', Buffer.from(notes)],
  ['deck/assets/red.png', png(4, 4)],
]

/** Text mutations that keep the ZIP valid and break the YAML or HTML. */
function mutateText(r: ReturnType<typeof rng>, s: string): string {
  const at = r.int(s.length)
  switch (r.int(8)) {
    case 0: return s.slice(0, at) + s.slice(at + 1 + r.int(8))
    case 1: return s.slice(0, at) + r.pick([':', '- ', '{', '[', '"', "'", '&', '*', '!', '|', '\t', '\0', '\u0085', '<', '</b>', '<script>', '%']) + s.slice(at)
    case 2: { const lines = s.split('\n'); const i = r.int(lines.length); lines.splice(i, 0, lines[i]); return lines.join('\n') }
    case 3: return s.replace(/ {4}/, r.pick(['  ', '      ', '\t']))
    case 4: return s.slice(0, at) + String.fromCodePoint(r.pick([0x1f600, 0x202e, 0xfffd, 0xd800, 0x0301, 0x200b])) + s.slice(at)
    case 5: return s.replace(r.pick(['prompt_response', 'cloze', 'one', 'c1', 'assets/red.png', 'Red', 'answer']), r.pick(['', 'x', '../x', 'a:b', '{}', '19']))
    case 6: return s + '\n'.repeat(r.int(3)) + r.pick(['notes: []', 'extra: 1', '  - {id: one, type: prompt_response, prompt: P, answer: A}', '---\nnotes: []'])
    default: return s.slice(0, at)
  }
}

/** One broken package, by case number. */
function brokenPackage(r: ReturnType<typeof rng>, base: Buffer): [string, Buffer] {
  const b = Buffer.from(base)
  switch (r.int(12)) {
    case 0: return ['truncated', b.subarray(0, r.int(b.length))]
    case 1: { for (let i = 0, n = 1 + r.int(8); i < n; i++) b[r.int(b.length)] = r.int(256); return ['flipped bytes', b] }
    case 2: { const at = r.int(b.length); return ['inserted bytes', Buffer.concat([b.subarray(0, at), Buffer.from(Array.from({ length: 1 + r.int(64) }, () => r.int(256))), b.subarray(at)])] }
    case 3: { const at = r.int(b.length); b.fill(0, at, Math.min(b.length, at + 1 + r.int(200))); return ['zeroed range', b] }
    case 4: return ['random bytes', Buffer.from(Array.from({ length: r.int(4096) }, () => r.int(256)))]
    case 5: return ['empty file', Buffer.alloc(0)]
    case 6: return ['path traversal', zip([...files(NOTES), [r.pick(['deck/../evil.yaml', '/etc/passwd', 'deck/assets/../../x.png', 'deck\\notes\\b.yaml', 'C:/x']), Buffer.from('x')]])]
    case 7: return ['duplicate entries', zip([...files(NOTES), ['deck/notes/a.yaml', Buffer.from('notes: []\n')]])]
    case 8: return ['lying sizes', zip(files(NOTES), true)]
    case 9: return ['no deck.yaml', zip(files(NOTES).slice(1))]
    case 10: return ['two roots', zip([...files(NOTES), ['other/deck.yaml', Buffer.from(manifest('fuzz/other', 'Other'))]])]
    default: {
      let notes = NOTES
      for (let i = 0, n = 1 + r.int(3); i < n; i++) notes = mutateText(r, notes)
      return ['mutated YAML', zip(files(notes))]
    }
  }
}

const MUST_FAIL = new Set(['truncated', 'random bytes', 'empty file', 'no deck.yaml', 'two roots'])

/** Picks a ZIP and waits for the preview or an error. */
async function tryZip(page: Page, name: string, bytes: Buffer): Promise<'preview' | 'error'> {
  // A fresh import screen, so an error shown is this package's error.
  await page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name: 'Decks' }).click()
  await page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name: 'Import' }).click()
  await expect(page.locator('.notice--error')).toHaveCount(0)
  await page.locator('input[type=file]:not([webkitdirectory])').setInputFiles({ name: `${name}.zip`, mimeType: 'application/zip', buffer: bytes })
  const preview = page.getByRole('button', { name: /^Import deck|^Update deck/ })
  const error = page.locator('.notice--error')
  await expect(preview.or(error).first()).toBeVisible({ timeout: 30_000 })
  if (await error.isVisible()) {
    // The learner reads a message, not a bare internal error.
    const text = await error.innerText()
    expect(text.trim().length, 'empty error').toBeGreaterThan(10)
    expect(text, 'a panic reached the learner').not.toMatch(/unreachable|RuntimeError|panicked|undefined|\[object/)
    return 'error'
  }
  return 'preview'
}

test(`import fuzz: ${CASES} broken packages (seed ${SEED})`, async ({ browser }) => {
  test.setTimeout(30_000 + CASES * 5_000)
  const { page } = await device(browser)
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  await page.goto('/import')
  const base = zip(files(NOTES))
  expect(await tryZip(page, 'base', base)).toBe('preview')
  const r = rng(SEED)
  const seen: Record<string, Record<string, number>> = {}
  let slowest = 0
  for (let i = 0; i < CASES; i++) {
    const [kind, bytes] = brokenPackage(r, base)
    const t = Date.now()
    let out: string
    try {
      out = await tryZip(page, `case-${i}`, bytes)
    } catch (e) {
      throw new Error(`case ${i} (${kind}, seed ${SEED}): ${(e as Error).message}`)
    }
    // These are never a package (DECK_DESIGN §1): no ZIP, no deck.yaml,
    // or two top-level directories.
    if (MUST_FAIL.has(kind)) expect(out, `case ${i} (${kind}, seed ${SEED})`).toBe('error')
    slowest = Math.max(slowest, Date.now() - t)
    seen[kind] ??= {}
    seen[kind][out] = (seen[kind][out] ?? 0) + 1
  }
  console.log(`[numbers] import fuzz seed ${SEED}: ${JSON.stringify(seen)}; slowest case ${slowest} ms`)
  expect(errors).toEqual([])
  // The app still imports and studies a good package.
  await importFolder(page, writeDeck({ 'deck.yaml': manifest('fuzz/after', 'After the fuzz'), 'notes/a.yaml': 'notes:\n  - {id: a, type: prompt_response, prompt: Still works, answer: Yes}\n' }))
  await page.goto('/study')
  await expect(front(page)).toHaveText('Still works')
})

test('a note too big for one sync event: the import says so and imports nothing', async ({ browser }) => {
  const { page } = await device(browser)
  const huge = '<p>' + 'word '.repeat(130_000) + '</p>'
  await page.goto('/import')
  await page.locator('input[type=file]:not([webkitdirectory])').setInputFiles(zipFolder(writeDeck({
    'deck.yaml': manifest('fuzz/huge', 'Huge note'),
    'notes/a.yaml': `notes:\n  - id: huge\n    type: prompt_response\n    prompt: Big\n    answer: '${huge}'\n  - {id: small, type: prompt_response, prompt: Small, answer: S}\n`,
  })))
  // The core checks the size when it reads the package and names the
  // note: there is no preview to confirm.
  await expect(page.locator('.notice--error')).toContainText('a note can be at most 512 KiB, with its import bookkeeping; too large: note `huge`', { timeout: 30_000 })
  await expect(page.getByRole('button', { name: 'Import deck' })).toHaveCount(0)
  // One transaction: not even the small note came in.
  await page.getByRole('navigation', { name: 'Main' }).getByRole('link', { name: 'Decks' }).click()
  await expect(page.getByText('No decks yet.')).toBeVisible()
})
