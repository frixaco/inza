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
  ],
})
