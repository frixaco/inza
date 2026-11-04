import { Link, createFileRoute, useNavigate } from '@tanstack/react-router'
import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { core } from '../core/client'
import { CoreCallError, errorMessage } from '../core/errors'
import type {
  AllAnswers, AnswerResult, DeckView, DueCounts, Grade, QueueEntry, MediaSlot, QueueEntryKind, ShownCard, StudyFilter, StudyQueue, TypedComparison,
} from '../core/types'
import { CardBack, CardFace } from '../components/CardView'
import { fmtInt, fmtNext, fmtSecs, undoText } from '../lib/format'
import { screenUndo, useUndoLabel } from '../core/hooks'
import { useMediaUrls, playList } from '../lib/media'
import { nextOf } from '../lib/queue'
import { Meter } from '../components/Meter'
import { DismissibleNotice, ErrorNotice } from '../components/Notice'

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
  /** Answers of this session, so undo can take them back one by one. */
  const [answered, setAnswered] = useState(0)
  const [error, setError] = useState<string | null>(null)
  const [deckTitle, setDeckTitle] = useState('')
  const [notice, setNotice] = useState<string | null>(null)
  const busy = useRef(false)
  /** Counts card loads and reveals; a load applies only if it is the last. */
  const gen = useRef(0)

  /** The back and the grade intervals of the card on show, loaded while
   *  the learner reads the front (the worker is idle then), so the reveal
   *  does not wait for the core. */
  const ahead = useRef<{ id: string; at: number; p: Promise<[ShownCard, AllAnswers]> } | null>(null)

  /** Shows the queue entry that `pick` gives (null: nothing left), with
   *  its counts. */
  const show = useCallback(async (pick: () => Promise<[QueueEntry | null, DueCounts]>) => {
    // Load first, then switch in one render: the previous card must never
    // show as a front that Space could reveal and grade again. A newer
    // action (a reveal, an answer, another load) wins over this one.
    const g = ++gen.current
    const [entry, counts] = await pick()
    const front = entry ? await core.run<ShownCard>('render', { card: entry.card_id, back: false }) : null
    if (g !== gen.current) return
    setRevealed(false)
    setTyped({})
    setResults({})
    setPressed(null)
    setCounts(counts)
    setCur(entry && front ? { id: entry.card_id, kind: entry.kind, front, back: null, answers: null, shownAt: performance.now() } : null)
    setDone(!entry)
    if (entry && front) {
      const p = Promise.all([
        core.run<ShownCard>('render', { card: entry.card_id, back: true }),
        core.run<AllAnswers>('preview', { card: entry.card_id }),
      ])
      p.catch(() => {}) // the reveal loads again
      ahead.current = { id: entry.card_id, at: performance.now(), p }
    }
  }, [])

  // Any change (a sync, an edit in another tab) may change the back.
  useEffect(() => core.onChanged(() => (ahead.current = null)), [])

  /** The queue and its next card in one core call (`next_card` builds the
   *  same queue again; at 20 000 cards each build takes most of a second). */
  const loadNext = useCallback(async () => {
    try {
      await show(async () => {
        const q = await core.run<StudyQueue>('queue', { filter })
        return [nextOf(q), q.counts]
      })
    } catch (e) {
      setError(errorMessage(e))
    }
  }, [filter, show])

  useEffect(() => {
    loadNext()
  }, [loadNext])

  // Done for now, with learning cards due later today: say so, and show
  // the first one when `nextOf` would pick it (its due time less the
  // learn-ahead time).
  const [later, setLater] = useState<{ n: number; at: number } | null>(null)
  useEffect(() => {
    setLater(null)
    if (!done) return
    let live = true
    let timer: ReturnType<typeof setTimeout> | undefined
    core.run<StudyQueue>('queue', { filter }).then((q) => {
      const due = q.learning[0]?.due_ms
      if (!live || due == null) return
      setLater({ n: q.learning.length, at: due })
      timer = setTimeout(loadNext, Math.max(0, due - q.learn_ahead_secs * 1000 - Date.now()))
    }, () => {})
    return () => {
      live = false
      clearTimeout(timer)
    }
  }, [done, counts, filter, loadNext])

  useEffect(() => {
    if (!deck) return
    core.call<DeckView>('deck', { id: deck }).then((d) => setDeckTitle(d.title), () => {})
  }, [deck])

  // Sync can bring new cards or change counts: refresh unless the learner
  // is looking at an answer.
  useEffect(
    () =>
      core.onChanged((ops) => {
        if (!ops.includes('sync') || busy.current || revealed) return
        if (!cur) loadNext()
        else core.run<StudyQueue>('queue', { filter }).then((q) => setCounts(q.counts), () => {})
      }),
    [cur, revealed, loadNext, filter],
  )

  const reveal = useCallback(async () => {
    if (!cur || revealed || busy.current) return
    busy.current = true
    ++gen.current
    try {
      // The prefetched back, unless something changed since (a change
      // reloads the card) or the intervals are old (they count from now).
      const a = ahead.current
      const fresh = a && a.id === cur.id && performance.now() - a.at < 60_000 ? await a.p.catch(() => null) : null
      const [back, answers] = fresh ?? await Promise.all([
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
      setError(errorMessage(e))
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
          durationMs: Math.round(Math.min(performance.now() - cur.shownAt, 60_000)),
          filter,
        })
        setAnswered((n) => n + 1)
        setNotice(r.suspended ? 'That card is a leech: it was suspended. Edit it or unsuspend it in its note.' : r.leeched ? 'That card is a leech: it was tagged leech. Rewriting it often helps.' : null)
        await show(async () => [r.next, r.counts])
      } catch (e) {
        setError(errorMessage(e))
      } finally {
        busy.current = false
      }
    },
    [cur, revealed, filter, show],
  )

  // Undo takes back the last change, which is usually the last answer; the
  // button names it.
  const undoLabel = useUndoLabel()
  const undo = useCallback(async () => {
    if (busy.current || !undoLabel) return
    busy.current = true
    try {
      const label = await core.run<string>('undo')
      if (label === 'Answer') setAnswered((n) => Math.max(0, n - 1))
      setNotice(label === 'Answer' ? null : `Undone: ${label}.`)
      await loadNext()
    } catch (e) {
      if (!(e instanceof CoreCallError && e.core.kind === 'nothing_to_undo')) setError(errorMessage(e))
    } finally {
      busy.current = false
    }
  }, [loadNext, undoLabel])
  useEffect(() => {
    screenUndo.current = undo
    return () => {
      if (screenUndo.current === undo) screenUndo.current = null
    }
  }, [undo])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // ⌘Z goes through the app root (screenUndo).
      if (e.metaKey || e.ctrlKey || e.altKey) return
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
  const [urls, mediaSettled] = useMediaUrls(shown?.media)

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
    if (list.length && mediaSettled) {
      played.current = autoKey
      playList(list, urls)
    }
  }, [autoKey, shown, urls, mediaSettled])

  const onPlay = (m: MediaSlot) => playList([{ key: m.key, kind: m.kind, src: m.src }], urls)

  const title = deckTitle || deck || 'All decks'

  if (error) {
    return (
      <main className="main">
        <ErrorNotice error={error} />
        <Link to="/" className="btn">Back to decks</Link>
      </main>
    )
  }

  if (done) {
    return (
      <main className="main">
        <div className="page-head"><h1 className="t-title">{title}</h1></div>
        {notice ? <DismissibleNotice onClose={() => setNotice(null)}>{notice}</DismissibleNotice> : null}
        <div className="empty">
          <p className="t-heading" style={{ margin: 0 }}>Done for now.</p>
          <p className="t-body" style={{ margin: 0 }}>
            {answered ? `${fmtInt(answered)} card${answered === 1 ? '' : 's'} answered this session. ` : ''}
            {later
              ? `${later.n === 1 ? '1 learning card comes' : `${fmtInt(later.n)} learning cards come`} back today, the next in ${fmtSecs((later.at - Date.now()) / 1000)}.`
              : 'Nothing else is due today.'}
          </p>
          <div className="row">
            <Link to="/" className="btn btn--solid">Back to decks</Link>
            {undoLabel ? <button className="btn btn--ghost" onClick={undo}>{undoText(undoLabel)}</button> : null}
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

  return (
    <main className="main">
      <div className="study">
        <SessionBar answered={answered} counts={counts} kind={cur.kind} />

        {notice ? <DismissibleNotice onClose={() => setNotice(null)}>{notice}</DismissibleNotice> : null}

        <article className={`card${revealed ? ' is-revealed' : ''}`} aria-label={revealed ? 'Flashcard, answer shown' : 'Flashcard, front'} aria-live="polite">
          <header className="card__bar">
            <span className="legend">{shown.deck_title} · {shown.note_key.slice(shown.note_key.indexOf(':') + 1)}</span>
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
          <GradeBar answers={cur.answers} pressed={pressed} onGrade={answer} />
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
            <button className="btn btn--ghost btn--sm" onClick={undo} disabled={!undoLabel}>{undoLabel ? undoText(undoLabel) : 'Undo'}</button>
            <kbd className="kbd" aria-hidden="true">Z</kbd>
          </span>
        </div>
      </div>
    </main>
  )
}

/** Answers so far, the cards left per queue (the current one marked) and
 *  the session meter (design system B.5, B.6). */
function SessionBar({ answered, counts, kind }: { answered: number; counts: DueCounts | null; kind: QueueEntryKind }) {
  const left = counts ? counts.new + counts.learning + counts.review : 0
  const count = (n: number | undefined, cls: string, current: boolean) => (
    <span className={n ? `${cls}${current ? ' is-current' : ''}` : 'c-zero'}>{fmtInt(n ?? 0)}</span>
  )
  return (
    <div className="study__bar">
      <div className="study__head">
        <span className="session__count">{fmtInt(answered)} <small>/ {fmtInt(answered + left)}</small></span>
        <div className="counts counts--lg" role="group" aria-label={`Cards left: ${fmtInt(counts?.new ?? 0)} new, ${fmtInt(counts?.learning ?? 0)} learning, ${fmtInt(counts?.review ?? 0)} due`}>
          <div className="counts__row">
            {count(counts?.new, 'c-new', kind === 'new')}
            {count(counts?.learning, 'c-learn', kind.includes('learning'))}
            {count(counts?.review, 'c-review', kind === 'review')}
          </div>
        </div>
      </div>
      <Meter done={answered} left={left} cells={60} label="Session" />
    </div>
  )
}

/** The four grade buttons with their next intervals (design system B.3). */
function GradeBar({ answers, pressed, onGrade }: { answers: AllAnswers | null; pressed: Grade | null; onGrade: (g: Grade) => void }) {
  return (
    <div className="grades" role="group" aria-label="Grade">
      {GRADES.map(({ g, key, label, cls }) => {
        const ivl = answers ? fmtNext(answers[key].schedule) : ''
        return (
          <button
            key={g}
            className={`grade ${cls}${pressed === g ? ' is-pressed' : ''}`}
            onClick={() => onGrade(g)}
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
  )
}
