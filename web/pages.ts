import fs from 'node:fs'
import path from 'node:path'
import type { Plugin } from 'vite'

const shell = path.join(import.meta.dirname, 'public', 'page.html')

export const pages = (): Plugin => ({
  name: 'corra-pages',
  configureServer(server) {
    server.middlewares.use((req, _res, next) => {
      if (req.url?.split('?')[0] === '/app.html') req.url = '/page.html'
      next()
    })
  },
  generateBundle() {
    this.emitFile({ type: 'asset', fileName: 'app.html', source: fs.readFileSync(shell) })
  },
})
