// Errors of core operations, and what each one tells the learner.

import type { CoreFailure } from './protocol'
import type { CoreError } from './types'

/** A core operation failed; `core` is the core's error. */
export class CoreCallError extends Error {
  constructor(public core: CoreFailure) {
    super(core.message)
  }
}

/** The core error for anything a core call can throw. A note over the
 *  512 KiB event limit (SYNC §8.6) gets a message that says what to do;
 *  `outcome` says what happened to the operation. */
export function coreError(e: unknown, outcome = 'nothing was saved'): CoreError {
  const err: CoreError = e instanceof CoreCallError ? e.core : { kind: 'internal', message: e instanceof Error ? e.message : String(e) }
  const big = /event of (\d+) bytes is larger than 512 KiB/.exec(err.message)
  if (!big) return err
  const kib = Math.round(Number(big[1]) / 1024)
  return { ...err, message: `A note is too large to sync (${kib} KiB; the limit is 512 KiB), so ${outcome}. Split it into smaller notes, or put large content in media files.` }
}

/** The message of anything a core call can throw. */
export const errorMessage = (e: unknown) => coreError(e).message

/** A write whose answer was lost when the tab holding the database closed. */
export function lostWrite(): CoreCallError {
  return new CoreCallError({ kind: 'interrupted', message: 'The Inza tab that held the database closed. Check whether the change was saved, then try again.' })
}

/** A failed write when the browser's storage is full. The core's error
 *  does not say so (it reports the failed rollback), so `full` decides. */
export function storageFullError(e: CoreFailure): CoreFailure {
  return { ...e, kind: 'storage_full', message: `Inza could not write to this browser's storage, most likely because it is full, so the change was not saved. Free some space (other sites' data, or close private windows) and try again. (${e.message})` }
}

/** What the learner can do when the database does not open. */
export function fatalText({ kind, message }: CoreFailure): string {
  // The app's own files (the core worker or its wasm): the network, or a
  // new version of Inza replaced them.
  if (kind === 'load') {
    return `Inza could not load its files (${message}). Inza tries again; if a new version was installed, reload the page.`
  }
  // OPFS allows one open access handle per file: another tab has it.
  if (/NoModificationAllowedError|Access Handle/i.test(message)) {
    return 'Another Inza tab in this browser still uses the database, perhaps one of an older version. Close it; Inza opens the database as soon as it is free.'
  }
  if (/SecurityError|not allowed|private/i.test(message)) {
    return `Inza cannot open its database in this browser, which does not allow storage here (a private window?). ${message}`
  }
  return `Inza cannot open its database in this browser: ${message}. Inza tries again.`
}
