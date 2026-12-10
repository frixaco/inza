import { Link, createFileRoute, useBlocker, useRouter } from '@tanstack/react-router'
import { useEffect, useRef, useState } from 'react'
import { core } from '../core/client'
import { coreError, errorMessage } from '../core/errors'
import { useCore } from '../core/hooks'
import type { CoreError, Note, NoteView, Part } from '../core/types'
import { nextClozeId } from '../lib/cloze'
import { fmtInt, isMac, variantName } from '../lib/format'
import { ErrorNotice } from '../components/Notice'

export const Route = createFileRoute('/edit/$key')({ component: Edit })

interface FieldSpec {
  field: string
  label: string
  hint?: string
  required?: boolean
}

/** The content fields of each note type, in the order of DECK_DESIGN §8. */
const FIELDS: Record<string, FieldSpec[]> = {
  prompt_response: [
    { field: 'prompt', label: 'Prompt', required: true },
    { field: 'answer', label: 'Answer', required: true },
    { field: 'hint', label: 'Hint', hint: 'Shown before the answer when you ask for it' },
    { field: 'reverse', label: 'Reverse card', hint: 'Adds a card that asks the other way: this text on its front' },
    { field: 'personal', label: 'Personal notes', hint: 'Your own notes, shown last on the back' },
  ],
  cloze: [
    { field: 'text', label: 'Text', required: true, hint: 'Select words and choose Make cloze to hide them' },
    { field: 'extra', label: 'Extra', hint: 'Shown on the back' },
    { field: 'personal', label: 'Personal notes', hint: 'Your own notes, shown last on the back' },
  ],
  occlusion: [
    { field: 'prompt', label: 'Prompt' },
    { field: 'extra', label: 'Extra', hint: 'Shown on the back' },
    { field: 'personal', label: 'Personal notes', hint: 'Your own notes, shown last on the back' },
  ],
}

/** The colors a deck may use (DECK_DESIGN §6 Color). */
const COLORS = ['red', 'orange', 'yellow', 'green', 'blue', 'purple', 'gray']

const TYPE_NAME: Record<string, string> = { prompt_response: 'Prompt and answer', cloze: 'Cloze', occlusion: 'Image occlusion' }

interface CardInfo {
  id: string
  variant: string
  suspended: boolean
  status: string
}

/** The note as it is saved: empty optional fields are left out. */
function cleaned(note: Note, tags: string): Note {
  const out: Note = { ...note, tags: tags.split(/[\s,]+/).filter(Boolean) }
  for (const { field, required } of FIELDS[note.type] ?? []) {
    const parts = (out[field] as Part[] | undefined)?.filter((p) => (p.html ?? '').trim() || p.media?.length)
    if (!required && !parts?.length) delete out[field]
    else if (parts) out[field] = parts
  }
  if (typeof out.typed === 'string' && !out.typed.trim()) delete out.typed
  if (!out.tags?.length) delete out.tags
  return out
}

function Edit() {
  const { key } = Route.useParams()
  const router = useRouter()
  // Read again after an undo (⌘Z, the palette), unless the learner is
  // typing an edit.
  const dirtyRef = useRef(false)
  const loaded = useCore(() => core.call<NoteView>('note', { key }), [key], (ops) => ops.includes('undo') && !dirtyRef.current)
  const [note, setNote] = useState<Note | null>(null)
  const [tags, setTags] = useState('')
  const [base, setBase] = useState('')
  const [error, setError] = useState<CoreError | null>(null)
  const [result, setResult] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const areas = useRef(new Map<string, HTMLTextAreaElement>())
  /** Set when the note is gone, so leaving does not ask about edits. */
  const deleted = useRef(false)

  useEffect(() => {
    const v = loaded.data
    if (!v) return
    const t = (v.note.tags ?? []).join(' ')
    setNote(structuredClone(v.note))
    setTags(t)
    setBase(JSON.stringify(cleaned(v.note, t)))
  }, [loaded.data])

  const dirty = note != null && JSON.stringify(cleaned(note, tags)) !== base
  dirtyRef.current = dirty

  useBlocker({
    shouldBlockFn: () => !deleted.current && dirty && !window.confirm('Leave without saving your changes?'),
    enableBeforeUnload: () => !deleted.current && dirty,
  })

  const setPart = (field: string, i: number, html: string) => {
    setResult(null)
    setNote((n) => {
      if (!n) return n
      const parts = [...((n[field] as Part[] | undefined) ?? [{}])]
      parts[i] = { ...parts[i], html }
      return { ...n, [field]: parts }
    })
  }

  const save = async () => {
    if (!note || busy || !dirty) return
    setBusy(true)
    setError(null)
    const out = cleaned(note, tags)
    try {
      const ch = await core.call<{ new: string[]; archived: string[]; deleted: string[]; restored: string[] }>('edit_note', { key, note: out })
      setBase(JSON.stringify(out))
      const said = [
        ch.new.length ? `${fmtInt(ch.new.length)} new card${ch.new.length > 1 ? 's' : ''}` : '',
        ch.restored.length ? `${fmtInt(ch.restored.length)} restored` : '',
        ch.archived.length ? `${fmtInt(ch.archived.length)} archived with their history` : '',
        ch.deleted.length ? `${fmtInt(ch.deleted.length)} removed` : '',
      ].filter(Boolean)
      setResult(said.length ? `Saved: ${said.join(', ')}.` : 'Saved.')
    } catch (e) {
      setError(coreError(e))
    } finally {
      setBusy(false)
    }
  }

  /** Archives or restores the note (DECK_DESIGN §11 Cards: archived cards
   *  keep their identity, schedule and history). */
  const setStatus = async (op: 'archive_note' | 'restore_note') => {
    setBusy(true)
    setError(null)
    setResult(null)
    try {
      await core.call(op, { key })
      loaded.reload()
    } catch (e) {
      setError(coreError(e))
    } finally {
      setBusy(false)
    }
  }

  /** Wraps the selected text of a part in `open`…`</span>`, so learners
   *  make clozes and colors without writing markup (DECK_DESIGN §11
   *  Authoring help). */
  const wrapSelection = (field: string, i: number, open: string, empty: string) => {
    const el = areas.current.get(`${field}-${i}`)
    if (!el) return
    const { selectionStart: a, selectionEnd: b, value } = el
    if (a === b) {
      setError({ kind: 'invalid', message: empty })
      return
    }
    setError(null)
    setPart(field, i, value.slice(0, a) + open + value.slice(a, b) + '</span>' + value.slice(b))
    requestAnimationFrame(() => {
      el.focus()
      el.setSelectionRange(a + open.length, b + open.length)
    })
  }

  const makeCloze = (i: number) => {
    const html = ((note?.text as Part[] | undefined) ?? []).map((p) => p.html ?? '')
    wrapSelection('text', i, `<span data-cloze="${nextClozeId(html)}">`, 'Select the words to hide first.')
  }

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
        e.preventDefault()
        save()
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  })

  if (loaded.error) {
    return (
      <main className="main">
        <ErrorNotice error={loaded.error.kind === 'not_found' ? 'This note does not exist any more.' : loaded.error} />
        <Link to="/browse" className="btn">Browse</Link>
      </main>
    )
  }
  const view = loaded.data
  if (!view || !note) return <main className="main"><p className="t-meta">Loading…</p></main>
  if (view.status === 'deleted') {
    return (
      <main className="main">
        <ErrorNotice error="This note does not exist any more. A later import of its deck does not add it back without asking." />
        <Link to="/browse" className="btn">Browse</Link>
      </main>
    )
  }
  const archived = view.status === 'archived'

  return (
    <main className="main">
      <div className="page-head">
        <h1 className="t-title">Edit note</h1>
        <span className="badge badge--neutral">{TYPE_NAME[note.type] ?? note.type}</span>
      </div>
      <span className="t-meta">{view.deck_id} · <span className="mono">{view.note_id}</span></span>

      {archived ? (
        <div className="notice" role="status">
          <span className="badge badge--suspended">archived</span>
          <span className="t-small c-ink grow">This note is in the archive. Its cards keep their history and are not studied. Restore it to study and edit it again.</span>
          <button className="btn btn--sm" onClick={() => setStatus('restore_note')} disabled={busy}>Restore note</button>
        </div>
      ) : null}

      {error ? <ErrorNotice error={error} /> : null}

      <div className="stack" style={{ gap: 20 }}>
        {(FIELDS[note.type] ?? []).map(({ field, label, hint, required }) => {
          const parts = (note[field] as Part[] | undefined) ?? [{}]
          // An archived note is read-only: an empty optional field shows nothing.
          if (archived && !required && !parts.some((p) => (p.html ?? '').trim() || p.media?.length)) return null
          return parts.map((p, i) => {
            const id = `f-${field}-${i}`
            return (
              <div key={id} className="editor-field">
                <div className="editor-field__head">
                  <label htmlFor={id} className="setting__name">
                    {label}{parts.length > 1 ? ` · ${p.label ?? `part ${i + 1}`}` : p.label ? ` · ${p.label}` : ''}
                  </label>
                  {!required && !archived ? <span className="t-meta">Optional</span> : null}
                  {archived ? null : (
                    <span className="row editor-field__tool">
                      {field === 'text' && note.type === 'cloze' ? (
                        <button type="button" className="btn btn--sm" onMouseDown={(e) => e.preventDefault()} onClick={() => makeCloze(i)}>Make cloze</button>
                      ) : null}
                      <label className="field field--select field--sm">
                        <select
                          aria-label={`Color for ${label}${parts.length > 1 ? ` part ${i + 1}` : ''}`}
                          value=""
                          onChange={(e) => wrapSelection(field, i, `<span style="color: ${e.target.value}">`, 'Select the words to color first.')}
                        >
                          <option value="" disabled>Color</option>
                          {COLORS.map((c) => <option key={c} value={c}>{c}</option>)}
                        </select>
                      </label>
                    </span>
                  )}
                </div>
                {hint && i === 0 ? <span className="setting__hint">{hint}</span> : null}
                <textarea
                  id={id}
                  ref={(el) => {
                    if (el) areas.current.set(`${field}-${i}`, el)
                    else areas.current.delete(`${field}-${i}`)
                  }}
                  className="textarea"
                  readOnly={archived}
                  value={p.html ?? ''}
                  lang={p.language ?? note.language}
                  spellCheck={false}
                  onChange={(e) => setPart(field, i, e.target.value)}
                />
                {p.media?.length ? <span className="t-meta">{fmtInt(p.media.length)} media file{p.media.length > 1 ? 's' : ''} kept with this part</span> : null}
              </div>
            )
          })
        })}
        {note.type === 'prompt_response' && (!archived || (typeof note.typed === 'string' && note.typed.trim())) ? (
          <div className="editor-field">
            <div className="editor-field__head">
              <label htmlFor="f-typed" className="setting__name">Typed answer</label>
              <span className="t-meta">Optional</span>
            </div>
            <span className="setting__hint">You type this before the reveal on the forward card</span>
            <label className="field">
              <input id="f-typed" readOnly={archived} value={typeof note.typed === 'string' ? note.typed : ''} onChange={(e) => { setResult(null); setNote({ ...note, typed: e.target.value }) }} />
            </label>
          </div>
        ) : null}
        {archived && !tags.trim() ? null : <div className="editor-field">
          <div className="editor-field__head"><label htmlFor="f-tags" className="setting__name">Tags</label><span className="t-meta">Optional</span></div>
          <span className="setting__hint">Separated by spaces. Use / for levels, such as jlpt/n5</span>
          <label className="field"><input id="f-tags" readOnly={archived} value={tags} spellCheck={false} onChange={(e) => { setResult(null); setTags(e.target.value) }} /></label>
        </div>}
        {archived ? null : <p className="t-small">Fields take plain text or simple HTML: <span className="mono">&lt;b&gt;</span>, <span className="mono">&lt;mark&gt;</span>, <span className="mono">&lt;ruby&gt;</span>, lists, tables and MathML. Inza rejects anything else and says how to fix it.</p>}

        <div className="row editor-actions">
          {archived ? null : (
            <span className="hint-side">
              <button className="btn btn--solid" onClick={save} disabled={busy || !dirty}>Save</button>
              <kbd className="kbd" aria-hidden="true">{isMac ? '⌘↵' : 'Ctrl ↵'}</kbd>
            </span>
          )}
          <button className="btn btn--ghost" onClick={() => router.history.back()}>Back</button>
          {result ? <span className="t-meta c-good" role="status">{result}</span> : dirty ? <span className="t-meta">Not saved</span> : null}
        </div>
      </div>

      {archived ? null : <Cards noteKey={key} type={note.type} />}

      {archived ? null : (
        <section className="section">
          <div className="section__head"><span className="legend legend--ink">Archive or delete</span></div>
          <p className="t-small">
            Archive keeps the note and the history of its cards, out of study, until you restore it.
            Delete keeps only the history of the cards you answered. A later import of the deck does not add a deleted note back without asking.
          </p>
          <div className="row">
            <button className="btn" onClick={() => setStatus('archive_note')} disabled={busy}>Archive note</button>
            <DeleteNote noteKey={key} onDone={() => { deleted.current = true; router.history.back() }} />
          </div>
        </section>
      )}
    </main>
  )
}

function Cards({ noteKey, type }: { noteKey: string; type: string }) {
  const cards = useCore(
    () => core.call<CardInfo[]>('note_cards', { key: noteKey }),
    [noteKey],
    (ops) => ops.includes('sync') || ops.includes('call:suspend') || ops.includes('call:edit_note'),
  )
  const [error, setError] = useState<string | null>(null)
  const live = cards.data?.filter((c) => c.status === 'live') ?? []
  if (!live.length) return null
  const suspend = async (c: CardInfo) => {
    setError(null)
    try {
      await core.call('suspend', { cards: [c.id], suspended: !c.suspended })
    } catch (e) {
      setError(errorMessage(e))
    }
  }
  return (
    <section className="section">
      <div className="section__head"><span className="legend legend--ink">Cards</span><span className="legend">Suspended cards are not studied</span></div>
      <div className="settings">
        {live.map((c) => (
          <div key={c.id} className="setting setting--switch">
            <div className="setting__text"><span className="setting__name" id={`card-${c.id}`}>{variantName(type, c.variant)}</span></div>
            <span className="t-meta">{c.suspended ? 'Suspended' : 'Active'}</span>
            <button type="button" className="switch" role="switch" aria-checked={!c.suspended} aria-labelledby={`card-${c.id}`} onClick={() => suspend(c)} />
          </div>
        ))}
      </div>
      {error ? <p className="error-text">{error}</p> : null}
    </section>
  )
}

/** A danger button that asks once more on the first click (design system B.1). */
function DeleteNote({ noteKey, onDone }: { noteKey: string; onDone: () => void }) {
  const [armed, setArmed] = useState(false)
  const [error, setError] = useState<string | null>(null)
  useEffect(() => {
    if (!armed) return
    const t = setTimeout(() => setArmed(false), 4000)
    return () => clearTimeout(t)
  }, [armed])
  const run = async () => {
    if (!armed) return setArmed(true)
    try {
      await core.call('delete_note', { key: noteKey })
      onDone()
    } catch (e) {
      setArmed(false)
      setError(errorMessage(e))
    }
  }
  return (
    <>
      <button className={`btn btn--danger${armed ? ' is-confirm' : ''}`} onClick={run} onBlur={() => setArmed(false)}>
        {armed ? 'Delete this note?' : 'Delete note'}
      </button>
      {error ? <span className="error-text">{error}</span> : null}
    </>
  )
}
