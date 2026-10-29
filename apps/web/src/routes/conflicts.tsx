import { createFileRoute } from '@tanstack/react-router'
import { useState } from 'react'
import { core, CoreCallError } from '../core/client'
import { useCore } from '../core/hooks'
import type { ConflictEntry, FieldChoice, Issues } from '../core/types'
import { contentText } from '../lib/format'

export const Route = createFileRoute('/conflicts')({ component: Conflicts })

/** `answer` → `Answer`, `masks/acl` → `Mask acl`. */
const fieldName = (n: string) => (n.startsWith('masks/') ? `Mask ${n.slice(6)}` : n.charAt(0).toUpperCase() + n.slice(1).replace(/_/g, ' '))

const KIND: Record<ConflictEntry['kind'], string> = {
  field: 'Edited on two devices',
  whole_record: 'Whole note changed on two devices',
  edit_on_deleted: 'Deleted on one device, edited on another',
  stale_delete: 'Deleted after an edit on another device',
}

function Conflicts() {
  const issues = useCore(() => core.call<Issues>('issues'), [])
  const open = issues.data?.conflicts ?? []
  const rejected = issues.data?.rejected ?? []
  return (
    <main className="main">
      <div className="page-head"><h1 className="t-title">Conflicts</h1></div>
      <p className="t-small">
        When two devices change the same field differently, the first one to sync wins on the server and Inza keeps both versions here.
        Nothing is overwritten until you choose. Open conflicts do not block study or sync.
      </p>
      {issues.error ? <p className="error-text">{issues.error.message}</p> : null}
      {issues.data && open.length === 0 && rejected.length === 0 ? <p className="t-body">No open conflicts.</p> : null}
      {open.map((c) => <ConflictCard key={c.id} c={c} />)}
      {rejected.length ? (
        <section className="section">
          <div className="section__head"><span className="legend legend--ink">Rejected changes</span><span className="legend">the server kept its value</span></div>
          <div className="list">
            {rejected.map((r) => (
              <div key={`${r.event_device}:${r.event_seq}`} className="list__item">
                <span className="list__title">{r.reason}</span>
                <span className="t-meta mono">#{r.seq}</span>
              </div>
            ))}
          </div>
        </section>
      ) : null}
    </main>
  )
}

function ConflictCard({ c }: { c: ConflictEntry }) {
  const [pick, setPick] = useState<Record<number, 'current' | 'proposed'>>({})
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const deleted = c.kind === 'edit_on_deleted' || c.kind === 'stale_delete'
  const all = c.fields.every((f) => pick[f.field_id])

  const resolve = async (restore?: boolean) => {
    setBusy(true)
    setError(null)
    const choices: Record<number, FieldChoice> = {}
    for (const f of c.fields) choices[f.field_id] = { choice: pick[f.field_id] ?? 'current' }
    try {
      await core.call('resolve_conflict', { id: c.id, choices, restore: restore ?? false })
    } catch (e) {
      setError(e instanceof CoreCallError ? e.message : String(e))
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
        {c.fields.map((f) => (
          <div key={f.field_id} className="list__item list__item--col">
            <span className="setting__name">{fieldName(f.name)}</span>
            <div className="versions">
              <button className="version" aria-pressed={pick[f.field_id] === 'current'} onClick={() => setPick({ ...pick, [f.field_id]: 'current' })}>
                <span className="legend">Kept · synced first</span>
                <span className="version__value">{contentText(f.current) || '—'}</span>
              </button>
              <button className="version" aria-pressed={pick[f.field_id] === 'proposed'} onClick={() => setPick({ ...pick, [f.field_id]: 'proposed' })}>
                <span className="legend">Not kept · synced later</span>
                <span className="version__value">{contentText(f.proposed) || '—'}</span>
              </button>
            </div>
          </div>
        ))}
      </div>
      {error ? <p className="error-text">{error}</p> : null}
      <div className="row">
        {deleted ? (
          <>
            <button className="btn" disabled={busy} onClick={() => resolve(false)}>Keep deleted</button>
            <button className="btn" disabled={busy} onClick={() => resolve(true)}>Restore with the edit</button>
          </>
        ) : (
          <button className="btn" disabled={busy || !all} onClick={() => resolve()}>Keep chosen versions</button>
        )}
      </div>
    </section>
  )
}
