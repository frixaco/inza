import { createFileRoute, useNavigate } from '@tanstack/react-router'
import { core } from '../core/client'
import { useCore } from '../core/hooks'
import type { DeckView, Stats } from '../core/types'
import { fmtInt } from '../lib/format'
import { ErrorNotice } from '../components/Notice'

export const Route = createFileRoute('/stats')({
  validateSearch: (s: Record<string, unknown>): { deck?: string } => ({
    deck: typeof s.deck === 'string' && s.deck ? s.deck : undefined,
  }),
  component: StatsPage,
})

const pct = (x: number | null) => (x == null ? '—' : `${(x * 100).toFixed(1)}%`)

function mins(ms: number): string {
  const m = Math.round(ms / 60_000)
  return m < 60 ? `${m} min` : `${(m / 60).toFixed(1)} h`
}

function Stat({ label, value, cls }: { label: string; value: string; cls?: string }) {
  return (
    <div className="stat">
      <span className="legend">{label}</span>
      <span className={`stat__value ${cls ?? ''}`}>{value}</span>
    </div>
  )
}

function StatsPage() {
  const { deck } = Route.useSearch()
  const nav = useNavigate({ from: '/stats' })
  const decks = useCore(() => core.call<DeckView[]>('decks'), [])
  const st = useCore(() => core.call<Stats>('stats', { filter: deck ? { decks: [deck] } : {}, days: 30 }), [deck])
  const s = st.data
  const max = s ? Math.max(1, ...s.forecast.map((f) => f.learning + f.review)) : 1
  const r = s?.retention
  const total = s ? s.forecast.reduce((a, f) => a + f.learning + f.review, 0) : 0

  return (
    <main className="main">
      <div className="page-head">
        <h1 className="t-title">Stats</h1>
        <label className="field field--select" style={{ width: 240 }}>
          <select aria-label="Deck" value={deck ?? ''} onChange={(e) => nav({ search: { deck: e.target.value || undefined } })}>
            <option value="">All decks</option>
            {decks.data?.filter((d) => d.status === 'live').map((d) => <option key={d.id} value={d.id}>{d.title}</option>)}
          </select>
        </label>
      </div>
      {st.error ? <ErrorNotice error={st.error} /> : null}
      {s && r ? (
        <>
          <section className="section">
            <div className="section__head"><span className="legend legend--ink">Today</span></div>
            <div className="stats">
              <Stat label="Reviews" value={fmtInt(s.reviews_today)} />
              <Stat label="Time" value={mins(s.time_today_ms)} />
              <Stat label="Due now" value={fmtInt(s.due.learning + s.due.review)} />
              <Stat label="New left" value={fmtInt(s.due.new)} cls={s.due.new ? 'c-new' : 'c-zero'} />
            </div>
          </section>
          <section className="section">
            <div className="section__head"><span className="legend legend--ink">Cards</span><span className="legend">{fmtInt(s.total_cards)} in total</span></div>
            <div className="stats">
              <Stat label="New" value={fmtInt(s.new_cards)} cls={s.new_cards ? 'c-new' : 'c-zero'} />
              <Stat label="Learning" value={fmtInt(s.learning_cards)} cls={s.learning_cards ? 'c-learn' : 'c-zero'} />
              <Stat label="Review" value={fmtInt(s.review_cards)} cls={s.review_cards ? 'c-review' : 'c-zero'} />
              <Stat label="Suspended" value={fmtInt(s.suspended_cards)} cls={s.suspended_cards ? '' : 'c-zero'} />
            </div>
            {s.archived_cards ? <p className="t-small">{fmtInt(s.archived_cards)} archived cards keep their history and are not studied.</p> : null}
          </section>
          <section className="section">
            <div className="section__head"><span className="legend legend--ink">Retention</span><span className="legend">reviews of the last 30 days</span></div>
            <div className="stats">
              <Stat label="All" value={pct(r.retention)} cls={r.retention != null ? 'c-good' : 'c-zero'} />
              <Stat label="Young" value={pct(r.young_retention)} />
              <Stat label="Mature" value={pct(r.mature_retention)} />
              <Stat label="Answered" value={fmtInt(r.young_passed + r.young_failed + r.mature_passed + r.mature_failed)} />
            </div>
          </section>
          <section className="section">
            <div className="section__head"><span className="legend legend--ink">Forecast</span><span className="legend">{fmtInt(total)} due in 30 days</span></div>
            {total === 0 ? (
              <p className="t-small">Nothing is due in the next 30 days.</p>
            ) : (
              <>
                <div className="forecast" role="img" aria-label={`Cards due per day for 30 days, ${total} in total, at most ${max} in one day`}>
                  {s.forecast.map((f, i) => {
                    const n = f.learning + f.review
                    return (
                      <div key={f.day} className="forecast__day" title={`${i === 0 ? 'Today' : i === 1 ? 'Tomorrow' : `In ${i} days`}: ${fmtInt(n)}`}>
                        <i style={{ height: `${(n / max) * 100}%` }} className={i === 0 ? 'is-today-bar' : undefined} />
                      </div>
                    )
                  })}
                </div>
                <div className="heatmap__legend"><span>Today</span><span>Busiest day {fmtInt(max)}</span><span>30 days</span></div>
              </>
            )}
          </section>
        </>
      ) : st.loading ? <p className="t-meta">Loading…</p> : null}
    </main>
  )
}
