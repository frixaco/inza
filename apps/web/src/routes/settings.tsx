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

  const save = async (patch: Partial<UserSettingsView['settings']>) => {
    if (!user.data) return
    setError(null)
    try {
      await core.call('set_user_settings', { settings: { ...user.data, settings: { ...user.data.settings, ...patch } } })
    } catch (e) {
      setError(errorMessage(e))
    }
  }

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
              <span className="setting__name" id="theme-label">Theme</span>
              <span className="setting__hint">This browser only</span>
            </div>
            <div className="seg" role="group" aria-labelledby="theme-label">
              {(['light', 'dark'] as const).map((t) => (
                <button key={t} type="button" aria-pressed={theme === t} onClick={() => { setTheme(t); setT(t) }}>
                  {t === 'light' ? 'Light' : 'Dark'}
                </button>
              ))}
            </div>
          </div>
        </div>
      </section>

      <section className="section">
        <div className="section__head"><span className="legend legend--ink">Study day</span><span className="legend">one setting for all your devices</span></div>
        {s ? (
          <div className="settings">
            <div className="setting">
              <div className="setting__main">
                <div className="setting__text">
                  <label className="setting__name" htmlFor="day-start">Next day starts at</label>
                  <span className="setting__hint">Cards due “today” and burying use this hour. Default 4</span>
                </div>
                <span className="numfield">
                  <input id="day-start" type="number" inputMode="numeric" min={0} max={23} defaultValue={s.day_start_hour} key={s.day_start_hour}
                    onKeyDown={(e) => e.stopPropagation()}
                    onBlur={(e) => {
                      const v = Math.max(0, Math.min(23, Math.floor(Number(e.target.value) || 0)))
                      if (v !== s.day_start_hour) save({ day_start_hour: v })
                    }} />
                  <span>:00</span>
                </span>
              </div>
            </div>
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
              Changes that have not synced yet would be lost. Sign in to sync, or install Inza as an app or bookmark it to let the browser keep the data.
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
      if (!issuer.dev) await beginSignIn(issuer)
      await signInDev(name.trim())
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
