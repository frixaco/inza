// The service worker: the app opens and moves between screens without a
// network (ABOUT.md, Clients: web works offline). The build (vite.config.ts)
// writes it to dist/client/sw.js and fills in the list of build files and
// a version of the build.
//
// - Install: every build file except fonts goes into this version's cache.
//   Build files have hashed names, so a copy is used without a request:
//   the wasm from the cache `inza-files` (the core worker puts it there),
//   other files from the HTTP cache (the page has just loaded them).
// - Pages: the network first, else the cached app shell (`/`), so an
//   online reload always gets the newest build.
// - Build files (hashed names): the cache first; on a miss the network,
//   kept for later (fonts arrive this way, only the subsets in use).
// - The server API (/v1, sign-in) never goes through the cache.

const VERSION = self.__VERSION__
const PRECACHE = self.__PRECACHE__
const CACHE = `inza-${VERSION}`
const NO_CACHE = ['/v1/', '/.well-known/', '/dev-issuer/']

self.addEventListener('install', (e) => {
  const req = (f) => (f.startsWith('/assets/') ? new Request(f, { cache: 'force-cache' }) : f)
  e.waitUntil(
    caches.open(CACHE).then(async (c) => {
      const files = await caches.open('inza-files')
      const todo = []
      for (const f of ['/', ...PRECACHE]) {
        const hit = f.startsWith('/assets/') ? await files.match(f) : undefined
        if (hit) await c.put(f, hit)
        else todo.push(req(f))
      }
      await c.addAll(todo)
      await caches.delete('inza-files')
      await self.skipWaiting()
    }),
  )
})

self.addEventListener('activate', (e) => {
  e.waitUntil(
    caches
      .keys()
      .then((keys) => Promise.all(keys.filter((k) => k.startsWith('inza-') && k !== CACHE).map((k) => caches.delete(k))))
      .then(() => self.clients.claim()),
  )
})

/** The server answers unknown paths with index.html: never keep that as a
 *  build file. */
const usable = (req, res) => res.ok && !(new URL(req.url).pathname.startsWith('/assets/') && (res.headers.get('content-type') ?? '').includes('text/html'))

self.addEventListener('fetch', (e) => {
  const req = e.request
  const url = new URL(req.url)
  if (req.method !== 'GET' || url.origin !== location.origin || NO_CACHE.some((p) => url.pathname.startsWith(p))) return
  if (req.mode === 'navigate') {
    e.respondWith(fetch(req).catch(() => caches.match('/', { cacheName: CACHE }).then((r) => r ?? Response.error())))
    return
  }
  e.respondWith(
    caches.match(req, { cacheName: CACHE }).then(
      (hit) =>
        hit ??
        fetch(req).then((res) => {
          if (usable(req, res)) {
            const copy = res.clone()
            e.waitUntil(caches.open(CACHE).then((c) => c.put(req, copy)))
          }
          return res
        }),
    ),
  )
})
