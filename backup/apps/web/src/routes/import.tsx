import { Link, createFileRoute, useNavigate } from '@tanstack/react-router'
import { type ReactNode, useEffect, useRef, useState } from 'react'
import { core } from '../core/client'
import { coreError } from '../core/errors'
import type { CoreError, FieldConflict, ImportChoices, ImportPreview, MissingChoice, Pick, PreparedInfo } from '../core/types'
import { contentText, fmtBytes, fmtInt, variantName } from '../lib/format'
import { type PathFile, entryFiles, packageFiles } from '../lib/package-files'
import { ErrorNotice } from '../components/Notice'
import { Segmented } from '../components/Segmented'

export const Route = createFileRoute('/import')({ component: Import })

type Stage =
  | { kind: 'pick' }
  | { kind: 'reading'; name: string }
  | { kind: 'preview'; pkg: PreparedInfo; preview: ImportPreview }
  | { kind: 'applying'; pkg: PreparedInfo; preview: ImportPreview }
  | { kind: 'done'; deckId: string; title: string; added: number; updated: number }

const plural = (n: number, word: string) => `${fmtInt(n)} ${word}${n === 1 ? '' : 's'}`

/** Updated notes the import changes: a conflict that keeps the learner's
 *  version changes nothing. */
const changed = (p: ImportPreview) =>
  p.updated.filter((u) => u.package_fields.length || u.tags_added.length || u.tags_removed.length || u.type_change || u.restored
    || u.conflicts.some((c) => c.chosen === 'package'))

const errOf = (e: unknown) => coreError(e, 'nothing was imported')

function Import() {
  const [stage, setStage] = useState<Stage>({ kind: 'pick' })
  const [error, setError] = useState<CoreError | null>(null)
  const [choices, setChoices] = useState<ImportChoices>({})
  const [over, setOver] = useState(false)
  const zipRef = useRef<HTMLInputElement>(null)
  const dirRef = useRef<HTMLInputElement>(null)
  const nav = useNavigate()

  useEffect(() => {
    dirRef.current?.setAttribute('webkitdirectory', '')
  }, [stage.kind])

  // Free the prepared package when leaving the screen.
  const handle = stage.kind === 'preview' ? stage.pkg.handle : null
  useEffect(() => {
    if (handle == null) return
    return () => {
      core.run('dropPackage', { handle }).catch(() => {})
    }
  }, [handle])

  /** Reads a package. The error of an earlier package goes away at once,
   *  before the files are read. */
  const prepare = async (name: string, op: 'prepareZip' | 'prepareFiles', args: () => Promise<Record<string, unknown>>) => {
    setError(null)
    setStage({ kind: 'reading', name })
    try {
      const pkg = await core.run<PreparedInfo>(op, await args())
      const c: ImportChoices = {}
      const preview = await core.run<ImportPreview>('previewImport', { handle: pkg.handle, choices: c })
      setChoices(c)
      setStage({ kind: 'preview', pkg, preview })
    } catch (e) {
      setError(errOf(e))
      setStage({ kind: 'pick' })
    }
  }

  // The core worker reads the files, after it checked their sizes.
  const onZip = (f: File) => prepare(f.name, 'prepareZip', async () => ({ file: f }))
  const onFolder = (name: string, files: () => Promise<PathFile[]>) => prepare(name, 'prepareFiles', async () => ({ files: packageFiles(await files()) }))

  const onDrop = async (data: DataTransfer) => {
    const entry = [...data.items].map((i) => i.webkitGetAsEntry?.()).find(Boolean)
    if (entry?.isDirectory) onFolder(entry.name, () => entryFiles(entry))
    else if (data.files[0]) onZip(data.files[0])
  }

  const update = async (c: ImportChoices) => {
    if (stage.kind !== 'preview') return
    setChoices(c)
    try {
      const preview = await core.run<ImportPreview>('previewImport', { handle: stage.pkg.handle, choices: c })
      setStage({ ...stage, preview })
    } catch (e) {
      setError(errOf(e))
    }
  }

  const apply = async () => {
    if (stage.kind !== 'preview') return
    const { pkg, preview } = stage
    setStage({ kind: 'applying', pkg, preview })
    try {
      const r = await core.run<{ deck_id: string; preview: ImportPreview }>('applyImport', { handle: pkg.handle, choices })
      setStage({
        kind: 'done',
        deckId: r.deck_id,
        title: r.preview.title,
        added: r.preview.added.length,
        updated: changed(r.preview).length,
      })
    } catch (e) {
      setError(errOf(e))
      setStage({ kind: 'preview', pkg, preview })
    }
  }

  return (
    <main className="main">
      <div className="page-head"><h1 className="t-title">Import</h1></div>
      {error ? <ErrorNotice error={error} summary={(n) => `The package has ${plural(n, 'problem')}. Nothing was imported.`} /> : null}

      {stage.kind === 'pick' ? (
        <div
          className={`drop${over ? ' is-over' : ''}`}
          onDragOver={(e) => {
            e.preventDefault()
            setOver(true)
          }}
          onDragLeave={() => setOver(false)}
          onDrop={(e) => {
            e.preventDefault()
            setOver(false)
            onDrop(e.dataTransfer)
          }}
        >
          <p className="t-heading" style={{ margin: 0 }}>Choose a deck package</p>
          <p className="t-small">Drop a ZIP file or a folder with <span className="mono">deck.yaml</span> here, or choose one. Nothing changes until you confirm.</p>
          <div className="row" style={{ justifyContent: 'center' }}>
            <button className="btn btn--solid" onClick={() => zipRef.current?.click()}>Choose ZIP</button>
            <button className="btn" onClick={() => dirRef.current?.click()}>Choose folder</button>
          </div>
          <input
            ref={zipRef}
            type="file"
            accept=".zip,application/zip"
            hidden
            onChange={(e) => {
              const f = e.target.files?.[0]
              e.target.value = ''
              if (f) onZip(f)
            }}
          />
          <input
            ref={dirRef}
            type="file"
            multiple
            hidden
            onChange={(e) => {
              const fs = [...(e.target.files ?? [])].map((file) => ({ path: file.webkitRelativePath || file.name, file }))
              e.target.value = ''
              if (fs.length) onFolder(fs[0].path.split('/')[0], async () => fs)
            }}
          />
        </div>
      ) : null}

      {stage.kind === 'reading' ? <p className="t-body">Reading and checking {stage.name}…</p> : null}

      {stage.kind === 'preview' || stage.kind === 'applying' ? (
        <Preview
          preview={stage.preview}
          choices={choices}
          busy={stage.kind === 'applying'}
          onChoices={update}
          onApply={apply}
          onCancel={() => setStage({ kind: 'pick' })}
        />
      ) : null}

      {stage.kind === 'done' ? (
        <div className="empty">
          <p className="t-heading" style={{ margin: 0 }}>Imported {stage.title}</p>
          <p className="t-body" style={{ margin: 0 }}>
            {plural(stage.added, 'note')} added, {fmtInt(stage.updated)} updated.
          </p>
          <div className="row">
            <button className="btn btn--solid" onClick={() => nav({ to: '/study', search: { deck: stage.deckId } })}>Study</button>
            <Link to="/" className="btn">Decks</Link>
            <button className="btn btn--ghost" onClick={() => setStage({ kind: 'pick' })}>Import another</button>
          </div>
        </div>
      ) : null}
    </main>
  )
}

function Stat({ label, value }: { label: string; value: number }) {
  return (
    <div className="stat">
      <span className="legend">{label}</span>
      <span className={`stat__value${value ? '' : ' c-zero'}`}>{fmtInt(value)}</span>
    </div>
  )
}

function Section({ title, meta, children }: { title: string; meta?: ReactNode; children: ReactNode }) {
  return (
    <section className="section">
      <div className="section__head"><span className="legend legend--ink">{title}</span>{meta ? <span className="legend">{meta}</span> : null}</div>
      {children}
    </section>
  )
}

function Ids({ ids, more }: { ids: string[]; more?: number }) {
  const [all, setAll] = useState(false)
  const n = more ?? 8
  const shown = all ? ids : ids.slice(0, n)
  return (
    <div className="list">
      {shown.map((id) => <div key={id} className="list__item"><span className="list__title mono">{id}</span></div>)}
      {ids.length > n && !all ? (
        <div className="list__more"><button className="btn btn--ghost btn--sm" onClick={() => setAll(true)}>Show all {fmtInt(ids.length)}</button></div>
      ) : null}
    </div>
  )
}

/** One conflict: what the last import had, then your version and the
 *  package version to choose from (DECK_DESIGN §11 Learner edits). */
function Versions({ c, onPick }: { c: FieldConflict; onPick: (p: Pick) => void }) {
  return (
    <div className="stack">
      <span className="row">
        <span className="badge badge--neutral">{c.field === '*' ? 'whole note' : c.field}</span>
        {c.base != null ? <span className="t-meta">Last import: {contentText(c.base) || '—'}</span> : null}
      </span>
      <div className="versions">
        <button className="version" aria-pressed={c.chosen === 'learner'} onClick={() => onPick('learner')}>
          <span className="legend">Your version</span>
          <span className="version__value">{contentText(c.learner) || '—'}</span>
        </button>
        <button className="version" aria-pressed={c.chosen === 'package'} onClick={() => onPick('package')}>
          <span className="legend">Package version</span>
          <span className="version__value">{contentText(c.package) || '—'}</span>
        </button>
      </div>
    </div>
  )
}

function Preview({
  preview: p, choices, busy, onChoices, onApply, onCancel,
}: {
  preview: ImportPreview
  choices: ImportChoices
  busy: boolean
  onChoices: (c: ImportChoices) => void
  onApply: () => void
  onCancel: () => void
}) {
  const conflicts = [...p.updated, ...p.learner_created].filter((u) => u.conflicts.length)
  const deckConflicts = p.deck_conflicts ?? []
  const nConflicts = conflicts.reduce((a, u) => a + u.conflicts.length, deckConflicts.length)
  const asking = p.missing.filter((m) => !m.remembered)
  const changedUpdates = changed(p)
  const mode = p.target.mode
  const assetsN = p.assets.added.length + p.assets.replaced.length + p.assets.removed.length

  const setPick = (note: string, field: string, pick: Pick) =>
    onChoices({ ...choices, conflicts: { ...choices.conflicts, [note]: { ...choices.conflicts?.[note], [field]: pick } } })
  // A choice for a whole note replaces the note's choices per field.
  const setNotePick = (note: string, pick: Pick) =>
    onChoices({ ...choices, conflicts: { ...choices.conflicts, [note]: {} }, note_conflicts: { ...choices.note_conflicts, [note]: pick } })
  const typeChanges = p.updated.filter((u) => u.type_change)
  const setTypeMap = (note: string, map: Record<string, string>) => onChoices({ ...choices, type_maps: { ...choices.type_maps, [note]: map } })
  const setMissing = (note: string, c: MissingChoice) => onChoices({ ...choices, missing: { ...choices.missing, [note]: c } })

  return (
    <>
      <div className="stack">
        <span className="legend">{p.package_id}</span>
        <h2 className="t-heading" style={{ margin: 0 }}>{p.title}</h2>
        <span className="t-small">
          {mode === 'new' ? 'A new deck.' : mode === 'update' ? `Updates your deck ${p.target.candidates.find((d) => d.id === p.target.deck_id)?.title ?? p.target.deck_id}.` : 'Imported as a separate deck.'}
        </span>
      </div>

      {p.target.candidates.length ? (
        <div className={`notice${p.target.title_differs ? ' notice--warn' : ''}`}>
          <div className="stack grow">
            <span className="t-small c-ink">
              {p.target.title_differs ? 'A deck with this ID exists, but its title differs. The decks may be unrelated.' : 'You already have this deck.'}
            </span>
            <Segmented
              label="Target deck"
              value={mode === 'update' ? 'update' : 'separate'}
              options={[['update', 'Update this deck'], ['separate', 'Import as a separate deck']]}
              onChange={(v) =>
                onChoices({ ...choices, target: v === 'update' ? { mode: 'update', deck_id: p.target.candidates[0].id } : { mode: 'separate' } })
              }
            />
          </div>
        </div>
      ) : null}

      <div className="sum">
        <Stat label="Added" value={p.added.length} />
        <Stat label="Updated" value={changedUpdates.length} />
        <Stat label="Conflicts" value={nConflicts} />
        <Stat label="Missing" value={p.missing.length} />
      </div>
      <p className="t-small">
        {plural(p.cards.new.length, 'new card')} · {fmtInt(p.cards.kept.length)} kept
        {p.cards.restored.length ? ` · ${fmtInt(p.cards.restored.length)} restored` : ''}
        {p.cards.archived.length ? ` · ${fmtInt(p.cards.archived.length)} archived` : ''}
        {p.cards.deleted.length ? ` · ${fmtInt(p.cards.deleted.length)} deleted` : ''}
        {p.unchanged.length ? ` · ${plural(p.unchanged.length, 'note')} unchanged` : ''}
        {assetsN ? ` · ${plural(assetsN, 'media file')}` : ''}
      </p>

      {conflicts.length || deckConflicts.length ? (
        <Section
          title="Conflicts"
          meta={
            <span className="row">
              Your edit and the package changed the same field
              <button className="btn btn--ghost btn--sm" onClick={() => onChoices({ ...choices, conflicts: {}, note_conflicts: {}, deck_conflicts: {}, all_conflicts: 'learner' })}>All mine</button>
              <button className="btn btn--ghost btn--sm" onClick={() => onChoices({ ...choices, conflicts: {}, note_conflicts: {}, deck_conflicts: {}, all_conflicts: 'package' })}>All package</button>
            </span>
          }
        >
          <div className="list">
            {deckConflicts.length ? (
              <div className="list__item list__item--col">
                <span className="list__title">Deck</span>
                {deckConflicts.map((c) => (
                  <Versions key={c.field} c={c} onPick={(pick) => onChoices({ ...choices, deck_conflicts: { ...choices.deck_conflicts, [c.field]: pick } })} />
                ))}
              </div>
            ) : null}
            {conflicts.map((u) => {
              const all = u.conflicts.every((c) => c.chosen === u.conflicts[0].chosen) ? u.conflicts[0].chosen : null
              return (
                <div key={u.note_id} className="list__item list__item--col">
                  <span className="row">
                    <span className="list__title mono">{u.note_id}</span>
                    {u.conflicts.length > 1 ? (
                      <Segmented<Pick | 'mixed'>
                        label={`Every conflict of ${u.note_id}`}
                        value={all ?? 'mixed'}
                        options={[['learner', 'All mine'], ['package', 'All package']]}
                        onChange={(v) => v !== 'mixed' && setNotePick(u.note_id, v)}
                      />
                    ) : null}
                  </span>
                  {u.conflicts.map((c) => <Versions key={c.field} c={c} onPick={(pick) => setPick(u.note_id, c.field, pick)} />)}
                </div>
              )
            })}
          </div>
        </Section>
      ) : null}

      {p.missing.length ? (
        <Section
          title="Missing from the package"
          meta={
            asking.length > 1 ? (
              <span className="row">
                <button className="btn btn--ghost btn--sm" onClick={() => onChoices({ ...choices, missing: {}, all_missing: 'keep' })}>Keep all</button>
                <button className="btn btn--ghost btn--sm" onClick={() => onChoices({ ...choices, missing: {}, all_missing: 'remove' })}>Remove all</button>
              </span>
            ) : 'Removed notes go to the archive'
          }
        >
          <div className="list">
            {p.missing.map((m) => (
              <div key={m.note_id} className="list__item">
                <span className="list__title mono">{m.note_id}</span>
                {m.remembered ? <span className="t-meta">Kept earlier</span> : null}
                <Segmented label={`Note ${m.note_id}`} value={m.choice} options={[['keep', 'Keep'], ['remove', 'Remove']]} onChange={(v) => setMissing(m.note_id, v)} />
              </div>
            ))}
          </div>
        </Section>
      ) : null}

      {p.deleted.length ? (
        <Section title="Notes you deleted" meta="Not added back unless you restore them">
          <div className="list">
            {p.deleted.map((id) => {
              const on = choices.restore_deleted?.includes(id) ?? false
              return (
                <div key={id} className="list__item">
                  <span className="list__title mono">{id}</span>
                  <Segmented
                    label={`Deleted note ${id}`}
                    value={on ? 'restore' : 'skip'}
                    options={[['skip', 'Skip'], ['restore', 'Restore']]}
                    onChange={(v) => {
                      const s = new Set(choices.restore_deleted ?? [])
                      if (v === 'restore') s.add(id)
                      else s.delete(id)
                      onChoices({ ...choices, restore_deleted: [...s] })
                    }}
                  />
                </div>
              )
            })}
          </div>
        </Section>
      ) : null}

      {p.renames.length ? (
        <Section title="Possible renames" meta="Same content, new ID: scheduling moves to the new note">
          <div className="list">
            {p.renames.map((r) => (
              <div key={r.new_note} className="list__item">
                <span className="list__title mono">{r.old_note} → {r.new_note}</span>
                <Segmented
                  label={`Rename ${r.old_note}`}
                  value={r.accepted ? 'move' : 'separate'}
                  options={[['move', 'Move history'], ['separate', 'Keep separate']]}
                  onChange={(v) => {
                    const s = new Set(choices.rejected_renames ?? [])
                    if (v === 'separate') s.add(r.new_note)
                    else s.delete(r.new_note)
                    onChoices({ ...choices, rejected_renames: [...s] })
                  }}
                />
              </div>
            ))}
          </div>
        </Section>
      ) : null}

      {typeChanges.length ? (
        <Section title="Note type changes" meta="A mapped card keeps its schedule and history; an answered card with no new card is archived">
          <div className="list">
            {typeChanges.map((u) => {
              const t = u.type_change!
              return (
                <div key={u.note_id} className="list__item list__item--col">
                  <span className="row"><span className="list__title mono">{u.note_id}</span><span className="t-meta">{t.from} → {t.to}</span></span>
                  {t.old_cards.map((old) => {
                    const id = `map-${u.note_id}-${old}`
                    const taken = new Set(Object.entries(t.mapping).filter(([o]) => o !== old).map(([, n]) => n))
                    return (
                      <div key={old} className="row">
                        <label className="t-small c-ink grow" htmlFor={id}>{variantName(t.from, old)} becomes</label>
                        <label className="field field--select" style={{ width: 240 }}>
                          <select
                            id={id}
                            value={t.mapping[old] ?? ''}
                            onChange={(e) => {
                              const map = { ...t.mapping }
                              if (e.target.value) map[old] = e.target.value
                              else delete map[old]
                              setTypeMap(u.note_id, map)
                            }}
                          >
                            {t.new_cards.map((n) => <option key={n} value={n} disabled={taken.has(n)}>{variantName(t.to, n)}</option>)}
                            <option value="">No card</option>
                          </select>
                        </label>
                      </div>
                    )
                  })}
                </div>
              )
            })}
          </div>
        </Section>
      ) : null}

      {p.added.length ? (
        <Section title="Added" meta={plural(p.added.length, 'note')}><Ids ids={p.added} /></Section>
      ) : null}

      {changedUpdates.length ? (
        <Section title="Updated" meta={plural(changedUpdates.length, 'note')}>
          <div className="list">
            {changedUpdates.slice(0, 50).map((u) => (
              <div key={u.note_id} className="list__item">
                <span className="list__title mono">{u.note_id}</span>
                <span className="t-meta">
                  {[
                    u.package_fields.length ? u.package_fields.join(', ') : '',
                    u.tags_added.length ? `+${u.tags_added.join(' +')}` : '',
                    u.tags_removed.length ? `−${u.tags_removed.join(' −')}` : '',
                    u.type_change ? `${u.type_change.from} → ${u.type_change.to}` : '',
                    u.restored ? 'restored' : '',
                  ].filter(Boolean).join(' · ')}
                </span>
              </div>
            ))}
          </div>
        </Section>
      ) : null}

      {assetsN ? (
        <Section title="Media">
          <div className="list">
            {[
              ...p.assets.added.map((a) => ['added', a] as const),
              ...p.assets.replaced.map((a) => ['replaced', a] as const),
              ...p.assets.removed.map((a) => ['removed', a] as const),
            ].map(([k, a]) => (
              <div key={`${k}${a.path}`} className="list__item">
                <span className="list__title mono">{a.path}</span>
                <span className="t-meta">{k} · {fmtBytes(a.size)}</span>
              </div>
            ))}
          </div>
        </Section>
      ) : null}

      <div className="row import-actions">
        <button className="btn btn--solid btn--lg" onClick={onApply} disabled={busy}>
          {busy ? 'Importing…' : mode === 'update' ? 'Update deck' : 'Import deck'}
        </button>
        <button className="btn btn--ghost btn--lg" onClick={onCancel} disabled={busy}>Cancel</button>
      </div>
    </>
  )
}
