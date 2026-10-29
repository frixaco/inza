import type { QueueEntry, StudyQueue } from '../core/types'

/** The card to study now: what `sched::next_card` (crates/sched/src/queue.rs)
 *  picks from a queue. A learning card that is due comes first, then the
 *  main queue, then a learning card within the learn-ahead time. */
export function nextOf(q: StudyQueue, now = Date.now()): QueueEntry | null {
  const first = q.learning[0]
  const dueBy = (limit: number) => (first && first.due_ms != null && first.due_ms <= limit ? first : null)
  return dueBy(now) ?? q.main[0] ?? dueBy(now + q.learn_ahead_secs * 1000)
}
