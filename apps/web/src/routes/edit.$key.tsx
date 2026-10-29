import { Link, createFileRoute, useRouter } from '@tanstack/react-router'
import { useEffect, useState } from 'react'
import { core, CoreCallError } from '../core/client'
import type { CoreError, Note, NoteView, Part } from '../core/types'
import { isMac } from '../lib/format'

export const Route = createFileRoute('/edit/$key')({ component: Edit })

/** Content fields per note type, in DECK §8 order; `true` = required. */
const FIELDS: Record<string, [string, boolean][]> = {
  prompt_response: [['prompt', true], ['answer', true], ['hint', false], ['reverse', false], ['personal', false]],
  cloze: [['text', true], ['extra', false], ['personal', false]],
  occlusion: [['prompt', false], ['extra', false], ['personal', false]],
}

function Edit() {
  const { key } = Route.useParams()
  const router = useRouter()
  const [view, setView] = useState<NoteView | null>(null)
  const [note, setNote] = useState<Note | null>(null)
  const [tags, setTags] = useState('')
  const [error, setError] = useState<CoreError | null>(null)
  const [saved, setSaved] = useState(false)
  const [busy, setBusy] = useState(false)

  useEffect(() => {
    core.call<NoteView>('note', { key }).then(
      (v) => {
        setView(v)
        setNote(structuredClone(v.note))
        setTags((v.note.tags ?? []).join(' '))
      },
      (e) => setError(e instanceof CoreCallError ? e.core : { kind: 'internal', message: String(e) }),
    )
  }, [key])

  const setPart = (field: string, i: number, patch: Partial<Part>) => {
    setSaved(false)
    setNote((n) => {
      if (!n) return n
      const parts = [...(((n[field] as Part[] | undefined) ?? [{}]))]
      parts[i] = { ...parts[i], ...patch }
      return { ...n, [field]: parts }
    })
  }

  const save = async () => {
    if (!note) return
    setBusy(true)
    setError(null)
    const out: Note = { ...note, tags: tags.split(/[\s,]+/).filter(Boolean) }
    // Optional fields that are left empty are removed.
    for (const [f, req] of FIELDS[note.type] ?? []) {
      const parts = (out[f] as Part[] | undefined)?.filter((p) => (p.html ?? '').trim() || p.media?.length)
      if (!req && (!parts || parts.length === 0)) delete out[f]
      else if (parts) out[f] = parts
    }
    if (note.type === 'prompt_response' && typeof out.typed === 'string' && !out.typed.trim()) delete out.typed
    try {
      await core.call('edit_note', { key, note: out })
      setSaved(true)
    } catch (e) {
      setError(e instanceof CoreCallError ? e.core : { kind: 'internal', message: String(e) })
    } finally {
      setBusy(false)
    }
  }

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
        e.preventDefault()
        save()
      } else if (e.key === 'Escape') router.history.back()
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  })

  return (
    <main className="main">
      <div className="page-head">
        <h1 className="t-title">Edit note</h1>
        {view ? <span className="badge badge--neutral">{view.note.type.replace('_', ' ')}</span> : null}
      </div>
      {view ? <span className="mono c-ink-3">{view.deck_id} · {view.note_id}</span> : null}
      {error ? (
        <div className="notice notice--error" role="alert">
          <div className="stack">
            <span className="error-text">{error.message}</span>
            {error.problems?.map((p, i) => (
              <span key={i} className="t-small">{p.field ? <span className="mono">{p.field}: </span> : null}{p.message}{p.fix ? <span className="mono c-good"> → {p.fix}</span> : null}</span>
            ))}
          </div>
        </div>
      ) : null}
      {note ? (
        <div className="stack" style={{ gap: 20 }}>
          {(FIELDS[note.type] ?? []).map(([f, req]) => {
            const parts = ((note[f] as Part[] | undefined) ?? [{}])
            return (
              <div key={f} className="editor-field">
                {parts.map((p, i) => (
                  <div key={i} className="editor-field">
                    <label htmlFor={`f-${f}-${i}`}>
                      <span className="legend legend--ink">{f}{parts.length > 1 ? ` [${i}]` : ''}</span>
                      {p.label ? <span className="legend">{p.label}</span> : null}
                      {!req ? <span className="legend">optional</span> : null}
                    </label>
                    <textarea
                      id={`f-${f}-${i}`}
                      className="textarea"
                      value={p.html ?? ''}
                      lang={p.language ?? note.language}
                      onChange={(e) => setPart(f, i, { html: e.target.value })}
                    />
                  </div>
                ))}
              </div>
            )
          })}
          {note.type === 'prompt_response' ? (
            <div className="editor-field">
              <label htmlFor="f-typed"><span className="legend legend--ink">typed</span><span className="legend">optional expected typed answer</span></label>
              <label className="field">
                <input id="f-typed" value={typeof note.typed === 'string' ? note.typed : ''} onChange={(e) => setNote({ ...note, typed: e.target.value })} />
              </label>
            </div>
          ) : null}
          <div className="editor-field">
            <label htmlFor="f-tags"><span className="legend legend--ink">tags</span><span className="legend">space separated, hierarchical with /</span></label>
            <label className="field"><input id="f-tags" value={tags} onChange={(e) => { setTags(e.target.value); setSaved(false) }} /></label>
          </div>
          <p className="t-small">Fields are safe HTML (DECK §6). Media is kept as it is.</p>
          <div className="row">
            <span className="hint-side">
              <button className="btn btn--solid" onClick={save} disabled={busy}>Save</button>
              <kbd className="kbd" aria-hidden="true">{isMac ? '⌘↵' : 'Ctrl ↵'}</kbd>
            </span>
            <button className="btn btn--ghost" onClick={() => router.history.back()}>Back</button>
            {saved ? <span className="t-meta c-good">Saved</span> : null}
            <span className="grow" />
            <Link to="/browse" className="btn btn--ghost btn--sm">Browse</Link>
          </div>
        </div>
      ) : null}
    </main>
  )
}
