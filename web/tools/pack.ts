import crypto from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import type { Plugin } from 'vite'

const HOLDS = /^[a-zA-Z0-9][\w.-]*\.(css|js|glsl|json|webp|avif|png|jpg|svg|woff2|bin)$/
const TYPES: Record<string, string> = {
  css: 'text/css',
  js: 'text/plain',
  glsl: 'text/plain',
  json: 'application/json',
  webp: 'image/webp',
  avif: 'image/avif',
  png: 'image/png',
  jpg: 'image/jpeg',
  svg: 'image/svg+xml',
  woff2: 'font/woff2',
}

type Mode = 'light' | 'dark'
export type Swatch = Record<string, string>
type Meta = {
  name: string
  modes: Mode[]
  swatches?: Partial<Record<Mode, Swatch>>
  scene?: { file: string; front?: boolean; files?: string[] }
  credits?: Partial<Record<Mode, string>>
}
export type Packed = {
  entry: Meta & {
    id: string
    api: number
    version: string
    files: Record<string, { sha256: string; size: number }>
  }
  bytes: Map<string, Buffer>
}

const sha256 = (data: Buffer | string) => crypto.createHash('sha256').update(data).digest('hex')

export function pack(dir: string, extra: { files?: Map<string, Buffer>; swatches?: Meta['swatches'] } = {}): Packed {
  const id = path.basename(path.resolve(dir))
  const meta: Meta = JSON.parse(fs.readFileSync(path.join(dir, 'theme.json'), 'utf8'))
  const bytes = new Map(extra.files ?? [])
  for (const name of fs.readdirSync(dir).toSorted()) {
    if (name === 'theme.json') continue
    if (!HOLDS.test(name)) throw new Error(`${id} can't hold ${name}`)
    bytes.set(name, fs.readFileSync(path.join(dir, name)))
  }
  if (!bytes.has('theme.css')) throw new Error(`${id} has no theme.css`)
  for (const name of [meta.scene?.file, ...(meta.scene?.files ?? [])]) {
    if (name && !bytes.has(name)) throw new Error(`${id} has no ${name}`)
  }
  const files = Object.fromEntries(
    [...bytes].toSorted(([a], [b]) => a.localeCompare(b)).map(([name, b]) => [name, { sha256: sha256(b), size: b.length }]),
  )
  const swatches = extra.swatches ?? meta.swatches ?? Object.fromEntries(meta.modes.map((m) => [m, {}]))
  const about = {
    name: meta.name,
    modes: meta.modes,
    swatches,
    ...(meta.scene && { scene: meta.scene }),
    ...(meta.credits && { credits: meta.credits }),
  }
  const made = Object.fromEntries(Object.entries(files).filter(([name]) => !extra.files?.has(name)))
  const version = sha256(JSON.stringify([about, made])).slice(0, 16)
  return { entry: { id, api: 1, version, ...about, files }, bytes }
}

const policy = (file: string): string =>
  (JSON.parse(fs.readFileSync(path.join(import.meta.dirname, '..', file), 'utf8')) as string[]).join('; ')

export function shelf(themes: () => Packed[]): Plugin {
  const app = policy('csp.json').replace("script-src 'self'", "script-src 'self' 'unsafe-inline'")
  const own: Record<string, string> = {
    '/scene.html': policy('csp-scene.json'),
    '/page.html': policy('csp-page.json'),
    '/app.html': policy('csp-app.json'),
  }
  return {
    name: 'corra-themes',
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const at = new URL(req.originalUrl ?? req.url ?? '/', 'http://localhost').pathname
        res.setHeader('content-security-policy', own[at] ?? app)
        if (at === '/themes') {
          res.setHeader('content-type', 'application/json')
          res.end(JSON.stringify(themes().map((t) => t.entry)))
          return
        }
        const m = at.match(/^\/themes\/([^/]+)\/([^/]+)\/([^/]+)$/)
        if (!m) return next()
        const found = themes().find((t) => t.entry.id === m[1] && t.entry.version === m[2])
        const bytes = found?.bytes.get(m[3])
        if (!bytes) {
          res.statusCode = 404
          res.end()
          return
        }
        const ext = m[3].split('.').pop() ?? ''
        res.setHeader('content-type', TYPES[ext] ?? 'application/octet-stream')
        res.end(bytes)
      })
    },
  }
}

export function place(out: string, t: Packed) {
  const dir = path.join(out, t.entry.id, t.entry.version)
  fs.mkdirSync(dir, { recursive: true })
  for (const [name, b] of t.bytes) fs.writeFileSync(path.join(dir, name), b)
  fs.writeFileSync(path.join(dir, 'theme.json'), JSON.stringify(t.entry))
  const at = path.join(out, 'list.json')
  const old: { themes: Packed['entry'][] } = fs.existsSync(at) ? JSON.parse(fs.readFileSync(at, 'utf8')) : { themes: [] }
  const themes = [...old.themes.filter((x) => x.id !== t.entry.id), t.entry].toSorted((a, b) => a.name.localeCompare(b.name))
  fs.writeFileSync(at, JSON.stringify({ themes }))
}
