// Sign-in. Production uses WorkOS AuthKit (ABOUT.md, Auth); local
// development uses the server's dev OIDC issuer (`POST /dev-issuer/token`,
// crates/server feature `dev-issuer`). The rest of the app only calls
// `getToken()`, so AuthKit plugs in here without touching sync.

export type AuthProvider = 'dev' | 'workos'

export interface Session {
  provider: AuthProvider
  /** The account subject (user ID). */
  sub: string
  token: string
  /** Unix ms. */
  expiresAt: number
}

/** Build-time configuration (Vite env). */
export const authConfig = {
  provider: (import.meta.env.VITE_AUTH_PROVIDER as AuthProvider | undefined) ?? 'dev',
  /** Sync server origin; empty means the origin that serves the app. */
  server: (import.meta.env.VITE_INZA_SERVER as string | undefined) ?? '',
  workosClientId: import.meta.env.VITE_WORKOS_CLIENT_ID as string | undefined,
}

const KEY = 'inza.session'

export function session(): Session | null {
  try {
    const s = JSON.parse(localStorage.getItem(KEY) ?? 'null')
    return s && typeof s.token === 'string' ? s : null
  } catch {
    return null
  }
}

function save(s: Session | null) {
  if (s) localStorage.setItem(KEY, JSON.stringify(s))
  else localStorage.removeItem(KEY)
}

async function mintDev(sub: string): Promise<Session> {
  const r = await fetch(`${authConfig.server}/dev-issuer/token`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ sub, ttl_s: 24 * 3600 }),
  })
  if (!r.ok) throw new Error(`dev issuer: HTTP ${r.status}${r.status === 404 ? ' (server runs without DEV_ISSUER=1?)' : ''}`)
  const j = (await r.json()) as { access_token: string; expires_in?: number }
  return {
    provider: 'dev',
    sub,
    token: j.access_token,
    expiresAt: Date.now() + (j.expires_in ?? 3600) * 1000,
  }
}

/** Signs in with the dev issuer as `sub`. */
export async function signInDev(sub: string): Promise<Session> {
  const s = await mintDev(sub)
  save(s)
  return s
}

/** WorkOS AuthKit sign-in. The seam for production: redirect to AuthKit
 *  (PKCE), and on the callback store a `Session` with provider `workos`. */
export async function signInWorkOS(): Promise<never> {
  throw new Error('WorkOS AuthKit sign-in is not configured in this build (set VITE_AUTH_PROVIDER=workos and implement the callback).')
}

export function signOut() {
  save(null)
}

/** A valid access token, refreshed when it is about to expire; null when
 *  signed out or the refresh fails. */
export async function getToken(force = false): Promise<string | null> {
  const s = session()
  if (!s) return null
  if (!force && s.expiresAt - Date.now() > 60_000) return s.token
  if (s.provider === 'dev') {
    try {
      return (await signInDev(s.sub)).token
    } catch {
      return null
    }
  }
  // AuthKit: refresh token exchange goes here.
  return s.expiresAt > Date.now() ? s.token : null
}

// ---- one database per account ----

const DBS = 'inza.databases'
const LAST = 'inza.lastDatabase'
const MAIN = 'main.sqlite3'

/** The OPFS database file for the signed-in account. The first account
 *  takes over the database that was used before sign-in, so decks imported
 *  while signed out sync to it; another account gets its own file. */
export function databaseName(): string {
  const s = session()
  if (!s) return localStorage.getItem(LAST) ?? MAIN
  const map: Record<string, string> = JSON.parse(localStorage.getItem(DBS) ?? '{}')
  let name = map[s.sub]
  if (!name) {
    name = Object.values(map).includes(MAIN) ? `acct-${s.sub.replace(/[^A-Za-z0-9_-]/g, '_')}.sqlite3` : MAIN
    map[s.sub] = name
    localStorage.setItem(DBS, JSON.stringify(map))
  }
  localStorage.setItem(LAST, name)
  return name
}
