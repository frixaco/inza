import { Link, createFileRoute } from '@tanstack/react-router'
import { type ReactNode, useEffect, useState } from 'react'
import { core, CoreCallError } from '../core/client'
import { useCore } from '../core/hooks'
import type { DeckView, PresetView } from '../core/types'
import { fmtInt } from '../lib/format'

export const Route = createFileRoute('/deck/$id')({ component: DeckOptions })

const msg = (e: unknown) => (e instanceof CoreCallError ? e.message : String((e as Error)?.message ?? e))

/** "1 10" ⇄ [1, 10]: learning steps in minutes. */
const stepsText = (s: number[]) => s.map((x) => String(+x.toFixed(2))).join(' ')
const parseSteps = (t: string) => t.split(/[\s,]+/).filter(Boolean).map(Number)

function Row({ name, hint, htmlFor, children }: { name: string; hint?: string; htmlFor?: string; children: ReactNode }) {
  return (
    <div className="setting">
      <div className="setting__main">
        <div className="setting__text">
          <label className="setting__name" htmlFor={htmlFor}>{name}</label>
          {hint ? <span className="setting__hint">{hint}</span> : null}
        </div>
        {children}
      </div>
    </div>
  )
}

/** A number field that keeps what the learner types and clamps it to
 *  `min`–`max` when the field loses focus. */
function Num({ id, value, onChange, unit, min = 0, max = 99999 }: { id: string; value: number; onChange: (v: number) => void; unit?: string; min?: number; max?: number }) {
  const [draft, setDraft] = useState<string | null>(null)
  const commit = () => {
    if (draft == null) return
    const n = Math.round(Number(draft))
    onChange(Number.isFinite(n) && draft.trim() !== '' ? Math.max(min, Math.min(max, n)) : value)
    setDraft(null)
  }
  return (
    <span className="numfield">
      <input id={id} type="text" inputMode="numeric" value={draft ?? String(value)}
        onKeyDown={(e) => {
          e.stopPropagation()
          if (e.key === 'Enter') commit()
        }}
        onChange={(e) => setDraft(e.target.value.replace(/[^\d]/g, ''))}
        onBlur={commit} />
      {unit ? <span>{unit}</span> : null}
    </span>
  )
}

function Switch({ label, hint, checked, onChange }: { label: string; hint?: string; checked: boolean; onChange: (v: boolean) => void }) {
  const id = `sw-${label.replace(/\W+/g, '-')}`
  return (
    <div className="setting setting--switch">
      <div className="setting__text">
        <span className="setting__name" id={id}>{label}</span>
        {hint ? <span className="setting__hint">{hint}</span> : null}
      </div>
      <button type="button" className="switch" role="switch" aria-checked={checked} aria-labelledby={id} onClick={() => onChange(!checked)} />
    </div>
  )
}

function Select<T extends string>({ id, value, options, onChange }: { id: string; value: T; options: [T, string][]; onChange: (v: T) => void }) {
  return (
    <label className="field field--select" style={{ width: 240 }}>
      <select id={id} value={value} onChange={(e) => onChange(e.target.value as T)}>
        {options.map(([v, l]) => <option key={v} value={v}>{l}</option>)}
      </select>
    </label>
  )
}

function DeckOptions() {
  const { id } = Route.useParams()
  const data = useCore(
    async () => {
      const [deck, decks, preset] = await Promise.all([
        core.call<DeckView>('deck', { id }),
        core.call<DeckView[]>('decks'),
        core.call<PresetView>('deck_preset', { id }),
      ])
      return { deck, preset, sharedWith: decks.filter((d) => d.id !== id && d.status === 'live' && d.preset === deck.preset) }
    },
    [id],
    (ops) => ops.includes('sync') || ops.includes('call:set_preset') || ops.includes('call:edit_deck'),
  )
  const [p, setP] = useState<PresetView | null>(null)
  const [learn, setLearn] = useState('')
  const [relearn, setRelearn] = useState('')
  const [saved, setSaved] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [optimized, setOptimized] = useState<string | null>(null)

  useEffect(() => {
    if (!data.data) return
    setP(structuredClone(data.data.preset))
    setLearn(stepsText(data.data.preset.preset.learning_steps_mins))
    setRelearn(stepsText(data.data.preset.preset.relearning_steps_mins))
  }, [data.data])

  if (data.error) return <main className="main"><p className="error-text">{data.error.message}</p></main>
  if (!data.data || !p) return <main className="main"><p className="t-meta">Loading…</p></main>
  const { deck, sharedWith } = data.data
  const s = p.preset
  const set = (patch: Partial<PresetView['preset']>) => {
    setSaved(false)
    setP({ ...p, preset: { ...s, ...patch } })
  }

  const save = async () => {
    setBusy(true)
    setError(null)
    const ls = parseSteps(learn)
    const rs = parseSteps(relearn)
    if (ls.some((x) => !(x > 0)) || rs.some((x) => !(x > 0))) {
      setError('Steps are minutes greater than 0, separated by spaces, such as “1 10”.')
      setBusy(false)
      return
    }
    try {
      await core.call('set_preset', { preset: { ...p, preset: { ...s, learning_steps_mins: ls, relearning_steps_mins: rs } } })
      setSaved(true)
    } catch (e) {
      setError(msg(e))
    } finally {
      setBusy(false)
    }
  }

  /** A preset of its own for this deck, starting from the current values. */
  const separate = async () => {
    setError(null)
    try {
      const pid = `deck:${deck.id}`
      await core.call('set_preset', { preset: { ...p, id: pid, name: deck.title } })
      await core.call('edit_deck', { id: deck.id, edit: { preset: pid } })
    } catch (e) {
      setError(msg(e))
    }
  }

  const optimize = async () => {
    setOptimized('Optimizing…')
    try {
      const r = await core.call<{ improved: boolean; review_count: number; log_loss_before: number; log_loss_after: number }>('optimize', { preset: p.id })
      setOptimized(r.improved
        ? `New parameters from ${fmtInt(r.review_count)} reviews (log loss ${r.log_loss_before.toFixed(3)} → ${r.log_loss_after.toFixed(3)}).`
        : `Kept the parameters: ${fmtInt(r.review_count)} reviews did not improve them.`)
    } catch (e) {
      setOptimized(msg(e))
    }
  }

  return (
    <main className="main">
      <div className="page-head">
        <h1 className="t-title">{deck.title}</h1>
        <Link to="/study" search={{ deck: deck.id }} className="btn btn--ghost">Study</Link>
        <Link to="/stats" search={{ deck: deck.id }} className="btn btn--ghost">Stats</Link>
      </div>

      <section className="section">
        <div className="section__head">
          <span className="legend legend--ink">Options</span>
          <span className="legend">
            Preset “{p.name}”{sharedWith.length ? `, shared with ${sharedWith.map((d) => d.title).join(', ')}` : ''}
          </span>
        </div>
        {sharedWith.length ? (
          <div className="notice">
            <span className="t-small c-ink grow">Changes apply to every deck that uses this preset.</span>
            <button className="btn btn--sm" onClick={separate}>Separate options for this deck</button>
          </div>
        ) : null}
        <div className="settings">
          <Row name="New cards per day" htmlFor="o-new"><Num id="o-new" value={s.new_per_day} max={9999} onChange={(v) => set({ new_per_day: v })} unit="/ day" /></Row>
          <Row name="Maximum reviews per day" htmlFor="o-rev"><Num id="o-rev" value={s.reviews_per_day} max={9999} onChange={(v) => set({ reviews_per_day: v })} unit="/ day" /></Row>
          <Row name="Learning steps" hint="Minutes, separated by spaces" htmlFor="o-ls">
            <label className="field" style={{ width: 160 }}><input id="o-ls" value={learn} onKeyDown={(e) => e.stopPropagation()} onChange={(e) => { setLearn(e.target.value); setSaved(false) }} /></label>
          </Row>
          <Row name="Relearning steps" hint="Minutes, separated by spaces" htmlFor="o-rs">
            <label className="field" style={{ width: 160 }}><input id="o-rs" value={relearn} onKeyDown={(e) => e.stopPropagation()} onChange={(e) => { setRelearn(e.target.value); setSaved(false) }} /></label>
          </Row>
          <Row name="Desired retention" hint="The chance to remember a card when it is due, 70 to 99%. Higher means more reviews" htmlFor="o-ret">
            <Num id="o-ret" value={Math.round(s.desired_retention * 100)} min={70} max={99} onChange={(v) => set({ desired_retention: v / 100 })} unit="%" />
          </Row>
          <Row name="Maximum interval" htmlFor="o-max"><Num id="o-max" value={s.maximum_interval_days} min={1} max={36500} onChange={(v) => set({ maximum_interval_days: v })} unit="days" /></Row>
          <Row name="Leech threshold" hint="Lapses; 0 turns leech detection off" htmlFor="o-leech"><Num id="o-leech" value={s.leech_threshold} max={99} onChange={(v) => set({ leech_threshold: v })} unit="lapses" /></Row>
          <Row name="Leech action">
            <div className="seg" role="group" aria-label="Leech action">
              {(['tag', 'suspend'] as const).map((a) => (
                <button key={a} type="button" aria-pressed={s.leech_action === a} onClick={() => set({ leech_action: a })}>{a === 'tag' ? 'Tag only' : 'Suspend'}</button>
              ))}
            </div>
          </Row>
          <Row name="New card order" htmlFor="o-gather">
            <Select id="o-gather" value={s.order.new_gather} onChange={(v) => set({ order: { ...s.order, new_gather: v } })}
              options={[['deck', 'Deck, then position'], ['position_ascending', 'Position'], ['position_descending', 'Position, latest first'], ['random_notes', 'Random notes']]} />
          </Row>
          <Row name="Review order" htmlFor="o-rorder">
            <Select id="o-rorder" value={s.order.review_order} onChange={(v) => set({ order: { ...s.order, review_order: v } })}
              options={[['due_then_random', 'Due date, then random'], ['intervals_ascending', 'Shortest interval first'], ['intervals_descending', 'Longest interval first'], ['retrievability_ascending', 'Lowest retrievability first'], ['random', 'Random']]} />
          </Row>
          <Row name="New cards and reviews" htmlFor="o-mix">
            <Select id="o-mix" value={s.order.new_review_mix} onChange={(v) => set({ order: { ...s.order, new_review_mix: v } })}
              options={[['mix_with_reviews', 'Mix with reviews'], ['after_reviews', 'After reviews'], ['before_reviews', 'Before reviews']]} />
          </Row>
          <Switch label="Bury new siblings" hint="New cards of the same note wait until tomorrow" checked={s.bury_new} onChange={(v) => set({ bury_new: v })} />
          <Switch label="Bury review siblings" hint="Review cards of the same note wait until tomorrow" checked={s.bury_reviews} onChange={(v) => set({ bury_reviews: v })} />
          <Switch label="Bury interday learning siblings" checked={s.bury_interday_learning} onChange={(v) => set({ bury_interday_learning: v })} />
          <Switch label="Autoplay audio and video" hint="Replay with R" checked={p.autoplay} onChange={(v) => { setSaved(false); setP({ ...p, autoplay: v }) }} />
        </div>
        {error ? <p className="error-text">{error}</p> : null}
        <div className="row">
          <button className="btn btn--solid" onClick={save} disabled={busy}>Save options</button>
          {saved ? <span className="t-meta c-good">Saved</span> : null}
        </div>
      </section>

      <section className="section">
        <div className="section__head">
          <span className="legend legend--ink">FSRS parameters</span>
          <span className="legend">{s.fsrs_parameters.length ? 'optimized' : 'defaults'}</span>
        </div>
        <p className="t-small">The optimizer learns from this preset's review history on this device; sync carries the result to your other devices.</p>
        <div className="row">
          <button className="btn" onClick={optimize}>Optimize</button>
          {optimized ? <span className="t-small">{optimized}</span> : null}
        </div>
      </section>

      <Export deck={deck} />
    </main>
  )
}

function Export({ deck }: { deck: DeckView }) {
  const [personal, setPersonal] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const run = async () => {
    setError(null)
    try {
      const buf = await core.run<ArrayBuffer>('exportZip', { deck: deck.id, includePersonal: personal })
      const url = URL.createObjectURL(new Blob([buf], { type: 'application/zip' }))
      const a = document.createElement('a')
      a.href = url
      a.download = `${(deck.package_id ?? deck.id).replace(/[^\w.-]+/g, '-')}.zip`
      a.click()
      setTimeout(() => URL.revokeObjectURL(url), 10_000)
    } catch (e) {
      setError(msg(e))
    }
  }
  return (
    <section className="section">
      <div className="section__head"><span className="legend legend--ink">Export</span><span className="legend">a deck package with every ID kept</span></div>
      <div className="settings">
        <Switch label="Include personal notes" hint="Your personal field is left out unless you choose it" checked={personal} onChange={setPersonal} />
      </div>
      {error ? <p className="error-text">{error}</p> : null}
      <div className="row"><button className="btn" onClick={run}>Export ZIP</button></div>
    </section>
  )
}
