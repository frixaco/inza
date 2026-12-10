// Messages between the tab that holds the database and its core worker, and
// between tabs over the BroadcastChannel (SYNC §9.4). An operation is
// `{op, args}` with a JSON-able result; ArrayBuffers are transferred.

import type { CoreError } from './types'

export interface WorkerRequest {
  id: number
  op: string
  args: Record<string, unknown>
}

export type WorkerResponse =
  /** `ms`: time in the worker, only with `inza.perf` (core.worker.ts). */
  | { id: number; ok: true; value: unknown; ms?: number }
  | { id: number; ok: false; error: CoreFailure }

/** A core error, with the HTTP status of the last request when sync failed
 *  (0: the server could not be reached). */
export type CoreFailure = CoreError & { status?: number; retryAfterMs?: number }

export type TabMessage =
  /** A new tab asks who holds the database. */
  | { type: 'hello' }
  /** The tab that holds the database, with its sync status. */
  | { type: 'leader'; tab: string; status: SyncStatus; fatal: CoreFailure | null }
  | { type: 'req'; tab: string; id: number; op: string; args: Record<string, unknown> }
  | { type: 'res'; tab: string; id: number; response: WorkerResponse }
  /** Data changed: `ops` are the write operations, or `sync` and `media`.
   *  `own`: whose changes undo may take back (client.ts), so a tab that
   *  takes over the database knows. */
  | { type: 'changed'; ops: string[]; own: Own | null }
  | { type: 'status'; status: SyncStatus }
  /** A tab came to the foreground or went online: sync now. */
  | { type: 'poke' }
  /** The account changed: every tab opens the new database. */
  | { type: 'reload' }

/** The tab that made the newest changes, and how many since another tab
 *  changed something. */
export interface Own {
  tab: string
  writes: number
}

export interface SyncStatus {
  /** `outdated`: the server needs a newer app (HTTP 426). `blocked`: the
   *  server sent changes this app cannot read (SYNC §9.6). */
  state: 'signed_out' | 'idle' | 'syncing' | 'offline' | 'error' | 'outdated' | 'blocked'
  lastSync: number | null
  /** Local changes the server has not confirmed. */
  unacked: number
  message?: string
}

/** Worker operations that change nothing a page shows. */
const READ_WORKER_OPS = new Set([
  'open', 'setAuth', 'queue', 'next', 'render', 'preview', 'media', 'fetchMedia',
  'compareTyped', 'prepareZip', 'prepareFiles', 'previewImport', 'dropPackage', 'exportZip',
  'sync', 'syncMedia', 'liveRequest', 'liveMessage', 'perf',
])

/** `inza_core::api` operations that only read. */
const READ_CALLS = new Set([
  'decks', 'deck', 'deck_notes', 'note', 'note_cards', 'tags', 'queue', 'deck_counts', 'next_card', 'study_next', 'show_card',
  'preview_answers', 'undo_label', 'search', 'stats', 'card_history', 'conflicts', 'issues',
  'user_settings', 'preset', 'deck_preset', 'missing_media', 'compare_typed',
])

/** The name a change is announced under: `answer`, `call:edit_note`, ... */
export function opName(op: string, args: Record<string, unknown>): string {
  return op === 'call' ? `call:${String(args.op)}` : op
}

/** True for operations that write. An operation that is not known to only
 *  read counts as a write: pages reload and a sync is scheduled. */
export function isWrite(op: string, args: Record<string, unknown>): boolean {
  return op === 'call' ? !READ_CALLS.has(String(args.op)) : !READ_WORKER_OPS.has(op)
}
