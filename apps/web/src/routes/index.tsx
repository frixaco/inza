import { Link, createFileRoute, useNavigate } from '@tanstack/react-router'
import { useEffect } from 'react'
import { core } from '../core/client'
import { useCore } from '../core/hooks'
import type { DeckCounts, DeckView, DueCounts } from '../core/types'
import { fmtInt } from '../lib/format'

export const Route = createFileRoute('/')({ component: Decks })

interface DeckRowData {
  deck: DeckView
  counts: DueCounts
  total: number
}

/** Today's answers and the card count of a deck. */
interface DeckStats {
  done: number
  cards: number
}

/** The DeckRow progress rule: today's answers out of today's work. */
function Meter({ done, left }: { done: number; left: number }) {
  const n = 48
  const all = done + left
  const on = all ? Math.round((done / all) * n) : 0
  return (
    <div className="meter meter--rule" aria-hidden="true">
      {Array.from({ length: n }, (_, i) => <i key={i} className={i < on ? 'on' : undefined} />)}
    </div>
  )
}

async function loadDecks(): Promise<{ rows: DeckRowData[]; all: DueCounts }> {
  const [decks, counts] = await Promise.all([core.call<DeckView[]>('decks'), core.call<DeckCounts[]>('deck_counts')])
  const byDeck = new Map(counts.map((c) => [c.deck_id, c.counts]))
  const rows = decks.filter((d) => d.status === 'live').map((deck): DeckRowData => {
    const c = byDeck.get(deck.id) ?? { new: 0, learning: 0, review: 0 }
    return { deck, counts: c, total: c.new + c.learning + c.review }
  })
  rows.sort((a, b) => a.deck.title.localeCompare(b.deck.title))
  // Something is due in all decks exactly when something is due in one
  // (the user limits apply to each deck's counts too); only that is shown.
  const all = { new: 0, learning: 0, review: 0 }
  for (const r of rows) {
    all.new += r.counts.new
    all.learning += r.counts.learning
    all.review += r.counts.review
  }
  return { rows, all }
}

/** Today's answers and the card count have no call of their own yet, so
 *  they come from one stats call per deck (days: 0, no forecast). A stats
 *  call takes as long as the counts of all decks, so the rows show first
 *  and these fill in after. */
async function loadStats(): Promise<Map<string, DeckStats>> {
  const decks = (await core.call<DeckView[]>('decks')).filter((d) => d.status === 'live')
  const stats = await Promise.all(decks.map((d) => core.call<{ reviews_today: number; total_cards: number }>('stats', { filter: { decks: [d.id] }, days: 0 })))
  return new Map(decks.map((d, i) => [d.id, { done: stats[i].reviews_today, cards: stats[i].total_cards }]))
}

function Count({ n, cls }: { n: number; cls: string }) {
  return <span className={n ? cls : 'c-zero'}>{fmtInt(n)}</span>
}

function Decks() {
  const { data, error, loading } = useCore(loadDecks, [])
  const stats = useCore(loadStats, []).data
  const nav = useNavigate()

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey || (e.target as HTMLElement).closest('input, textarea, select')) return
      if (e.key === 'i') nav({ to: '/import' })
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [nav])

  const all = data?.all
  const due = all ? all.new + all.learning + all.review : 0
  return (
    <main className="main">
      <div className="page-head">
        <h1 className="t-title">Decks</h1>
        <span className="hint-side">
          <Link to="/import" className="btn btn--ghost">Import</Link>
          <kbd className="kbd" aria-hidden="true">I</kbd>
        </span>
        {due > 0 ? (
          <span className="hint-side">
            <Link to="/study" search={{ deck: undefined }} className="btn btn--solid">Study all</Link>
          </span>
        ) : null}
      </div>
      {error ? <div className="notice notice--error"><span className="error-text">{error.message}</span></div> : null}
      {data && data.rows.length === 0 ? (
        <div className="empty">
          <p className="t-body" style={{ margin: 0 }}>No decks yet. Import a deck package (a folder or a ZIP).</p>
          <Link to="/import" className="btn btn--solid">Import a deck</Link>
        </div>
      ) : null}
      {data && data.rows.length > 0 ? (
        <div className="decks">
          <div className="decks__head" aria-hidden="true">
            <div className="counts__row counts__row--head"><span>New</span><span>Lrn</span><span>Due</span></div>
          </div>
          {data.rows.map((r) => {
            const st = stats?.get(r.deck.id)
            return (
            <div key={r.deck.id} className="deck-row deck-row--link">
              <div className="deck-row__main">
                <div className="deck-row__text">
                  <Link
                    to="/study"
                    search={{ deck: r.deck.id }}
                    className="deck-row__title deck-row__stretch"
                    aria-label={`Study ${r.deck.title}: ${r.counts.new} new, ${r.counts.learning} learning, ${r.counts.review} due`}
                  >
                    {r.deck.title}
                  </Link>
                  <span className="deck-row__sub">
                    {st ? (
                      <>
                        <strong>{fmtInt(st.done)} / {fmtInt(st.done + r.total)}</strong>
                        <span>{fmtInt(st.cards)} cards</span>
                      </>
                    ) : <strong>&nbsp;</strong>}
                  </span>
                </div>
                <Link to="/deck/$id" params={{ id: r.deck.id }} className="btn btn--ghost btn--sm deck-row__opts" aria-label={`${r.deck.title} options`}>Options</Link>
                <div className="counts__row">
                  <Count n={r.counts.new} cls="c-new" />
                  <Count n={r.counts.learning} cls="c-learn" />
                  <Count n={r.counts.review} cls="c-review" />
                </div>
              </div>
              <Meter done={st?.done ?? 0} left={r.total} />
            </div>
            )
          })}
        </div>
      ) : null}
      {loading && !data ? <p className="t-meta">Opening the database…</p> : null}
    </main>
  )
}
