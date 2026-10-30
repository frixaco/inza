import { createFileRoute, useNavigate } from '@tanstack/react-router'
import { type ReactNode, useCallback, useEffect, useRef, useState } from 'react'
import { core } from '../core/client'
import { coreError, errorMessage } from '../core/errors'
import { useCore } from '../core/hooks'
import type { CardRow, CoreError, DeckView, SearchCounts, SearchPage, SearchQuery, StateFilter } from '../core/types'
import { dayDate, fmtInt, fmtSecs } from '../lib/format'
import { ErrorNotice } from '../components/Notice'

export const Route = createFileRoute('/browse')({
  validateSearch: (s: Record<string, unknown>): { q?: string; deck?: string } => ({
    q: typeof s.q === 'string' && s.q ? s.q : undefined,
    deck: typeof s.deck === 'string' && s.deck ? s.deck : undefined,
  }),
  component: Browse,
})

type Tab = 'all' | 'new' | 'learning' | 'review' | 'suspended' | 'archived'

const live = (r: CardRow) => r.status !== 'archived'

// Each tab is a core state filter; archived cards show only in their tab
// (DECK_DESIGN §11: archived cards keep their history and are not studied).
const TABS: { tab: Tab; label: string; cls: string; state: StateFilter | null; count: keyof SearchCounts }[] = [
  { tab: 'all', label: 'All', cls: 'c-ink-2', state: null, count: 'all' },
  { tab: 'new', label: 'New', cls: 'c-easy', state: 'new', count: 'new' },
  { tab: 'learning', label: 'Learning', cls: 'c-again', state: 'learning', count: 'learning' },
  { tab: 'review', label: 'Review', cls: 'c-good', state: 'review', count: 'review' },
  { tab: 'suspended', label: 'Suspended', cls: 'c-ink-3', state: 'suspended', count: 'suspended' },
  { tab: 'archived', label: 'Archived', cls: 'c-ink-3', state: 'archived', count: 'archived' },
]

/** Rows read at a time; more load as the list scrolls to its end. */
const PAGE = 200

/** A search whose rows load page by page. `more()` appends the next page;
 *  a change in the core reads every loaded row again, so the list stays
 *  where it is. */
function useSearch(query: SearchQuery) {
  const key = JSON.stringify(query)
  const [page, setPage] = useState<SearchPage>()
  const [error, setError] = useState<CoreError | null>(null)
  /** Counts reloads; an answer for an older one is dropped. */
  const gen = useRef(0)
  const rowsWanted = useRef(PAGE)
  const reading = useRef(false)

  // eslint-disable-next-line react-hooks/exhaustive-deps
  const read = useCallback((offset: number, limit: number) => core.call<SearchPage>('search', { query: { ...query, offset, limit } }), [key])

  const reload = useCallback(() => {
    const g = ++gen.current
    reading.current = true
    read(0, rowsWanted.current).then(
      (p) => {
        if (g !== gen.current) return
        reading.current = false
        setPage(p)
        setError(null)
      },
      (e) => {
        if (g !== gen.current) return
        reading.current = false
        setError(coreError(e))
      },
    )
  }, [read])

  useEffect(() => {
    rowsWanted.current = PAGE
    reload()
  }, [reload])
  useEffect(() => core.onChanged(reload), [reload])

  const more = useCallback(() => {
    // After a failure, only a reload (a new search, a change) tries again.
    if (reading.current || error || !page || page.rows.length >= page.total) return
    const g = gen.current
    reading.current = true
    read(page.rows.length, PAGE).then(
      (p) => {
        if (g !== gen.current) return
        reading.current = false
        rowsWanted.current = page.rows.length + p.rows.length
        const seen = new Set(page.rows.map((r) => r.card_id))
        setPage({ ...p, rows: [...page.rows, ...p.rows.filter((r) => !seen.has(r.card_id))] })
      },
      (e) => {
        if (g !== gen.current) return
        reading.current = false
        setError(coreError(e))
      },
    )
  }, [page, read, error])

  return { page, error, more }
}

/** Calls `onShow` while the returned element is on screen (or nearly), and
 *  again after each render while it stays there. */
function useNearEnd(onShow: () => void) {
  const [near, setNear] = useState(false)
  const observer = useRef<IntersectionObserver | null>(null)
  const ref = useCallback((el: HTMLElement | null) => {
    observer.current?.disconnect()
    if (!el) return
    observer.current = new IntersectionObserver(([e]) => setNear(e.isIntersecting), { rootMargin: '800px 0px' })
    observer.current.observe(el)
  }, [])
  useEffect(() => {
    if (near) onShow()
  })
  return ref
}

function dueText(r: CardRow): string {
  if (r.due.kind === 'new') return `#${r.due.position + 1}`
  if (r.due.kind === 'at') return r.due.ms <= Date.now() ? 'now' : `in ${fmtSecs((r.due.ms - Date.now()) / 1000)}`
  return dayDate(r.due.day)
}

function Browse() {
  const search = Route.useSearch()
  const nav = useNavigate({ from: '/browse' })
  const [text, setText] = useState(search.q ?? '')
  const [tab, setTab] = useState<Tab>('all')
  const deck = search.deck ?? ''
  const [q, setQ] = useState(text)
  const [selected, setSelected] = useState<Set<string>>(new Set())

  useEffect(() => {
    const t = setTimeout(() => setQ(text), 200)
    return () => clearTimeout(t)
  }, [text])
  // A new search or tab starts with nothing selected.
  useEffect(() => setSelected(new Set()), [q, deck, tab])

  const decks = useCore(() => core.call<DeckView[]>('decks'), [])
  // One page of the tab's state; the counts of every tab come with it.
  const state = TABS.find((t) => t.tab === tab)!.state
  const { page, error, more } = useSearch({ deck: deck || null, text: q || null, state })
  const nearEnd = useNearEnd(more)
  const rows = page?.rows
  const title = (id: string) => decks.data?.find((d) => d.id === id)?.title ?? id
  // Cards that left the list (another device, an action) are not selected.
  const chosen = rows?.filter((r) => selected.has(r.card_id)) ?? []
  const toggle = (id: string) => setSelected((s) => {
    const n = new Set(s)
    if (n.has(id)) n.delete(id)
    else n.add(id)
    return n
  })
  const allShown = !!rows?.length && rows.every((r) => selected.has(r.card_id))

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
            {t.label} <small className={t.cls}>{page ? fmtInt(page.counts[t.count]) : ''}</small>
          </button>
        ))}
      </div>
      {tab === 'archived' && rows?.length ? <p className="t-small">Archived cards keep their schedule and history. Restore a card's note to study it again.</p> : null}
      {chosen.length && tab !== 'archived' ? <Actions cards={chosen} onDone={() => setSelected(new Set())} /> : null}
      {error ? <ErrorNotice error={error} /> : null}
      {rows && rows.length === 0 ? <p className="t-body">No cards match.</p> : null}
      {rows && rows.length > 0 ? (
        <table className="table">
          <thead>
            <tr>
              {tab !== 'archived' ? (
                <th className="table__check">
                  <input type="checkbox" aria-label="Select all shown cards" checked={allShown}
                    onChange={() => setSelected(allShown ? new Set() : new Set(rows.map((r) => r.card_id)))} />
                </th>
              ) : null}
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
                aria-selected={tab !== 'archived' ? selected.has(r.card_id) : undefined}
                onKeyDown={(e) => {
                  if (e.target !== e.currentTarget) return
                  if (e.key === 'Enter') nav({ to: '/edit/$key', params: { key: r.note_key } })
                  if (e.key === ' ' && tab !== 'archived') {
                    e.preventDefault()
                    toggle(r.card_id)
                  }
                }}>
                {tab !== 'archived' ? (
                  <td className="table__check" onClick={(e) => e.stopPropagation()}>
                    <input type="checkbox" aria-label={`Select ${r.sort_field || r.note_key}`} checked={selected.has(r.card_id)} onChange={() => toggle(r.card_id)} />
                  </td>
                ) : null}
                <td className="table__card" title={r.sort_field}>
                  {r.sort_field || <span className="c-ink-3">{r.note_key}</span>}
                  {r.variant ? <span className="t-meta"> · {r.variant}</span> : null}
                </td>
                <td className="hide-sm">{title(r.deck_id)}</td>
                <td>
                  {!live(r) ? <span className="badge badge--suspended">archived</span>
                    : r.suspended ? <span className="badge badge--suspended">suspended</span>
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
      {page && page.total > page.rows.length ? <p className="t-meta" ref={nearEnd}>{fmtInt(page.rows.length)} of {fmtInt(page.total)} cards</p> : null}
    </main>
  )
}

type Form = 'due' | 'position' | 'forget' | null

const cardsWord = (n: number) => `${fmtInt(n)} card${n === 1 ? '' : 's'}`

/** Actions on the selected cards: suspend, set due date, reposition new
 *  cards, forget (Anki's browser actions; core `suspend`, `set_due`,
 *  `reposition`, `forget`). */
function Actions({ cards, onDone }: { cards: CardRow[]; onDone: () => void }) {
  const [form, setForm] = useState<Form>(null)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const ids = cards.map((c) => c.card_id)
  const allNew = cards.every((c) => c.phase === 'new')
  const anySuspended = cards.some((c) => c.suspended)

  const run = async (op: string, args: Record<string, unknown>) => {
    setBusy(true)
    setError(null)
    try {
      await core.call(op, { cards: ids, ...args })
      setForm(null)
      onDone()
    } catch (e) {
      setError(errorMessage(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="browse-actions" role="region" aria-label="Selected cards">
      <div className="row">
        <span className="legend legend--ink grow">{cardsWord(cards.length)} selected</span>
        <button className="btn btn--sm" disabled={busy} onClick={() => run('suspend', { suspended: !anySuspended })}>{anySuspended ? 'Unsuspend' : 'Suspend'}</button>
        <button className="btn btn--sm" aria-pressed={form === 'due'} onClick={() => setForm(form === 'due' ? null : 'due')}>Set due date</button>
        <button className="btn btn--sm" aria-pressed={form === 'position'} disabled={!allNew} title={allNew ? undefined : 'Only new cards have a position'}
          onClick={() => setForm(form === 'position' ? null : 'position')}>Reposition</button>
        <button className="btn btn--sm" aria-pressed={form === 'forget'} onClick={() => setForm(form === 'forget' ? null : 'forget')}>Forget</button>
        <button className="btn btn--ghost btn--sm" onClick={onDone}>Clear</button>
      </div>
      {form === 'due' ? <DueForm busy={busy} onApply={(spec) => run('set_due', { spec })} /> : null}
      {form === 'position' ? <PositionForm busy={busy} onApply={(spec) => run('reposition', { spec })} /> : null}
      {form === 'forget' ? <ForgetForm busy={busy} n={cards.length} onApply={(reset) => run('forget', { reset_counts: reset })} /> : null}
      {error ? <p className="error-text">{error}</p> : null}
    </div>
  )
}

function Num({ id, label, value, onChange, min = 0, max = 36500 }: { id: string; label: string; value: number; onChange: (v: number) => void; min?: number; max?: number }) {
  return (
    <span className="numfield">
      <input id={id} aria-label={label} type="text" inputMode="numeric" value={String(value)}
        onChange={(e) => {
          const n = Number(e.target.value.replace(/[^\d]/g, '') || 0)
          onChange(Math.max(min, Math.min(max, n)))
        }} />
    </span>
  )
}

function Check({ label, checked, onChange }: { label: string; checked: boolean; onChange: (v: boolean) => void }) {
  return (
    <label className="row t-small c-ink">
      <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} />
      {label}
    </label>
  )
}

function FormRow({ children, onApply, busy, apply }: { children: ReactNode; onApply: () => void; busy: boolean; apply: string }) {
  return (
    <form className="browse-form" onSubmit={(e) => { e.preventDefault(); onApply() }}>
      {children}
      <button className="btn btn--solid btn--sm" disabled={busy}>{apply}</button>
    </form>
  )
}

function DueForm({ busy, onApply }: { busy: boolean; onApply: (spec: { min_days: number; max_days: number; reset_interval: boolean }) => void }) {
  const [min, setMin] = useState(1)
  const [max, setMax] = useState(1)
  const [reset, setReset] = useState(false)
  return (
    <FormRow busy={busy} apply="Set due date" onApply={() => onApply({ min_days: Math.min(min, max), max_days: Math.max(min, max), reset_interval: reset })}>
      <span className="t-small c-ink">Due in</span>
      <Num id="due-min" label="Due in at least, days" value={min} onChange={setMin} />
      <span className="t-small c-ink">to</span>
      <Num id="due-max" label="Due in at most, days" value={max} onChange={setMax} />
      <span className="t-small c-ink">days (0 is today)</span>
      <Check label="Also set the interval" checked={reset} onChange={setReset} />
    </FormRow>
  )
}

function PositionForm({ busy, onApply }: { busy: boolean; onApply: (spec: { start: number; step: number; randomize: boolean; seed: number; shift_existing: boolean }) => void }) {
  const [start, setStart] = useState(1)
  const [step, setStep] = useState(1)
  const [random, setRandom] = useState(false)
  const [shift, setShift] = useState(false)
  return (
    <FormRow busy={busy} apply="Reposition"
      onApply={() => onApply({ start: start - 1, step, randomize: random, seed: Math.floor(Math.random() * 2 ** 32), shift_existing: shift })}>
      <span className="t-small c-ink">Start at</span>
      <Num id="pos-start" label="Start position" value={start} min={1} onChange={setStart} />
      <span className="t-small c-ink">step</span>
      <Num id="pos-step" label="Step" value={step} min={1} onChange={setStep} />
      <Check label="Randomize order" checked={random} onChange={setRandom} />
      <Check label="Shift other new cards" checked={shift} onChange={setShift} />
    </FormRow>
  )
}

function ForgetForm({ busy, n, onApply }: { busy: boolean; n: number; onApply: (resetCounts: boolean) => void }) {
  const [reset, setReset] = useState(false)
  return (
    <FormRow busy={busy} apply={`Forget ${cardsWord(n)}`} onApply={() => onApply(reset)}>
      <span className="t-small c-ink">The cards become new again. Their review history stays.</span>
      <Check label="Also reset the review and lapse counts" checked={reset} onChange={setReset} />
    </FormRow>
  )
}
