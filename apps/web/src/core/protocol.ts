// Messages between the lock-holding tab and its core worker, and between
// tabs (BroadcastChannel). Every operation is `{op, args}` → JSON-able value.

import type { CoreError } from './types'

export interface WorkerRequest {
  id: number
  op: string
  args: Record<string, unknown>
}

export type WorkerResponse =
  | { id: number; ok: true; value: unknown }
  | { id: number; ok: false; error: CoreError & { status?: number } }

/** Operations that write: after one, tabs refresh and sync is scheduled. */
export const WRITE_OPS = new Set([
  'answer',
  'undo',
  'applyImport',
  'call:create_deck',
  'call:edit_deck',
  'call:delete_deck',
  'call:archive_deck',
  'call:restore_deck',
  'call:create_note',
  'call:edit_note',
  'call:delete_note',
  'call:archive_note',
  'call:restore_note',
  'call:change_tags',
  'call:rename_tag',
  'call:suspend',
  'call:bury',
  'call:unbury',
  'call:forget',
  'call:set_due',
  'call:reposition',
  'call:resolve_conflict',
  'call:set_user_settings',
  'call:set_preset',
  'call:optimize',
])

export function opKey(op: string, args: Record<string, unknown>): string {
  return op === 'call' ? `call:${String(args.op)}` : op
}

/** BroadcastChannel messages between tabs (SYNC §9.4). */
export type TabMessage =
  | { type: 'leader'; tab: string }
  | { type: 'req'; tab: string; id: number; op: string; args: Record<string, unknown> }
  | { type: 'res'; tab: string; id: number; response: WorkerResponse }
  | { type: 'changed'; ops: string[] }
  | { type: 'sync-status'; status: SyncStatus }
  | { type: 'poke' }
  | { type: 'reload' }

export interface SyncStatus {
  state: 'signed_out' | 'idle' | 'syncing' | 'offline' | 'error'
  lastSync: number | null
  unacked: number
  message?: string
}
