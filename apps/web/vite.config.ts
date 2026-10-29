import { fileURLToPath } from 'node:url'
import { defineConfig } from 'vite'
import { tanstackStart } from '@tanstack/react-start/plugin/vite'
import viteReact from '@vitejs/plugin-react'

const repo = fileURLToPath(new URL('../..', import.meta.url))
// The Rust server (crates/server) for sync and the dev issuer during `vite dev`.
const server = process.env.INZA_SERVER ?? 'http://localhost:8080'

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
  ],
})
