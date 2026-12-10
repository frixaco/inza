// Worker call timings for the performance test (e2e/perf.spec.ts), on only
// with localStorage `inza.perf` set: `1` records times, `bytes` also the
// size of each answer as JSON (that costs main-thread time, so the timing
// runs use `1`). The test reads them from `window.__inzaPerf`.

import type { WorkerResponse } from './protocol'

export interface PerfOp {
  op: string
  at: number
  /** The whole round trip. */
  ms: number
  /** The time inside the worker. */
  workerMs: number
  bytes: number
}

const MODE = typeof localStorage === 'undefined' ? null : localStorage.getItem('inza.perf')
export const PERF = MODE === '1' || MODE === 'bytes'
const ops: PerfOp[] = []
if (PERF) (globalThis as { __inzaPerf?: PerfOp[] }).__inzaPerf = ops

/** Records one worker call that started at `at` (performance.now()). */
export function recordOp(op: string, at: number, r: WorkerResponse) {
  const v = r.ok ? r.value : null
  const bytes = MODE !== 'bytes' || v == null ? 0 : v instanceof ArrayBuffer ? v.byteLength : JSON.stringify(v).length
  ops.push({ op, at, ms: performance.now() - at, workerMs: (r.ok && r.ms) || 0, bytes })
}
