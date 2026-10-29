import { expect, test } from 'bun:test'
import { nextClozeId } from './cloze'
import { fmtSecs } from './format'

test('nextClozeId continues after the highest number, never fills gaps', () => {
  expect(nextClozeId(['no cloze'])).toBe('c1')
  expect(nextClozeId(['<span data-cloze="c1">a</span> <span data-cloze="c3">b</span>'])).toBe('c4')
  // Numeric, not text order: c10 is after c9.
  expect(nextClozeId(["<span data-cloze='c9'>a</span>", '<span data-cloze="c10">b</span>'])).toBe('c11')
  // IDs that are not cN do not count.
  expect(nextClozeId(['<span data-cloze="verb">a</span>'])).toBe('c1')
})

test('fmtSecs rounds into the unit of the grade buttons', () => {
  expect(fmtSecs(59)).toBe('59s')
  expect(fmtSecs(90)).toBe('2m')
  expect(fmtSecs(3600 * 23)).toBe('23h')
  expect(fmtSecs(86400 * 45)).toBe('1.5mo')
  expect(fmtSecs(86400 * 400)).toBe('1.1y')
  expect(fmtSecs(86400 * 365.25 * 12)).toBe('12y')
})
