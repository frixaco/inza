// Sign-in (ABOUT.md, Auth), the same way the desktop app and the CLI do it:
// the server's protected resource metadata (RFC 9728) names the issuer.
//
// - The server's dev issuer (local development): a token for a typed name.
// - Any other issuer (WorkOS AuthKit, or any OIDC provider when self-hosted):
//   OAuth authorization code with PKCE. The browser goes to the issuer and
//   comes back to `/auth/callback`.
//
// Nothing here is specific to WorkOS. The rest of the app only calls
// `getToken()`.

/** Build-time configuration (Vite env). */
export const config = {
  /** Sync server origin. Empty: the origin that serves the app. */
  server: (import.meta.env.VITE_INZA_SERVER as string | undefined) ?? '',
  /** The OAuth client ID registered with the issuer (not needed for the dev
   *  issuer). */
  clientId: import.meta.env.VITE_INZA_CLIENT_ID as string | undefined,
}

export interface Session {
  /** The account ID the server gives this token (`GET /v1/api/me`). */
  account: string
  /** The name typed for the dev issuer, else the account. */
  name: string
  dev: boolean
  accessToken: string
  /** Unix ms. */
  expiresAt: number
  refreshToken?: string
  tokenEndpoint?: string
}

export interface Issuer {
  issuer: string
  /** The resource indicator for tokens (RFC 8707): the server URL. */
  resource: string
  dev: boolean
}

const SESSION = 'inza.session'
const PENDING = 'inza.signin'
export const CALLBACK_PATH = '/auth/callback'

export function session(): Session | null {
  try {
    const s = JSON.parse(localStorage.getItem(SESSION) ?? 'null')
    return s && typeof s.accessToken === 'string' && typeof s.account === 'string' ? s : null
  } catch {
    return null
  }
}

function save(s: Session | null) {
  if (s) localStorage.setItem(SESSION, JSON.stringify(s))
  else localStorage.removeItem(SESSION)
}

async function getJson(url: string, init?: RequestInit): Promise<any> {
  let r: Response
  try {
    r = await fetch(url, init)
  } catch {
    throw new Error(`${new URL(url, location.href).host} cannot be reached.`)
  }
  const body = await r.json().catch(() => null)
  if (!r.ok) {
    const why = body?.error_description ?? body?.error ?? `HTTP ${r.status}`
    throw new Error(`${new URL(url, location.href).pathname}: ${why}`)
  }
  return body
}

/** The issuer the server trusts. */
export async function discover(): Promise<Issuer> {
  const prm = await getJson(`${config.server}/.well-known/oauth-protected-resource`)
  const issuer = String(prm?.authorization_servers?.[0] ?? '').replace(/\/+$/, '')
  if (!issuer) throw new Error('The server names no sign-in provider.')
  return { issuer, resource: String(prm.resource ?? location.origin), dev: issuer.endsWith('/dev-issuer') }
}

interface TokenAnswer {
  access_token: string
  expires_in?: number
  refresh_token?: string
}

/** Asks the server which account the token belongs to, and stores the
 *  session. */
async function establish(t: TokenAnswer, extra: Pick<Session, 'dev' | 'tokenEndpoint'> & { name?: string }): Promise<Session> {
  const me = await getJson(`${config.server}/v1/api/me`, { headers: { Authorization: `Bearer ${t.access_token}` } })
  const s: Session = {
    account: String(me.account),
    name: extra.name ?? String(me.account),
    dev: extra.dev,
    accessToken: t.access_token,
    expiresAt: Date.now() + (t.expires_in ?? 3600) * 1000,
    refreshToken: t.refresh_token,
    tokenEndpoint: extra.tokenEndpoint,
  }
  save(s)
  return s
}

/** The dev issuer lives on the server, so it is always called through the
 *  server origin (the issuer URL may name a host the browser cannot use). */
async function devToken(name: string): Promise<TokenAnswer> {
  return getJson(`${config.server}/dev-issuer/token`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ sub: name, ttl_s: 30 * 24 * 3600 }),
  })
}

export async function signInDev(name: string): Promise<Session> {
  return establish(await devToken(name), { dev: true, name })
}

const b64url = (bytes: Uint8Array) => btoa(String.fromCharCode(...bytes)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '')

function randomString(bytes: number): string {
  return b64url(crypto.getRandomValues(new Uint8Array(bytes)))
}

/** The S256 code challenge of a PKCE verifier (RFC 7636). */
export async function codeChallenge(verifier: string): Promise<string> {
  return b64url(new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(verifier))))
}

async function issuerMetadata(issuer: string): Promise<{ authorization_endpoint?: string; token_endpoint?: string }> {
  try {
    return await getJson(`${issuer}/.well-known/oauth-authorization-server`)
  } catch {
    return getJson(`${issuer}/.well-known/openid-configuration`)
  }
}

interface Pending {
  state: string
  verifier: string
  tokenEndpoint: string
  redirect: string
  /** Where to go after sign-in. */
  back: string
}

/** Sends the browser to the issuer's sign-in page. */
export async function beginSignIn(issuer: Issuer, back = '/settings'): Promise<never> {
  if (!config.clientId) throw new Error('This build has no OAuth client ID (VITE_INZA_CLIENT_ID).')
  const meta = await issuerMetadata(issuer.issuer)
  if (!meta.authorization_endpoint || !meta.token_endpoint) throw new Error(`${issuer.issuer} offers no browser sign-in.`)
  const p: Pending = {
    state: randomString(16),
    verifier: randomString(32),
    tokenEndpoint: meta.token_endpoint,
    redirect: location.origin + CALLBACK_PATH,
    back,
  }
  localStorage.setItem(`${PENDING}.${p.state}`, JSON.stringify({ ...p, at: Date.now() }))
  const url = new URL(meta.authorization_endpoint)
  url.search = new URLSearchParams({
    response_type: 'code',
    client_id: config.clientId,
    redirect_uri: p.redirect,
    code_challenge: await codeChallenge(p.verifier),
    code_challenge_method: 'S256',
    scope: 'openid profile offline_access',
    state: p.state,
    resource: issuer.resource,
  }).toString()
  location.assign(url.toString())
  return new Promise<never>(() => {})
}

async function tokenRequest(endpoint: string, form: Record<string, string>): Promise<TokenAnswer> {
  const t = await getJson(endpoint, {
    method: 'POST',
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams(form),
  })
  if (typeof t?.access_token !== 'string') throw new Error('The sign-in provider sent no access token.')
  return t
}

/** Finishes a sign-in on `/auth/callback`. Returns the path to go back to. */
export async function completeSignIn(params: URLSearchParams): Promise<string> {
  // Kept in localStorage by state, so a provider that returns in another
  // tab (an email link) still finishes. Each sign-in can be used once.
  const key = `${PENDING}.${params.get('state') ?? ''}`
  const p: (Pending & { at: number }) | null = JSON.parse(localStorage.getItem(key) ?? 'null')
  localStorage.removeItem(key)
  if (params.get('error')) throw new Error(`Sign-in failed: ${params.get('error_description') ?? params.get('error')}`)
  if (!p || params.get('state') !== p.state || Date.now() - p.at > 15 * 60_000) throw new Error('This sign-in link is not from this browser, or it is too old. Sign in again.')
  const code = params.get('code')
  if (!code) throw new Error('The sign-in provider sent no code. Sign in again.')
  const t = await tokenRequest(p.tokenEndpoint, {
    grant_type: 'authorization_code',
    code,
    redirect_uri: p.redirect,
    client_id: config.clientId ?? '',
    code_verifier: p.verifier,
  })
  await establish(t, { dev: false, tokenEndpoint: p.tokenEndpoint })
  return p.back
}

export function signOut() {
  save(null)
}

/** A valid access token, refreshed when it expires within a minute; null
 *  when signed out or when the session cannot be renewed. One tab refreshes
 *  at a time (Web Lock), because providers rotate refresh tokens. */
export async function getToken(force = false): Promise<string | null> {
  const fresh = (s: Session | null) => s && !force && s.expiresAt - Date.now() > 60_000
  const s = session()
  if (!s) return null
  if (fresh(s)) return s.accessToken
  return navigator.locks.request('inza-token', async () => {
    const now = session()
    // Another tab may have renewed it while this one waited.
    if (!now) return null
    if (now.accessToken !== s.accessToken && now.expiresAt - Date.now() > 60_000) return now.accessToken
    try {
      const t = now.dev
        ? await devToken(now.name)
        : now.refreshToken && now.tokenEndpoint
          ? await tokenRequest(now.tokenEndpoint, { grant_type: 'refresh_token', refresh_token: now.refreshToken, client_id: config.clientId ?? '' })
          : null
      if (!t) return now.expiresAt > Date.now() ? now.accessToken : null
      save({
        ...now,
        accessToken: t.access_token,
        expiresAt: Date.now() + (t.expires_in ?? 3600) * 1000,
        refreshToken: t.refresh_token ?? now.refreshToken,
      })
      return t.access_token
    } catch {
      // Offline or refused: keep the token while it is valid.
      return now.expiresAt > Date.now() ? now.accessToken : null
    }
  })
}

// ---- one database per account ----

const DATABASES = 'inza.databases'
const LAST = 'inza.lastDatabase'
const FIRST = 'main.sqlite3'

/** The OPFS database file for the signed-in account. The first account to
 *  sign in takes over the database used before sign-in, so decks imported
 *  while signed out sync to it; every other account gets its own file.
 *  Signed out, the last used database stays open. */
export function databaseName(): string {
  const s = session()
  if (!s) return localStorage.getItem(LAST) ?? FIRST
  const map: Record<string, string> = JSON.parse(localStorage.getItem(DATABASES) ?? '{}')
  let name = map[s.account]
  if (!name) {
    name = Object.values(map).includes(FIRST) ? `account-${s.account.replace(/[^A-Za-z0-9_-]/g, '_')}.sqlite3` : FIRST
    map[s.account] = name
    localStorage.setItem(DATABASES, JSON.stringify(map))
  }
  localStorage.setItem(LAST, name)
  return name
}
