import { HeadContent, Link, Outlet, Scripts, createRootRoute, useRouterState } from '@tanstack/react-router'
import { type ReactNode, useEffect, useState } from 'react'
import appCss from '../styles.css?url'
import { themeBootScript } from '../lib/theme'
import { core } from '../core/client'
import { screenUndo, useCore, useSyncStatus } from '../core/hooks'
import type { Issues } from '../core/types'
import { ago, fmtInt, modK } from '../lib/format'
import { CoreCallError, errorMessage, fatalText } from '../core/errors'
import { Palette } from '../components/Palette'
import { ErrorNotice } from '../components/Notice'

export const Route = createRootRoute({
  head: () => ({
    meta: [
      { charSet: 'utf-8' },
      { name: 'viewport', content: 'width=device-width, initial-scale=1' },
      { name: 'color-scheme', content: 'light dark' },
      { title: 'Inza' },
    ],
    links: [
      { rel: 'stylesheet', href: appCss },
      { rel: 'icon', href: '/favicon.svg', type: 'image/svg+xml' },
    ],
  }),
  shellComponent: Shell,
  component: App,
  pendingComponent: () => null,
  notFoundComponent: () => (
    <main className="main">
      <h1 className="t-title">Not found</h1>
      <Link to="/" className="btn">Decks</Link>
    </main>
  ),
})

function Shell({ children }: { children: ReactNode }) {
  return (
    <html lang="en" data-theme="light" suppressHydrationWarning>
      <head>
        <script dangerouslySetInnerHTML={{ __html: themeBootScript }} />
        <HeadContent />
      </head>
      <body>
        {children}
        <Scripts />
      </body>
    </html>
  )
}

const NAV = [
  { to: '/', label: 'Decks' },
  { to: '/browse', label: 'Browse' },
  { to: '/stats', label: 'Stats' },
  { to: '/import', label: 'Import' },
  { to: '/conflicts', label: 'Sync issues', short: 'Issues' },
  { to: '/settings', label: 'Settings' },
] as const

function App() {
  const [ready, setReady] = useState(false)
  const [palette, setPalette] = useState(false)
  const [toast, setToast] = useState<string | null>(null)
  const path = useRouterState({ select: (s) => s.location.pathname })

  useEffect(() => {
    if (!toast) return
    const t = setTimeout(() => setToast(null), 4000)
    return () => clearTimeout(t)
  }, [toast])

  /** Undoes the last change; a screen with its own undo (study) takes
   *  ⌘Z while it is shown. */
  const undo = async () => {
    try {
      setToast(`Undone: ${await core.run<string>('undo')}.`)
    } catch (e) {
      setToast(e instanceof CoreCallError && e.core.kind === 'nothing_to_undo' ? 'Nothing to undo.' : errorMessage(e))
    }
  }

  useEffect(() => {
    core.start()
    setReady(true)
    // Offline start and navigation (src/sw.js); the dev server has none.
    // Registered once the database is open (or after 5 s in a tab that
    // does not hold it): its precache then reads the wasm from the HTTP
    // cache instead of downloading 11 MB a second time next to the worker.
    if (import.meta.env.PROD && navigator.serviceWorker) {
      Promise.race([core.opened, new Promise((ok) => setTimeout(ok, 5_000))])
        .then(() => navigator.serviceWorker.register('/sw.js'))
        .catch((e) => console.warn('inza: no service worker:', e))
    }
  }, [])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault()
        setPalette((p) => !p)
      }
      // ⌘Z / Ctrl+Z outside text fields; text fields keep their own undo.
      const t = e.target as HTMLElement
      if ((e.metaKey || e.ctrlKey) && !e.shiftKey && e.key.toLowerCase() === 'z'
        && !t.closest('input, textarea, select, [contenteditable]') && !document.querySelector('.scrim')) {
        e.preventDefault()
        ;((path.startsWith('/study') && screenUndo.current) || undo)()
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  })

  if (!ready) return null
  return (
    <div className="app">
      <header className="topbar">
        <Link to="/" className="brand"><span className="brand__mark" aria-hidden="true" />Inza</Link>
        <nav aria-label="Main">
          {NAV.map((n) => {
            const on = n.to === '/' ? path === '/' || path.startsWith('/study') : path.startsWith(n.to)
            return (
              <Link key={n.to} to={n.to} className="btn btn--ghost btn--sm" aria-current={on ? 'page' : undefined}>
                {'short' in n ? <><span className="hide-sm">{n.label}</span><span className="show-sm">{n.short}</span></> : n.label}
                {n.to === '/conflicts' ? <OpenIssues /> : null}
              </Link>
            )
          })}
        </nav>
        <div className="topbar__end">
          <SyncBadge />
          <span className="hint-side hide-sm">
            <button type="button" className="btn btn--ghost btn--sm" onClick={() => setPalette(true)} aria-keyshortcuts="Meta+K">Search</button>
            <kbd className="kbd" aria-hidden="true">{modK}</kbd>
          </span>
        </div>
      </header>
      <Fatal />
      <Outlet />
      {palette ? <Palette onClose={() => setPalette(false)} onUndo={undo} /> : null}
      {toast ? <div className="toast" role="status">{toast}</div> : null}
    </div>
  )
}

/** The number of open sync issues (SYNC §8.5), so a conflict that a sync
 *  brought is not missed. */
function OpenIssues() {
  const { data } = useCore(() => core.call<Issues>('issues'), [], (ops) => ops.includes('sync') || ops.includes('call:resolve_conflict'))
  const n = data ? data.conflicts.length + data.rejected.length : 0
  return n ? <span className="badge badge--warn" aria-label={`, ${fmtInt(n)} open`}>{fmtInt(n)}</span> : null
}

function SyncBadge() {
  const s = useSyncStatus()
  const [, tick] = useState(0)
  useEffect(() => {
    const t = setInterval(() => tick((x) => x + 1), 30_000)
    return () => clearInterval(t)
  }, [])
  switch (s.state) {
    case 'signed_out':
      return <Link to="/settings" className="badge badge--neutral" title="Changes stay on this device. Sign in to sync.">Not signed in</Link>
    case 'syncing':
      return <span className="badge badge--neutral">Syncing…</span>
    case 'offline':
      return <span className="badge badge--warn" title={s.message}><i className="led" />Offline</span>
    case 'error':
    case 'outdated':
    case 'blocked':
      return <Link to="/settings" className="badge badge--learn" title={s.message}><i className="led" />Not synced</Link>
    case 'idle':
      if (s.unacked > 0) return <span className="badge badge--warn" title={`${fmtInt(s.unacked)} changes wait for sync`}><i className="led" />Not synced</span>
      return <span className="badge badge--neutral" title={`Last sync ${ago(s.lastSync)}`}>Synced</span>
  }
}

/** Shown on every page when the database cannot open (for example, the
 *  browser blocks storage in a private window). */
function Fatal() {
  useSyncStatus()
  if (!core.fatal) return null
  return (
    <div className="main" style={{ flex: 'none', paddingBottom: 0 }}>
      <ErrorNotice error={fatalText(core.fatal)} />
    </div>
  )
}
