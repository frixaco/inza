import { createHash } from 'node:crypto'
import { readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { type Plugin, defineConfig } from 'vite'
import { tanstackStart } from '@tanstack/react-start/plugin/vite'
import viteReact from '@vitejs/plugin-react'

const repo = fileURLToPath(new URL('../..', import.meta.url))
// The Rust server (crates/server) for sync and the dev issuer during `vite dev`.
const server = process.env.INZA_SERVER ?? 'http://localhost:8080'

/** Writes the service worker (src/sw.js) next to the client build, with
 *  the build files to precache. Fonts (about 700 subset files) are left
 *  to the runtime cache. */
function serviceWorker(): Plugin {
  return {
    name: 'inza-service-worker',
    apply: 'build',
    applyToEnvironment: (env) => env.name === 'client',
    writeBundle(out, bundle) {
      const dir = out.dir!
      const files = [...Object.keys(bundle), ...readdirSync(join(dir, '..', '..', 'public'))]
        .filter((f) => !/\.(woff2?|map)$/.test(f) && f !== 'sw.js')
        .map((f) => `/${f}`)
        .sort()
      const src = readFileSync(fileURLToPath(new URL('./src/sw.js', import.meta.url)), 'utf8')
      const version = createHash('sha256').update(src).update(files.join('\n')).digest('hex').slice(0, 16)
      writeFileSync(
        join(dir, 'sw.js'),
        src.replace('self.__VERSION__', JSON.stringify(version)).replace('self.__PRECACHE__', JSON.stringify(files)),
      )
    },
  }
}

/** Puts a Content Security Policy into the app shell (dist/client/index.html,
 *  written by the SPA prerender): script only from the app's own files and
 *  the shell's inline scripts, by hash. A card is drawn from the core's
 *  sanitized tree, so this is the second wall: markup that got past the
 *  sanitizer still cannot run script next to the sign-in tokens.
 *  Requests (`connect-src`) may go to any origin: the sync server, the
 *  sign-in provider and the media bucket are set where the app is
 *  deployed. */
function contentSecurityPolicy(): Plugin {
  return {
    name: 'inza-csp',
    apply: 'build',
    // After the prerender: TanStack Start's `post` plugin, `post` step.
    enforce: 'post',
    buildApp: {
      order: 'post',
      handler(builder) {
        const client = builder.environments.client.config
        const file = join(client.root, client.build.outDir, 'index.html')
        const html = readFileSync(file, 'utf8')
        const hashes = [...html.matchAll(/<script(?![^>]*\bsrc=)[^>]*>([\s\S]*?)<\/script>/g)]
          .map((m) => `'sha256-${createHash('sha256').update(m[1]).digest('base64')}'`)
        const policy = [
          "default-src 'self'",
          `script-src 'self' ${[...new Set(hashes)].join(' ')}`,
          // Inline style stays allowed: CSS cannot run script.
          "style-src 'self' 'unsafe-inline'",
          // Media are blob URLs, SVG images data URLs (src/lib/media.ts).
          "img-src 'self' blob: data:",
          "media-src 'self' blob:",
          "connect-src 'self' blob: https: http: wss: ws:",
          "object-src 'none'",
          "base-uri 'none'",
          "form-action 'self'",
        ].join('; ')
        if (!html.includes('<meta charSet="utf-8"/>')) throw new Error('inza-csp: no charset meta in index.html')
        writeFileSync(file, html.replace('<meta charSet="utf-8"/>', `$&<meta http-equiv="Content-Security-Policy" content="${policy}"/>`))
      },
    },
  }
}

export default defineConfig({
  resolve: {
    alias: {
      // wasm-bindgen output of crates/wasm (build with `bun run wasm`).
      'inza-wasm': `${repo}crates/wasm/pkg/inza_wasm.js`,
      // The design system is the single source of the app's CSS.
      'design-system': `${repo}design-system`,
    },
  },
  server: {
    fs: { allow: [repo] },
    proxy: {
      '/v1': { target: server, ws: true, changeOrigin: true },
      '/dev-issuer': { target: server, changeOrigin: true },
      '/.well-known': { target: server, changeOrigin: true },
    },
  },
  worker: { format: 'es' },
  plugins: [
    tanstackStart({
      spa: {
        enabled: true,
        // The server falls back to index.html for unknown paths.
        prerender: { outputPath: '/index.html' },
      },
    }),
    viteReact(),
    serviceWorker(),
    contentSecurityPolicy(),
  ],
})
