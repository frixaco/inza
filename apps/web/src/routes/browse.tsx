import { createFileRoute, useNavigate } from '@tanstack/react-router'
import { useEffect, useState } from 'react'
import { core } from '../core/client'
import { useCore } from '../core/hooks'
import type { CardRow, DeckView } from '../core/types'
import { fmtInt, fmtSecs } from '../lib/format'

export const Route = createFileRoute('/browse')({
  validateSearch: (s: Record<string, unknown>): { q?: string; deck?: string } => ({
    q: typeof s.q === 'string' && s.q ? s.q : undefined,
    deck: typeof s.deck === 'string' && s.deck ? s.deck : undefined,
  }),
  component: Browse,
})

type Tab = 'all' | 'new' | 'learning' | 'review' | 'suspended'

const TABS: { tab: Tab; label: string; cls: string; has: (r: CardRow) => boolean }[] = [
  { tab: 'all', label: 'All', cls: 'c-ink-2', has: () => true },
  { tab: 'new', label: 'New', cls: 'c-easy', has: (r) => r.phase === 'new' },
  { tab: 'learning', label: 'Learning', cls: 'c-again', has: (r) => r.phase === 'learning' || r.phase === 'relearning' },
  { tab: 'review', label: 'Review', cls: 'c-good', has: (r) => r.phase === 'review' },
  { tab: 'suspended', label: 'Suspended', cls: 'c-ink-3', has: (r) => r.suspended },
]

/** Rows drawn at once; the search narrows the rest. */
const SHOWN = 500

function dueText(r: CardRow): string {
  if (r.due.kind === 'new') return `#${r.due.position + 1}`
  if (r.due.kind === 'at') return r.due.ms <= Date.now() ? 'now' : `in ${fmtSecs((r.due.ms - Date.now()) / 1000)}`
  return `day ${r.due.day}`
}

function Browse() {
  const search = Route.useSearch()
  const nav = useNavigate({ from: '/browse' })
  const [text, setText] = useState(search.q ?? '')
  const [tab, setTab] = useState<Tab>('all')
  const deck = search.deck ?? ''
  const [q, setQ] = useState(text)

  useEffect(() => {
    const t = setTimeout(() => setQ(text), 200)
    return () => clearTimeout(t)
  }, [text])

  const decks = useCore(() => core.call<DeckView[]>('decks'), [])
  // One search; the tabs count and filter its rows.
  const all = useCore(() => core.call<CardRow[]>('search', { query: { deck: deck || null, text: q || null } }), [q, deck])
  const counts = Object.fromEntries(TABS.map((t) => [t.tab, all.data?.filter(t.has).length ?? 0])) as Record<Tab, number>
  const matching = all.data?.filter(TABS.find((t) => t.tab === tab)!.has)
  const rows = matching?.slice(0, SHOWN)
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
        {TABS.map((t, i) => (
          <button
            key={t.tab}
            className="tab"
            role="tab"
            aria-selected={tab === t.tab}
            tabIndex={tab === t.tab ? 0 : -1}
            onClick={() => setTab(t.tab)}
            onKeyDown={(e) => {
              const d = e.key === 'ArrowRight' ? 1 : e.key === 'ArrowLeft' ? -1 : 0
              if (!d) return
              const next = TABS[(i + d + TABS.length) % TABS.length]
              setTab(next.tab)
              ;(e.currentTarget.parentElement?.children[TABS.indexOf(next)] as HTMLElement | undefined)?.focus()
            }}
          >
            {t.label} <small className={t.cls}>{all.data ? fmtInt(counts[t.tab]) : ''}</small>
          </button>
        ))}
      </div>
      {all.error ? <p className="error-text">{all.error.message}</p> : null}
      {rows && rows.length === 0 ? <p className="t-body">No cards match.</p> : null}
      {rows && rows.length > 0 ? (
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
            {rows.map((r) => (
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
      {matching && matching.length > SHOWN ? <p className="t-meta">The first {fmtInt(SHOWN)} of {fmtInt(matching.length)} cards. Search to narrow the list.</p> : null}
    </main>
  )
}
