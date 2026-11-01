// The browser storage of the account database (SQLite in OPFS): which file
// an account uses, whether the browser keeps it (SYNC §9.8), and whether a
// write failed because the storage is full.

import { session } from './auth'

const DATABASES = 'inza.databases'
const LAST = 'inza.lastDatabase'
const FIRST = 'main.sqlite3'

/** The OPFS database file for the signed-in account. The first account to
 *  sign in takes over the database used before sign-in, so decks imported
 *  while signed out sync to it; every other account gets its own file.
 *  Signed out, the last used database stays open. */
export function databaseName(): string {
  const s = session()
  if (!s) return localStorage.getItem(LAST) ?? FIRST
  const map: Record<string, string> = JSON.parse(localStorage.getItem(DATABASES) ?? '{}')
  let name = map[s.account]
  if (!name) {
    name = Object.values(map).includes(FIRST) ? `account-${s.account.replace(/[^A-Za-z0-9_-]/g, '_')}.sqlite3` : FIRST
    map[s.account] = name
    localStorage.setItem(DATABASES, JSON.stringify(map))
  }
  localStorage.setItem(LAST, name)
  return name
}

/** Asks the browser to keep the database; false when it refuses (it may
 *  then delete the data when space runs low). */
export async function persistStorage(): Promise<boolean | null> {
  return (await navigator.storage?.persist?.().catch(() => null)) ?? null
}

/** Whether the browser keeps the database; null when it cannot say. */
export async function storagePersisted(): Promise<boolean | null> {
  return (await navigator.storage?.persisted?.().catch(() => null)) ?? null
}

/** SQLite's own errors for a full storage (after one, SQLite has already
 *  rolled back, so the core's rollback fails). */
export const FULL_STORAGE = /QuotaExceeded|disk is full|SQLITE_FULL|disk I\/O error|cannot rollback - no transaction is active/i

/** True when a failed write looks like a full storage: one of SQLite's
 *  errors for it, or a quota that is (nearly) used up. */
export async function storageFull(message: string): Promise<boolean> {
  if (FULL_STORAGE.test(message)) return true
  const e = await navigator.storage?.estimate?.().catch(() => null)
  return !!e && e.quota != null && e.usage != null && e.quota - e.usage < 1 << 20
}
