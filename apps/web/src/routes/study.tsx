import { Link, createFileRoute, useNavigate } from '@tanstack/react-router'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { core, CoreCallError } from '../core/client'
import type {
  AllAnswers, AnswerResult, DueCounts, Grade, MediaSlot, QueueEntryKind, ShownCard, StudyFilter, StudyQueue, TypedComparison,
} from '../core/types'
import { CardBack, CardFace } from '../components/CardView'
import { fmtInt, fmtNext } from '../lib/format'
import { useMediaUrls, playList } from '../lib/media'

export const Route = createFileRoute('/study')({
  validateSearch: (s: Record<string, unknown>): { deck?: string } => ({
    deck: typeof s.deck === 'string' && s.deck ? s.deck : undefined,
  }),
  component: Study,
})

const GRADES: { g: Grade; key: keyof AllAnswers; label: string; cls: string }[] = [
  { g: 1, key: 'again', label: 'Again', cls: 'grade--again' },
  { g: 2, key: 'hard', label: 'Hard', cls: 'grade--hard' },
  { g: 3, key: 'good', label: 'Good', cls: 'grade--good' },
  { g: 4, key: 'easy', label: 'Easy', cls: 'grade--easy' },
]

const BADGE: Record<QueueEntryKind, [string, string]> = {
  new: ['badge--new', 'new'],
  learning: ['badge--learn', 'learning'],
  interday_learning: ['badge--learn', 'learning'],
  review: ['badge--review', 'review'],
}

interface Current {
  id: string
  kind: QueueEntryKind
  front: ShownCard
  back: ShownCard | null
  answers: AllAnswers | null
  shownAt: number
}

function Study() {
  const { deck } = Route.useSearch()
  const nav = useNavigate()
  const filter: StudyFilter = useMemo(() => (deck ? { decks: [deck] } : {}), [deck])
  const [cur, setCur] = useState<Current | null>(null)
  const [done, setDone] = useState(false)
  const [counts, setCounts] = useState<DueCounts | null>(null)
  const [revealed, setRevealed] = useState(false)
  const [typed, setTyped] = useState<Record<number, string>>({})
  const [results, setResults] = useState<Record<number, TypedComparison>>({})
  const [pressed, setPressed] = useState<Grade | null>(null)
  const [tally, setTally] = useState<[number, number, number, number]>([0, 0, 0, 0])
  const [error, setError] = useState<string | null>(null)
  const [undoable, setUndoable] = useState(false)
  const [deckTitle, setDeckTitle] = useState('')
  const busy = useRef(false)

  const show = useCallback(
    async (id: string | null, kind?: QueueEntryKind) => {
      setRevealed(false)
      setTyped({})
      setResults({})
      setPressed(null)
      if (!id) {
        setCur(null)
        setDone(true)
        return
      }
      const q = await core.run<StudyQueue>('queue', { filter })
      const entry = [...q.learning, ...q.main].find((e) => e.card_id === id)
      const front = await core.run<ShownCard>('render', { card: id, back: false })
      setDeckTitle(front.deck_title)
      setCounts(q.counts)
      setCur({ id, kind: kind ?? entry?.kind ?? 'new', front, back: null, answers: null, shownAt: Date.now() })
      setDone(false)
    },
    [filter],
  )

  const loadNext = useCallback(async () => {
    try {
      const id = await core.run<string | null>('next', { filter })
      await show(id)
      if (!id) setCounts((await core.run<StudyQueue>('queue', { filter })).counts)
    } catch (e) {
      setError(e instanceof CoreCallError ? e.message : String(e))
    }
  }, [filter, show])

  useEffect(() => {
    loadNext()
    if (deck) core.call<{ title: string }>('deck', { id: deck }).then((d) => setDeckTitle(d.title), () => {})
  }, [loadNext, deck])

  // Sync can bring new cards or change the current one: refresh when idle.
  useEffect(
    () =>
      core.onChanged((ops) => {
        if (ops.includes('sync') && !busy.current && (!cur || !revealed)) {
          if (!cur) loadNext()
          else core.run<StudyQueue>('queue', { filter }).then((q) => setCounts(q.counts), () => {})
        }
      }),
    [cur, revealed, loadNext, filter],
  )

  const reveal = useCallback(async () => {
    if (!cur || revealed || busy.current) return
    busy.current = true
    try {
      const [back, answers] = await Promise.all([
        core.run<ShownCard>('render', { card: cur.id, back: true }),
        core.run<AllAnswers>('preview', { card: cur.id }),
      ])
      const res: Record<number, TypedComparison> = {}
      for (const slot of back.card.typed ?? []) {
        if (slot.expected == null) continue
        res[slot.slot] = await core.run<TypedComparison>('compareTyped', { typed: typed[slot.slot] ?? '', expected: slot.expected })
      }
      setResults(res)
      setCur({ ...cur, back, answers })
      setRevealed(true)
      ;(document.activeElement as HTMLElement | null)?.blur?.()
    } catch (e) {
      setError(e instanceof CoreCallError ? e.message : String(e))
    } finally {
      busy.current = false
    }
  }, [cur, revealed, typed])

  const answer = useCallback(
    async (g: Grade) => {
      if (!cur || !revealed || busy.current) return
      busy.current = true
      setPressed(g)
      try {
        const r = await core.run<AnswerResult>('answer', {
          card: cur.id,
          grade: g,
          durationMs: Math.min(Date.now() - cur.shownAt, 60_000),
          filter,
        })
        setTally((t) => {
          const n = [...t] as typeof t
          n[g - 1]++
          return n
        })
        setUndoable(true)
        setCounts(r.counts)
        busy.current = false
        await show(r.next?.card_id ?? null, r.next?.kind)
      } catch (e) {
        setError(e instanceof CoreCallError ? e.message : String(e))
        busy.current = false
      }
    },
    [cur, revealed, filter, show],
  )

  const undo = useCallback(async () => {
    if (busy.current) return
    try {
      await core.run('undo')
      setUndoable(false)
      await loadNext()
    } catch (e) {
      const ce = e instanceof CoreCallError ? e.core : null
      if (ce?.kind === 'nothing_to_undo') setUndoable(false)
      else setError(e instanceof Error ? e.message : String(e))
    }
  }, [loadNext])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey) {
        if ((e.metaKey || e.ctrlKey) && e.key === 'z' && !(e.target as HTMLElement).closest('input, textarea')) {
          e.preventDefault()
          undo()
        }
        return
      }
      if (document.querySelector('.scrim')) return
      const t = e.target as HTMLElement
      const inTyped = t.closest('[data-typed]')
      if (inTyped) {
        if (e.key === 'Enter') {
          e.preventDefault()
          reveal()
        }
        return
      }
      if (t.closest('input, textarea, select')) return
      if ((e.key === ' ' || e.key === 'Enter') && t.closest('button, a, summary')) return
      if (e.key === ' ' || e.key === 'Enter') {
        e.preventDefault()
        if (!revealed) reveal()
        else answer(3)
        return
      }
      if (revealed && ['1', '2', '3', '4'].includes(e.key)) {
        e.preventDefault()
        answer(Number(e.key) as Grade)
        return
      }
      if (e.key === 'e' && cur) nav({ to: '/edit/$key', params: { key: cur.front.note_key } })
      if (e.key === 'z') undo()
      if (e.key === 'r' && cur) replay()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  })

  const shown = revealed && cur?.back ? cur.back : cur?.front
  const urls = useMediaUrls(shown?.media)

  // Autoplay (DECK §11 Rendering): front media when the card appears, the
  // newly visible media on the reveal.
  const replay = () => {
    if (shown) playList(shown.card.autoplay ?? [], urls)
  }
  const autoKey = shown && shown.autoplay ? `${shown.card_id}:${shown.card.side}` : null
  const played = useRef<string | null>(null)
  useEffect(() => {
    if (!autoKey || played.current === autoKey || !shown) return
    const list = shown.card.autoplay ?? []
    if (list.length && list.every((p) => urls[p.src] || !shown.media[p.src]?.available)) {
      played.current = autoKey
      playList(list, urls)
    }
  }, [autoKey, shown, urls])

  const onPlay = (m: MediaSlot) => playList([{ key: m.key, kind: m.kind, src: m.src }], urls)

  const left = counts ? counts.new + counts.learning + counts.review : 0
  const answered = tally.reduce((a, b) => a + b, 0)
  const title = deckTitle || (deck ? deck : 'All decks')

  if (error) {
    return (
      <main className="main">
        <div className="notice notice--error"><span className="error-text">{error}</span></div>
        <Link to="/" className="btn">Back to decks</Link>
      </main>
    )
  }

  if (done) {
    return (
      <main className="main">
        <div className="page-head"><h1 className="t-title">{title}</h1></div>
        <div className="empty">
          <p className="t-heading" style={{ margin: 0 }}>Done for now.</p>
          <p className="t-body" style={{ margin: 0 }}>
            {answered ? `${fmtInt(answered)} cards answered this session. ` : ''}
            {counts && counts.learning ? `${counts.learning} learning cards come back soon.` : 'Nothing else is due today.'}
          </p>
          <div className="row">
            <Link to="/" className="btn btn--solid">Back to decks</Link>
            {undoable ? <button className="btn btn--ghost" onClick={undo}>Undo last answer</button> : null}
          </div>
        </div>
      </main>
    )
  }

  if (!cur || !shown) return <main className="main"><p className="t-meta">Loading…</p></main>

  const [badgeCls, badgeText] = BADGE[cur.kind]
  const p = {
    media: shown.media,
    typed,
    onTyped: (slot: number, v: string) => setTyped((t) => ({ ...t, [slot]: v })),
    results,
    urls,
    onPlay,
  }
  const n = 60
  const on = answered + left ? Math.round((answered / (answered + left)) * n) : 0

  return (
    <main className="main">
      <div className="study">
        <div className="study__bar">
          <div className="study__head">
            <span className="session__count">{fmtInt(answered)} <small>/ {fmtInt(answered + left)}</small></span>
            <div className="counts counts--lg" aria-label="Cards left">
              <div className="counts__row">
                <span className={counts?.new ? `c-new${cur.kind === 'new' ? ' is-current' : ''}` : 'c-zero'}>{fmtInt(counts?.new ?? 0)}</span>
                <span className={counts?.learning ? `c-learn${cur.kind.includes('learning') ? ' is-current' : ''}` : 'c-zero'}>{fmtInt(counts?.learning ?? 0)}</span>
                <span className={counts?.review ? `c-review${cur.kind === 'review' ? ' is-current' : ''}` : 'c-zero'}>{fmtInt(counts?.review ?? 0)}</span>
              </div>
            </div>
          </div>
          <div className="meter" role="progressbar" aria-valuemin={0} aria-valuemax={answered + left} aria-valuenow={answered} aria-label="Session">
            {Array.from({ length: n }, (_, i) => <i key={i} className={i < on ? 'on' : undefined} />)}
          </div>
        </div>

        <article className={`card${revealed ? ' is-revealed' : ''}`} aria-label={revealed ? 'Flashcard, answer shown' : 'Flashcard, front'} aria-live="polite">
          <header className="card__bar">
            <span className="legend">{shown.deck_title}</span>
            <span className={`badge ${badgeCls}`}><i className="led" />{badgeText}</span>
          </header>
          <div className="card__face">
            <CardFace tree={shown.card} front={cur.front.card} {...p} />
            {revealed && cur.back ? (
              <div className="card__back">
                <CardBack tree={cur.back.card} {...p} />
              </div>
            ) : null}
          </div>
        </article>

        <div className="study__dock">
        {!revealed ? (
          <div className="study__actions">
            <button className="btn btn--solid btn--xl btn--answer" onClick={reveal} aria-keyshortcuts="Space">
              <span>Show answer</span><kbd className="kbd" aria-hidden="true">Space</kbd>
            </button>
          </div>
        ) : (
          <div className="grades" role="group" aria-label="Grade">
            {GRADES.map(({ g, key, label, cls }) => {
              const ivl = cur.answers ? fmtNext(cur.answers[key].schedule) : ''
              return (
                <button
                  key={g}
                  className={`grade ${cls}${pressed === g ? ' is-pressed' : ''}`}
                  onClick={() => answer(g)}
                  aria-keyshortcuts={String(g)}
                  aria-label={`${label}, ${ivl}`}
                >
                  <span className="grade__key" aria-hidden="true">{g}</span>
                  <span className="grade__label">{label}</span>
                  <span className="grade__ivl">{ivl}</span>
                </button>
              )
            })}
          </div>
        )}
        </div>

        <div className="study__tools">
          <span className="hint-side">
            <Link to="/edit/$key" params={{ key: cur.front.note_key }} className="btn btn--ghost btn--sm">Edit note</Link>
            <kbd className="kbd" aria-hidden="true">E</kbd>
          </span>
          {(shown.card.autoplay?.length ?? 0) > 0 ? (
            <span className="hint-side">
              <button className="btn btn--ghost btn--sm" onClick={replay}>Replay</button>
              <kbd className="kbd" aria-hidden="true">R</kbd>
            </span>
          ) : null}
          <span className="hint-side">
            <button className="btn btn--ghost btn--sm" onClick={undo} disabled={!undoable}>Undo</button>
            <kbd className="kbd" aria-hidden="true">Z</kbd>
          </span>
        </div>
      </div>
    </main>
  )
}
