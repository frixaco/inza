import { HeadContent, Link, Outlet, Scripts, createRootRoute, useRouterState } from '@tanstack/react-router'
import { type ReactNode, useEffect, useState } from 'react'
import appCss from '../styles.css?url'
import { themeBootScript } from '../lib/theme'
import { core } from '../core/client'
import { useSyncStatus } from '../core/hooks'
import { ago, fmtInt, modK } from '../lib/format'
import { Palette } from '../components/Palette'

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
  { to: '/conflicts', label: 'Conflicts' },
  { to: '/settings', label: 'Settings' },
] as const

function App() {
  const [ready, setReady] = useState(false)
  const [palette, setPalette] = useState(false)
  const path = useRouterState({ select: (s) => s.location.pathname })

  useEffect(() => {
    core.start()
    setReady(true)
    // Offline start and navigation (src/sw.js); the dev server has none.
    if (import.meta.env.PROD) navigator.serviceWorker?.register('/sw.js').catch((e) => console.warn('inza: no service worker:', e))
  }, [])

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault()
        setPalette((p) => !p)
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [])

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
                {n.label}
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
      {palette ? <Palette onClose={() => setPalette(false)} /> : null}
    </div>
  )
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
      <div className="notice notice--error" role="alert">
        <span className="error-text">Inza cannot open its database in this browser: {core.fatal.message}</span>
      </div>
    </div>
  )
}
