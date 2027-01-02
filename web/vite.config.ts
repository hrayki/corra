import { defineConfig } from 'vite'
import solid from 'vite-plugin-solid'
import tailwindcss from '@tailwindcss/vite'
import { glyphs } from './glyphs.ts'
import { pages } from './pages.ts'

const hub = process.env.CORRA_HUB ?? 'http://127.0.0.1:7810'

export default defineConfig({
  plugins: [glyphs(), pages(), solid(), tailwindcss()],
  server: {
    port: 7820,
    strictPort: true,
    proxy: {
      '/app': { target: hub.replace(/^http/, 'ws'), ws: true },
      '/auth': hub,
      '/download': hub,
      '/upload': hub,
      '/media': hub,
      '/blob': hub,
      '/themes': hub,
    },
  },
  build: {
    target: 'es2023',
    sourcemap: false,
    assetsInlineLimit: 0,
    rolldownOptions: { output: { codeSplitting: { groups: [{ name: 'app', tags: ['$initial'] }] } } },
  },
  worker: { format: 'es' },
})
