import { expect, test } from 'bun:test'
import { nextClozeId } from './cloze'
import { dayDate, fmtSecs, heatLevels } from './format'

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

test('dayDate is the calendar date of a day number, in no time zone', () => {
  // Day 0 is 1970-01-01; 20761 is 2026-11-04 (Python: date(1970,1,1) + timedelta(20761)).
  // A local-time conversion would give Nov 3 west of UTC.
  expect(dayDate(20761, new Date(2026, 9, 29))).toBe('Nov 4')
  expect(dayDate(0, new Date(2026, 9, 29))).toBe('Jan 1, 1970')
  expect(dayDate(20819, new Date(2026, 9, 29))).toBe('Jan 1, 2027')
})

test('heatLevels: quartiles of the days with reviews, the busiest day 4', () => {
  expect(heatLevels([0, 8, 1, 7, 2, 6, 3, 5, 4, 0])).toEqual([0, 4, 1, 4, 1, 3, 2, 3, 2, 0])
  // One day with reviews, or many of the same count, is the busiest.
  expect(heatLevels([0, 0, 3])).toEqual([0, 0, 4])
  expect(heatLevels([5, 0, 5])).toEqual([4, 0, 4])
  expect(heatLevels([0, 0])).toEqual([0, 0])
})
