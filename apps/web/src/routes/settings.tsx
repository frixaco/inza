import { createFileRoute } from '@tanstack/react-router'
import { useEffect, useState } from 'react'
import { core } from '../core/client'
import { errorMessage } from '../core/errors'
import { useCore, useSyncStatus } from '../core/hooks'
import { type Issuer, beginSignIn, discover, session, signInDev, signOut } from '../core/auth'
import { databaseName } from '../core/storage'
import type { UserSettingsView } from '../core/types'
import { type Theme, getTheme, setTheme } from '../lib/theme'
import { ago, fmtInt } from '../lib/format'
import { Segmented } from '../components/Segmented'
import { SwitchRow } from '../components/SwitchRow'

export const Route = createFileRoute('/settings')({ component: Settings })

function zones(): string[] {
  try {
    return (Intl as unknown as { supportedValuesOf(k: string): string[] }).supportedValuesOf('timeZone')
  } catch {
    return [Intl.DateTimeFormat().resolvedOptions().timeZone]
  }
}

function Settings() {
  const [theme, setT] = useState<Theme>(getTheme())
  const user = useCore(() => core.call<UserSettingsView>('user_settings'), [], (ops) => ops.includes('sync') || ops.includes('call:set_user_settings'))
  const [persisted, setPersisted] = useState<boolean | null>(core.persisted)
  const [error, setError] = useState<string | null>(null)

  useEffect(() => {
    navigator.storage?.persisted?.().then(setPersisted)
  }, [])

  const saveView = async (view: UserSettingsView) => {
    setError(null)
    try {
      await core.call('set_user_settings', { settings: view })
    } catch (e) {
      setError(errorMessage(e))
    }
  }
  const save = (patch: Partial<UserSettingsView['settings']>) => user.data && saveView({ ...user.data, settings: { ...user.data.settings, ...patch } })

  const s = user.data?.settings
  const here = Intl.DateTimeFormat().resolvedOptions().timeZone
  return (
    <main className="main">
      <div className="page-head"><h1 className="t-title">Settings</h1></div>

      <section className="section">
        <div className="section__head"><span className="legend legend--ink">Appearance</span></div>
        <div className="settings">
          <div className="setting setting--switch">
            <div className="setting__text">
              <span className="setting__name">Theme</span>
              <span className="setting__hint">This browser only</span>
            </div>
            <Segmented<Theme> label="Theme" value={theme} options={[['light', 'Light'], ['dark', 'Dark']]} onChange={(t) => { setTheme(t); setT(t) }} />
          </div>
        </div>
      </section>

      <section className="section">
        <div className="section__head"><span className="legend legend--ink">Study</span><span className="legend">all decks and devices</span></div>
        {s ? (
          <div className="settings">
            <NumberRow id="day-start" name="Next day starts at" hint="Cards due “today” and burying use this hour. Default 4" value={s.day_start_hour} min={0} max={23} unit=":00"
              onSave={(v) => save({ day_start_hour: v ?? 4 })} />
            <div className="setting">
              <div className="setting__main">
                <div className="setting__text">
                  <label className="setting__name" htmlFor="tz">Time zone</label>
                  {s.timezone === here ? (
                    <span className="setting__hint">The time zone of this browser</span>
                  ) : (
                    <span className="setting__hint">
                      This browser is in {here}.{' '}
                      <button type="button" className="link-button" onClick={() => save({ timezone: here })}>Use {here}</button>
                    </span>
                  )}
                </div>
                <label className="field field--select" style={{ width: 240 }}>
                  <select id="tz" value={s.timezone} onChange={(e) => save({ timezone: e.target.value })}>
                    {[...new Set([s.timezone, ...zones()])].map((z) => <option key={z} value={z}>{z}</option>)}
                  </select>
                </label>
              </div>
            </div>
            <SwitchRow label="Typed answers" hint="Type the answer on cards that ask for it" checked={user.data!.typed_answers}
              onChange={(v) => saveView({ ...user.data!, typed_answers: v })} />
            <NumberRow id="learn-ahead" name="Learn ahead" hint="Show learning cards this early when nothing else is due" value={s.learn_ahead_mins} min={0} max={1440} unit="min"
              onSave={(v) => save({ learn_ahead_mins: v ?? 0 })} />
            <NumberRow id="all-new" name="New cards, all decks" hint="A limit across all decks; empty for none" value={s.new_per_day} min={0} max={9999} unit="/ day" optional
              onSave={(v) => save({ new_per_day: v })} />
            <NumberRow id="all-reviews" name="Reviews, all decks" hint="A limit across all decks; empty for none" value={s.reviews_per_day} min={0} max={99999} unit="/ day" optional
              onSave={(v) => save({ reviews_per_day: v })} />
            <SwitchRow label="Spread reviews" hint="Moves reviews by a day or so to even out busy days" checked={s.load_balancing}
              onChange={(v) => save({ load_balancing: v })} />
          </div>
        ) : user.error ? <p className="error-text">{user.error.message}</p> : <p className="t-meta">Loading…</p>}
        {error ? <p className="error-text">{error}</p> : null}
      </section>

      <Account />

      <section className="section">
        <div className="section__head"><span className="legend legend--ink">Storage</span></div>
        {persisted === false ? (
          <div className="notice notice--warn" role="alert">
            <span className="badge badge--warn"><i className="led" />Not persistent</span>
            <span className="t-small c-ink">
              The browser did not grant persistent storage, so it may delete Inza's data on this device when space runs low.
              {session()
                ? ' Changes that have not synced yet would be lost. Install Inza as an app or bookmark it to let the browser keep the data.'
                : ' Everything on this device would be lost. Sign in to sync, or install Inza as an app or bookmark it to let the browser keep the data.'}
            </span>
          </div>
        ) : persisted ? (
          <p className="t-small">Persistent storage is on: the browser keeps Inza's database (SQLite in OPFS).</p>
        ) : null}
        <p className="t-small">Database: <span className="mono">{databaseName()}</span> · this tab {core.leader ? 'holds the database' : 'uses the database of another Inza tab'}.</p>
      </section>
    </main>
  )
}

/** A number setting, saved when the field loses focus. `optional`: an
 *  empty field means no limit (null). */
function NumberRow({ id, name, hint, value, min, max, unit, optional, onSave }: {
  id: string
  name: string
  hint: string
  value: number | null
  min: number
  max: number
  unit: string
  optional?: boolean
  onSave: (v: number | null) => void
}) {
  return (
    <div className="setting">
      <div className="setting__main">
        <div className="setting__text">
          <label className="setting__name" htmlFor={id}>{name}</label>
          <span className="setting__hint">{hint}</span>
        </div>
        <span className="numfield">
          <input id={id} type="number" inputMode="numeric" min={min} max={max} defaultValue={value ?? ''} key={String(value)} placeholder={optional ? 'None' : undefined}
            onKeyDown={(e) => e.stopPropagation()}
            onBlur={(e) => {
              const t = e.target.value.trim()
              const v = optional && t === '' ? null : Math.max(min, Math.min(max, Math.floor(Number(t) || 0)))
              if (v !== value) onSave(v)
              else e.target.value = value == null ? '' : String(value)
            }} />
          <span>{unit}</span>
        </span>
      </div>
    </div>
  )
}

function Account() {
  const st = useSyncStatus()
  const s = session()
  const [issuer, setIssuer] = useState<Issuer | null>(null)
  const [name, setName] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  useEffect(() => {
    if (s) return
    discover().then(setIssuer, (e) => setError(`Sign-in is not available: ${errorMessage(e)}`))
  }, [s])

  const signIn = async () => {
    if (!issuer) return
    setBusy(true)
    setError(null)
    try {
      if (issuer.dev) await signInDev(name.trim())
      else await beginSignIn(issuer)
      core.reloadAll()
    } catch (e) {
      setError(errorMessage(e))
      setBusy(false)
    }
  }

  return (
    <section className="section">
      <div className="section__head"><span className="legend legend--ink">Account and sync</span></div>
      {s ? (
        <div className="settings">
          <div className="setting setting--switch">
            <div className="setting__text">
              <span className="setting__name">{s.name}</span>
              <span className="setting__hint">
                {s.dev ? 'Development sign-in' : 'Signed in'} · {st.state === 'syncing' ? 'syncing' : `last sync ${ago(st.lastSync)}`}
                {st.unacked ? ` · ${fmtInt(st.unacked)} changes not synced` : ''}
              </span>
              {st.message ? <span className="error-text">{st.message}</span> : null}
            </div>
            <button className="btn btn--sm" onClick={() => core.syncNow()}>Sync now</button>
            <button className="btn btn--ghost btn--sm" onClick={() => { signOut(); core.reloadAll() }}>Sign out</button>
          </div>
        </div>
      ) : (
        <div className="settings">
          <div className="setting">
            <div className="setting__main">
              <div className="setting__text">
                <span className="setting__name">Not signed in</span>
                <span className="setting__hint">Everything works offline on this device. Sign in to sync with your other devices.</span>
              </div>
            </div>
            {issuer?.dev ? (
              <form className="row" onSubmit={(e) => { e.preventDefault(); signIn() }}>
                <label className="field" style={{ width: 220 }}>
                  <input aria-label="Account name" placeholder="Account name" required value={name} onChange={(e) => setName(e.target.value)} />
                </label>
                <button className="btn btn--solid" disabled={busy || !name.trim()}>Sign in</button>
                <span className="t-meta">Development server: any name signs in.</span>
              </form>
            ) : issuer ? (
              <div className="row"><button className="btn btn--solid" onClick={signIn} disabled={busy}>Sign in</button></div>
            ) : null}
            {error ? <span className="error-text">{error}</span> : null}
          </div>
        </div>
      )}
    </section>
  )
}
