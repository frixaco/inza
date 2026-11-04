import { beforeEach, describe, expect, test } from 'bun:test'

// auth.ts keeps the session and the database map in localStorage.
const store = new Map<string, string>()
globalThis.localStorage = {
  getItem: (k: string) => store.get(k) ?? null,
  setItem: (k: string, v: string) => void store.set(k, v),
  removeItem: (k: string) => void store.delete(k),
  clear: () => store.clear(),
  key: (i: number) => [...store.keys()][i] ?? null,
  get length() {
    return store.size
  },
} as Storage

const { codeChallenge } = await import('./auth')
const { databaseName } = await import('./storage')
const { isWrite } = await import('./protocol')
const { backoffMs, failedStatus, liveReply } = await import('./sync')

function signedInAs(account: string) {
  localStorage.setItem('inza.session', JSON.stringify({ account, name: account, dev: true, accessToken: 't', expiresAt: Date.now() + 3_600_000 }))
}

describe('databaseName', () => {
  beforeEach(() => store.clear())

  test('the first account takes the database used before sign-in; others get their own', () => {
    expect(databaseName()).toBe('main.sqlite3')
    signedInAs('alice')
    expect(databaseName()).toBe('main.sqlite3')
    signedInAs('bob/2')
    expect(databaseName()).toBe('account-bob_2.sqlite3')
    signedInAs('alice')
    expect(databaseName()).toBe('main.sqlite3')
  })

  test('two accounts never share a database, even when their IDs differ only in replaced characters', () => {
    // Account IDs are the issuer's `sub`, any string. A shared file would
    // push one account's data to the other.
    signedInAs('alice')
    databaseName()
    signedInAs('a.b')
    const first = databaseName()
    signedInAs('a_b')
    const second = databaseName()
    expect(second).not.toBe(first)
    signedInAs('a.b')
    expect(databaseName()).toBe(first)
  })

  test('signed out, the last used database stays open', () => {
    signedInAs('alice')
    databaseName()
    signedInAs('bob')
    databaseName()
    localStorage.removeItem('inza.session')
    expect(databaseName()).toBe('account-bob.sqlite3')
  })
})

test('codeChallenge is the base64url SHA-256 of the verifier (RFC 7636 S256)', async () => {
  // Expected value from Python's hashlib and base64.urlsafe_b64encode.
  expect(await codeChallenge('inza-verifier-0123456789-abcdefghijklmnop')).toBe('zYvlqX0JnCZ1XmWshja7iwEieybD-WzoJrU_gqVk38o')
})

describe('isWrite', () => {
  test('reads do not schedule a sync', () => {
    expect(isWrite('call', { op: 'search' })).toBe(false)
    // A read counted as a write announces a change, and a page that loads
    // it again on every change never stops loading (the deck list).
    expect(isWrite('call', { op: 'deck_counts' })).toBe(false)
    expect(isWrite('previewImport', {})).toBe(false)
    expect(isWrite('render', {})).toBe(false)
  })

  test('writes, and operations not known to only read, do', () => {
    expect(isWrite('answer', {})).toBe(true)
    expect(isWrite('applyImport', {})).toBe(true)
    expect(isWrite('call', { op: 'edit_note' })).toBe(true)
    expect(isWrite('call', { op: 'some_new_write' })).toBe(true)
  })
})

describe('failedStatus', () => {
  const prev = { state: 'idle' as const, lastSync: 123, unacked: 4 }

  test('maps HTTP failures to what the learner can do', () => {
    expect(failedStatus({ kind: 'sync', message: 'x', status: 0 }, prev).state).toBe('offline')
    expect(failedStatus({ kind: 'sync', message: 'x', status: 426 }, prev).state).toBe('outdated')
    const expired = failedStatus({ kind: 'sync', message: 'x', status: 401 }, prev)
    expect(expired.state).toBe('error')
    expect(expired.message).toContain('Sign in again')
    expect(failedStatus({ kind: 'sync', message: 'x', status: 503 }, prev).message).toContain('503')
  })

  test('a rate limit says how long Inza waits', () => {
    expect(failedStatus({ kind: 'sync', message: 'x', status: 429, retryAfterMs: 90_000 }, prev).message)
      .toBe('This account sent too many requests. Inza tries again in 2m.')
    expect(failedStatus({ kind: 'sync', message: 'x', status: 429 }, prev).message).toContain('tries again soon')
  })

  test('keeps the last sync time and the unsent count', () => {
    const s = failedStatus({ kind: 'sync', message: 'x', status: 500 }, prev)
    expect([s.lastSync, s.unacked]).toEqual([123, 4])
  })
})

test('backoffMs: Retry-After wins; else full jitter under min(5 min, 2^n s)', () => {
  expect(backoffMs(3, 7_000)).toBe(7_000)
  for (let i = 0; i < 200; i++) {
    expect(backoffMs(2)).toBeLessThan(4_000)
    expect(backoffMs(30)).toBeLessThan(300_000)
  }
  // Full jitter, not a fixed delay: large counts still give short waits.
  expect(Array.from({ length: 200 }, () => backoffMs(30)).some((ms) => ms < 150_000)).toBe(true)
})

describe('liveReply', () => {
  // CBOR (RFC 8949): a2 = map of 2, 00 = key 0, then the value's major type.
  test('a SyncResponse (key 0 is an integer) is a reply', () => {
    expect(liveReply(new Uint8Array([0xa2, 0x00, 0x00, 0x01, 0xa0]))).toBe(true)
    // A map of 24 or more entries puts its length in the next byte.
    expect(liveReply(new Uint8Array([0xb8, 0x18, 0x00, 0x01]))).toBe(true)
  })

  test('a push (key 0 is the epoch, a byte string) is not', () => {
    expect(liveReply(new Uint8Array([0xa9, 0x00, 0x50, 1, 2, 3]))).toBe(false)
    expect(liveReply(new Uint8Array([0xb9, 0x00, 0x20, 0x00, 0x42, 1, 2]))).toBe(false)
  })

  test('a zstd frame cannot be told apart', () => {
    expect(liveReply(new Uint8Array([0x28, 0xb5, 0x2f, 0xfd, 0x00]))).toBe(null)
  })
})
