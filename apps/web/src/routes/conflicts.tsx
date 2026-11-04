import { createFileRoute } from '@tanstack/react-router'
import { useState } from 'react'
import { core } from '../core/client'
import { errorMessage } from '../core/errors'
import { useCore } from '../core/hooks'
import type { ConflictEntry, FieldChoice, Issues } from '../core/types'
import { contentText, fmtInt } from '../lib/format'
import { ErrorNotice } from '../components/Notice'

export const Route = createFileRoute('/conflicts')({ component: Conflicts })

/** `answer` → `Answer`, `masks/acl` → `Mask acl`. */
const fieldName = (n: string) => (n.startsWith('masks/') ? `Mask ${n.slice(6)}` : n.charAt(0).toUpperCase() + n.slice(1).replace(/_/g, ' '))

const KIND: Record<ConflictEntry['kind'], string> = {
  field: 'Edited on two devices',
  whole_record: 'Whole note changed on two devices',
  edit_on_deleted: 'Deleted on one device, edited on another',
  stale_delete: 'Deleted after an edit on another device',
}

/** Rejected changes with the same reason, in order of the first: a
 *  rejected import is one reason for each of its thousands of events. */
function byReason(rs: Issues['rejected']): [string, Issues['rejected']][] {
  const m = new Map<string, Issues['rejected']>()
  for (const r of rs) {
    const same = m.get(r.reason)
    if (same) same.push(r)
    else m.set(r.reason, [r])
  }
  return [...m]
}

function Conflicts() {
  const issues = useCore(() => core.call<Issues>('issues'), [])
  const open = issues.data?.conflicts ?? []
  const rejected = issues.data?.rejected ?? []
  return (
    <main className="main">
      <div className="page-head"><h1 className="t-title">Sync issues</h1></div>
      <p className="t-small">
        When two devices change the same field differently, the first one to sync wins on the server and Inza keeps both versions here.
        Nothing is overwritten until you choose. Open conflicts do not block study or sync.
      </p>
      {issues.error ? <ErrorNotice error={issues.error} /> : null}
      {issues.data && open.length === 0 && rejected.length === 0 ? <p className="t-body">No sync issues.</p> : null}
      {open.map((c) => <ConflictCard key={c.id} c={c} />)}
      {rejected.length ? (
        <section className="section">
          <div className="section__head"><span className="legend legend--ink">Rejected changes</span><span className="legend">the server kept its value</span></div>
          <div className="list">
            {byReason(rejected).map(([reason, rs]) => (
              <div key={`${rs[0].event_device}:${rs[0].event_seq}`} className="list__item list__item--wrap">
                <span className="list__title">{reason}</span>
                <span className="t-meta mono">{rs.length > 1 ? `${fmtInt(rs.length)} changes` : `#${rs[0].seq}`}</span>
                <Lost rs={rs} />
              </div>
            ))}
          </div>
        </section>
      ) : null}
    </main>
  )
}

/** What the rejected changes of this device held (SYNC §9.5): the server
 *  kept its value, so this is the only copy. Notes and decks with the
 *  values they held; cards follow their notes, and the import's own
 *  bookkeeping (`base…`) is no content. */
function Lost({ rs }: { rs: Issues['rejected'] }) {
  const lost = rs.flatMap((r) => (r.lost && r.lost.record_type !== 'card' ? [r.lost] : []))
  if (!lost.length) return null
  return (
    <details className="lost">
      <summary className="t-small">{lost.length > 1 ? `The ${fmtInt(lost.length)} changes not kept` : 'The change not kept'}</summary>
      <ul className="problems">
        {lost.slice(0, 50).map((l, i) => (
          <li key={i}>
            <span className="mono c-ink-3 lost__id">{l.record_type} · {l.record_id}</span>
            <span className="t-small c-ink">
              {l.fields
                .filter((f) => !f.name.startsWith('base'))
                .map((f) => [fieldName(f.name), contentText(f.value)])
                .filter(([, v]) => v && v !== '{}' && v !== '[]')
                .map(([n, v]) => `${n}: ${v}`)
                .join(' · ')}
            </span>
          </li>
        ))}
        {lost.length > 50 ? <li className="t-small">{fmtInt(lost.length - 50)} more</li> : null}
      </ul>
    </details>
  )
}

/** The HTML of a content value with at most one part that holds only
 *  HTML, so it can be written as text; undefined for media, labels or
 *  several parts (those are edited in the note editor afterwards). */
function editableHtml(v: unknown): string | undefined {
  if (v == null) return ''
  if (typeof v === 'string') return v
  if (!Array.isArray(v) || v.length > 1) return undefined
  if (!v.length) return ''
  const p = v[0] as Record<string, unknown>
  return Object.keys(p).length === 1 && typeof p.html === 'string' ? p.html : undefined
}

type Pick = 'current' | 'proposed' | 'value'

function ConflictCard({ c }: { c: ConflictEntry }) {
  const deleted = c.kind === 'edit_on_deleted' || c.kind === 'stale_delete'
  // A restore brings the edit back, so on a deleted record the edit is the
  // default (SYNC §6.3).
  const [pick, setPick] = useState<Record<number, Pick>>(() => (deleted ? Object.fromEntries(c.fields.map((f) => [f.field_id, 'proposed'])) : {}))
  const [text, setText] = useState<Record<number, string>>({})
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const all = c.fields.every((f) => pick[f.field_id])

  const resolve = async (restore?: boolean) => {
    setBusy(true)
    setError(null)
    const choices: Record<number, FieldChoice> = {}
    for (const f of c.fields) {
      const p = pick[f.field_id] ?? 'current'
      const t = (text[f.field_id] ?? editableHtml(f.current) ?? '').trim()
      choices[f.field_id] = p === 'value' ? { choice: 'value', value: t ? [{ html: t }] : null } : { choice: p }
    }
    try {
      await core.call('resolve_conflict', { id: c.id, choices, restore: restore ?? false })
    } catch (e) {
      setError(errorMessage(e))
      setBusy(false)
    }
  }

  return (
    <section className="section">
      <div className="section__head">
        <span className="row"><span className="legend legend--ink">{KIND[c.kind]}</span><span className="badge badge--neutral">{c.record_type}</span></span>
        <span className="legend mono">{c.record_id}</span>
      </div>
      <div className="list">
        {c.fields.map((f) => {
          // The learner may also write a new value (SYNC §6.2).
          const own = c.record_type === 'note' ? editableHtml(f.current) : undefined
          const writable = own !== undefined && editableHtml(f.proposed) !== undefined
          const choose = (p: Pick) => setPick({ ...pick, [f.field_id]: p })
          return (
            <div key={f.field_id} className="list__item list__item--col">
              <span className="setting__name">{fieldName(f.name)}</span>
              <div className={`versions${writable ? ' versions--3' : ''}`}>
                <button className="version" aria-pressed={pick[f.field_id] === 'current'} onClick={() => choose('current')}>
                  <span className="legend">Kept · synced first</span>
                  <span className="version__value">{contentText(f.current) || '—'}</span>
                </button>
                <button className="version" aria-pressed={pick[f.field_id] === 'proposed'} onClick={() => choose('proposed')}>
                  <span className="legend">Not kept · synced later</span>
                  <span className="version__value">{contentText(f.proposed) || '—'}</span>
                </button>
                {writable ? (
                  <div className="version" data-picked={pick[f.field_id] === 'value' || undefined} onClick={() => choose('value')}>
                    <span className="legend">New value</span>
                    <textarea
                      className="version__input"
                      aria-label={`New value for ${fieldName(f.name)}`}
                      value={text[f.field_id] ?? own}
                      spellCheck={false}
                      onFocus={() => choose('value')}
                      onChange={(e) => {
                        setText({ ...text, [f.field_id]: e.target.value })
                        choose('value')
                      }}
                    />
                  </div>
                ) : null}
              </div>
            </div>
          )
        })}
      </div>
      {error ? <p className="error-text">{error}</p> : null}
      <div className="row">
        {deleted ? (
          <>
            <button className="btn" disabled={busy} onClick={() => resolve(false)}>Keep deleted</button>
            <button className="btn" disabled={busy || !all} onClick={() => resolve(true)}>Restore with the edit</button>
          </>
        ) : (
          <button className="btn" disabled={busy || !all} onClick={() => resolve()}>Keep chosen versions</button>
        )}
        {all ? null : <span className="t-meta">Choose a version of each field.</span>}
      </div>
    </section>
  )
}
