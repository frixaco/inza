import { createFileRoute, useNavigate } from '@tanstack/react-router'
import { useEffect, useState } from 'react'
import { core } from '../core/client'
import { useCore } from '../core/hooks'
import type { CardRow, DeckView, StateFilter } from '../core/types'
import { fmtInt, fmtSecs } from '../lib/format'

export const Route = createFileRoute('/browse')({
  validateSearch: (s: Record<string, unknown>): { q?: string; deck?: string } => ({
    q: typeof s.q === 'string' && s.q ? s.q : undefined,
    deck: typeof s.deck === 'string' && s.deck ? s.deck : undefined,
  }),
  component: Browse,
})

const TABS: { state: StateFilter | null; label: string; cls: string }[] = [
  { state: null, label: 'All', cls: 'c-ink-2' },
  { state: 'new', label: 'New', cls: 'c-easy' },
  { state: 'learning', label: 'Learning', cls: 'c-again' },
  { state: 'review', label: 'Review', cls: 'c-good' },
  { state: 'suspended', label: 'Suspended', cls: 'c-ink-3' },
]

function dueText(r: CardRow): string {
  if (r.due.kind === 'new') return `#${r.due.position + 1}`
  if (r.due.kind === 'at') return r.due.ms <= Date.now() ? 'now' : `in ${fmtSecs((r.due.ms - Date.now()) / 1000)}`
  return `day ${r.due.day}`
}

function Browse() {
  const search = Route.useSearch()
  const nav = useNavigate({ from: '/browse' })
  const [text, setText] = useState(search.q ?? '')
  const [state, setState] = useState<StateFilter | null>(null)
  const deck = search.deck ?? ''
  const [q, setQ] = useState(text)

  useEffect(() => {
    const t = setTimeout(() => setQ(text), 200)
    return () => clearTimeout(t)
  }, [text])

  const decks = useCore(() => core.call<DeckView[]>('decks'), [])
  const counts = useCore(
    async () => {
      const out: Record<string, number> = {}
      for (const t of TABS) {
        const rows = await core.call<CardRow[]>('search', { query: { deck: deck || null, text: q || null, state: t.state } })
        out[t.state ?? 'all'] = rows.length
      }
      return out
    },
    [q, deck],
  )
  const rows = useCore(
    () => core.call<CardRow[]>('search', { query: { deck: deck || null, text: q || null, state, limit: 500 } }),
    [q, deck, state],
  )
  const title = (id: string) => decks.data?.find((d) => d.id === id)?.title ?? id

  return (
    <main className="main main--wide">
      <div className="page-head"><h1 className="t-title">Browse</h1></div>
      <div className="browse-filters">
        <label className="field">
          <input type="search" placeholder="Search note text" value={text} onChange={(e) => setText(e.target.value)} aria-label="Search note text" autoFocus />
        </label>
        <label className="field field--select">
          <select aria-label="Deck" value={deck} onChange={(e) => nav({ search: { ...search, deck: e.target.value || undefined } })}>
            <option value="">All decks</option>
            {decks.data?.filter((d) => d.status === 'live').map((d) => <option key={d.id} value={d.id}>{d.title}</option>)}
          </select>
        </label>
      </div>
      <div className="tabs" role="tablist" aria-label="Card filter">
        {TABS.map((t) => (
          <button
            key={t.label}
            className="tab"
            role="tab"
            aria-selected={state === t.state}
            tabIndex={state === t.state ? 0 : -1}
            onClick={() => setState(t.state)}
          >
            {t.label} <small className={t.cls}>{counts.data ? fmtInt(counts.data[t.state ?? 'all'] ?? 0) : ''}</small>
          </button>
        ))}
      </div>
      {rows.error ? <p className="error-text">{rows.error.message}</p> : null}
      {rows.data && rows.data.length === 0 ? <p className="t-body">No cards match.</p> : null}
      {rows.data && rows.data.length > 0 ? (
        <table className="table">
          <thead>
            <tr>
              <th>Card</th>
              <th className="hide-sm">Deck</th>
              <th>State</th>
              <th className="hide-sm">Due</th>
              <th className="hide-sm">Interval</th>
              <th className="hide-sm">Reviews</th>
            </tr>
          </thead>
          <tbody>
            {rows.data.map((r) => (
              <tr key={r.card_id} onClick={() => nav({ to: '/edit/$key', params: { key: r.note_key } })} tabIndex={0}
                onKeyDown={(e) => e.key === 'Enter' && nav({ to: '/edit/$key', params: { key: r.note_key } })}>
                <td title={r.sort_field}>
                  {r.sort_field || <span className="c-ink-3">{r.note_key}</span>}
                  {r.variant ? <span className="t-meta"> · {r.variant}</span> : null}
                </td>
                <td className="hide-sm">{title(r.deck_id)}</td>
                <td>
                  {r.suspended ? <span className="badge badge--suspended">suspended</span>
                    : r.phase === 'new' ? <span className="badge badge--new"><i className="led" />new</span>
                    : r.phase === 'review' ? <span className="badge badge--review"><i className="led" />review</span>
                    : <span className="badge badge--learn"><i className="led" />learning</span>}
                </td>
                <td className="hide-sm t-num">{dueText(r)}</td>
                <td className="hide-sm t-num">{r.interval_days ? fmtSecs(r.interval_days * 86400) : '—'}</td>
                <td className="hide-sm t-num">{r.reps}{r.lapses ? ` · ${r.lapses} lapses` : ''}</td>
              </tr>
            ))}
          </tbody>
        </table>
      ) : null}
    </main>
  )
}
