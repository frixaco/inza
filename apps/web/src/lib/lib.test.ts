import { expect, test } from 'bun:test'
import { nextClozeId } from './cloze'
import { dayDate, fmtSecs } from './format'
import { nextOf } from './queue'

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

test('nextOf picks as sched::next_card: due learning, then the main queue, then learning ahead', () => {
  const e = (card_id: string, due_ms: number | null = null) => ({ card_id, note_id: 'n', deck_id: 'd', kind: 'learning' as const, due_ms })
  const q = (learning: ReturnType<typeof e>[], main: ReturnType<typeof e>[]) => ({ learning, main, counts: { new: 0, learning: 0, review: 0 }, learn_ahead_secs: 1200 })
  const now = 1_000_000_000
  // A learning card due now beats the main queue.
  expect(nextOf(q([e('L', now)], [e('M')]), now)?.card_id).toBe('L')
  // One due later (within the learn-ahead time) waits behind the main queue…
  expect(nextOf(q([e('L', now + 60_000)], [e('M')]), now)?.card_id).toBe('M')
  // …and comes early when the main queue is empty, but not past learn-ahead.
  expect(nextOf(q([e('L', now + 60_000)], []), now)?.card_id).toBe('L')
  expect(nextOf(q([e('L', now + 1_201_000)], []), now)).toBeNull()
})
