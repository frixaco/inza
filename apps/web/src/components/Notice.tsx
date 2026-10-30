// Notices above a page's content. An error that stops the page or an
// action is an ErrorNotice; a line under a control that failed is a
// `<p className="error-text">`.

import type { ReactNode } from 'react'
import type { CoreError } from '../core/types'
import { fmtInt } from '../lib/format'

/** An error, with the problems the core found (validator errors name the
 *  place and show the fix, DECK_DESIGN §11), at most 50 of them. */
export function ErrorNotice({ error, summary }: { error: CoreError | string; summary?: (n: number) => string }) {
  const e = typeof error === 'string' ? { kind: 'internal', message: error } : error
  const problems = e.problems ?? []
  return (
    <div className="notice notice--error" role="alert">
      <div className="stack">
        <span className="error-text">{problems.length && summary ? summary(problems.length) : e.message}</span>
        {problems.length ? (
          <ul className="problems">
            {problems.slice(0, 50).map((p, i) => (
              <li key={i}>
                <span className="mono c-ink-3">{[p.file, p.note_id, p.field].filter(Boolean).join(' · ')}{p.line ? `:${p.line}` : ''}</span>
                <span className="t-small c-ink">{p.message}</span>
                {p.fix ? <span className="mono c-good">{p.fix}</span> : null}
              </li>
            ))}
            {problems.length > 50 ? <li className="t-small">{fmtInt(problems.length - 50)} more</li> : null}
          </ul>
        ) : null}
      </div>
    </div>
  )
}

/** A notice the learner can dismiss (a leech, an undo). */
export function DismissibleNotice({ children, onClose }: { children: ReactNode; onClose: () => void }) {
  return (
    <div className="notice notice--warn" role="status">
      <span className="t-small c-ink grow">{children}</span>
      <button className="btn btn--ghost btn--sm" onClick={onClose}>Dismiss</button>
    </div>
  )
}
