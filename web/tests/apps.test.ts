import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import type { AppPage } from '../src/proto/AppPage.ts'
import type { PageRules } from '../src/proto/PageRules.ts'
import { shelf } from '../tools/pack.ts'
import { answers, sent, unsent } from './hub.ts'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const hub = path.join(web, 'tests', 'apps', 'transport.ts')
const HTML = 'a'.repeat(64)
const RESULT = 'b'.repeat(64)
let server: ViteDevServer
let browser: Browser
let base: string
let html = ''

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'apps'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      shelf(() => []),
      {
        name: 'heard-hub',
        enforce: 'pre',
        resolveId: (source, importer) => (/(^|\/)transport$/.test(source) && importer?.startsWith(src) ? hub : null),
        configureServer: (s) => {
          s.middlewares.use('/blob', (req, res) => {
            res.end(req.url?.includes(RESULT) ? JSON.stringify({ content: [], structuredContent: { tide: 'low' } }) : html)
          })
        },
      },
    ],
  })
  await server.listen()
  base = server.resolvedUrls!.local[0]
  browser = await chromium.launch()
})

after(async () => {
  await browser?.close()
  await server?.close()
})

const RULES: PageRules = { connect: [], resources: [], frames: [], base: [], permissions: [] }

const page = (more: Partial<AppPage> = {}): AppPage => ({
  server: 'tideboard',
  tool: 'tide_table',
  title: 'Tides',
  uri: 'ui://tideboard/tides',
  html: { media_type: 'text/html;profile=mcp-app', sha256: HTML, size: 1 },
  input: { place: 'skagen' },
  result: { media_type: 'application/json', sha256: RESULT, size: 1 },
  status: 'completed',
  ...more,
})

const BRIDGE = `
  let count = 0
  const waiting = new Map()
  const heard = []
  const say = (m) => parent.postMessage({ jsonrpc: '2.0', ...m }, '*')
  const ask = (method, params = {}) => new Promise((done) => { const id = ++count; waiting.set(id, done); say({ id, method, params }) })
  addEventListener('message', (e) => {
    if (e.data?.jsonrpc !== '2.0') return
    if (e.data.method) return heard.push([e.data.method, e.data.params])
    waiting.get(e.data.id)?.(e.data)
  })`

async function shown(body: string, given: AppPage, run: (page: Page, outside: string[]) => Promise<void>) {
  const context = await browser.newContext()
  const outside: string[] = []
  context.on('request', (r) => {
    if (r.url().startsWith('https:')) outside.push(r.url())
  })
  context.on('requestfailed', (r) => {
    if (r.failure()?.errorText === 'csp') outside.splice(outside.indexOf(r.url()), 1)
  })
  const p = await context.newPage()
  p.on('websocket', (w) => w.url().includes('elsewhere') && outside.push(w.url()))
  html = body
  try {
    await p.goto(`${base}tests/apps/index.html`)
    await p.evaluate((given) => window.shows(JSON.parse(given)), JSON.stringify(given))
    await run(p, outside)
  } finally {
    await context.close()
  }
}

const said = async (p: Page) => {
  const at = p.frameLocator('iframe').locator('#said')
  await at.filter({ hasText: /./ }).waitFor()
  return JSON.parse((await at.textContent())!) as unknown
}

test('a page reaches the addresses it was given and nothing else: not Corra, not its storage, not another window', async () => {
  const body = `<p id="said"></p><script>
    const tried = (name, run) => new Promise((done) => {
      try { Promise.resolve(run()).then(() => done(name), () => done('')) } catch { done('') }
      setTimeout(() => done(''), 3000)
    })
    const loads = (el, src) => new Promise((yes, no) => { el.onload = yes; el.onerror = no; el.src = src; document.body.append(el) })
    addEventListener('load', () => Promise.all([
      tried('nothing', () => fetch('https://api.tideboard.test/depths').catch(() => {})),
      tried('the app', () => parent.document.title),
      tried('storage', () => parent.localStorage.length + localStorage.length),
      tried('cookies', () => document.cookie),
      tried('the hub', () => fetch('${base}app')),
      tried('the hub without asking', () => fetch('${base}app', { mode: 'no-cors' })),
      tried('a file of the hub', () => fetch('/blob/${RESULT}', { mode: 'no-cors', credentials: 'include' })),
      tried('the internet', () => fetch('https://elsewhere.test/fetch', { mode: 'no-cors' })),
      tried('an image', () => loads(new Image(), 'https://elsewhere.test/image')),
      tried('a script', () => loads(document.createElement('script'), 'https://elsewhere.test/script')),
      tried('a socket', () => new Promise((yes, no) => { const s = new WebSocket('wss://elsewhere.test/'); s.onopen = yes; s.onerror = no })),
      tried('the window', () => { top.location = 'https://elsewhere.test/top' }),
      tried('a popup', () => { if (!open('https://elsewhere.test/popup')) throw 0 }),
      tried('WebRTC', () => new RTCPeerConnection()),
    ]).then((all) => { said.textContent = JSON.stringify(all.filter(Boolean)) }))
  </script>`
  const rules = { ...RULES, connect: ['https://api.tideboard.test'] }
  await shown(body, page({ rules }), async (p, outside) => {
    assert.deepEqual(await said(p), ['nothing'])
    assert.deepEqual(outside, ['https://api.tideboard.test/depths'])
    assert.match(p.url(), /tests\/apps/)
  })
})

test('rules that name Corra itself, or try to slip in more rules, give nothing', async () => {
  await shown('<p>hi</p>', page(), async (p) => {
    const policy = await p.evaluate((rules) => window.policy(rules, ['corra.home.test']), {
      ...RULES,
      connect: [
        'https://corra.home.test',
        'wss://CORRA.home.test:443',
        'https://*.home.test',
        'https://*.test',
        'http://api.test',
        'https:',
        '*',
        'https://api.test; script-src *',
        'https://api.test',
      ],
      resources: ["'self'", 'https://cdn.test'],
    })
    const given = Object.fromEntries(policy.split('; ').map((d) => [d.split(' ')[0], d.split(' ').slice(1).join(' ')]))
    assert.equal(given['connect-src'], 'https://api.test')
    assert.equal(given['img-src'], 'data: blob: https://cdn.test')
    assert.deepEqual([given['default-src'], given['frame-src'], given['form-action']], ["'none'", "'none'", "'none'"])
  })
})

test('what a page asks goes out for its own event alone, and nothing but its server’s tools and files does', async () => {
  const body = `<p id="said"></p><script>${BRIDGE}
    parent.postMessage({ op: 'list_env' }, '*')
    parent.postMessage({ t: 'snapshot', threads: [] }, '*')
    Promise.all([
      ask('tools/call', { name: 'tide_table', arguments: { week: 2 }, thread: 't2', seq: 1, op: 'list_env' }),
      ask('send', { thread: 't2', input: [] }),
      ask('page_ask', { thread: 't2', seq: 1, method: 'tools/call', params: {} }),
      ask('ui/open-link', { url: 'javascript:alert(1)' }),
      ask('ui/open-link', { url: 'corra-app://local/' }),
      ask('ui/request-display-mode', { mode: 'fullscreen' }),
    ]).then((all) => { said.textContent = JSON.stringify(all.map((a) => a.result ?? a.error.code)) })
  </script>`
  await shown(body, page(), async (p) => {
    assert.deepEqual(await said(p), [{}, -32601, -32601, -32602, -32602, { mode: 'inline' }])
    assert.deepEqual(await sent(p, 'page_ask'), {
      op: 'page_ask',
      thread: 't1',
      seq: 7,
      method: 'tools/call',
      params: { name: 'tide_table', arguments: { week: 2 }, thread: 't2', seq: 1, op: 'list_env' },
    })
    assert.deepEqual(await p.evaluate(() => window.heard), [])
  })
})

test('frames inside a page stay out, but for the sites its server named', async () => {
  const body = `<div id="all"></div><p id="said"></p><script>${BRIDGE}
    const frame = (more) => Object.assign(document.createElement('iframe'), more)
    onload = () => {
      all.append(
        frame({ id: 'named', src: 'https://frames.tideboard.test/map' }),
        frame({ id: 'other', src: 'https://elsewhere.test/' }),
        frame({ id: 'inline', srcdoc: '<script>new RTCPeerConnection()<\\/script>' }),
        frame({ id: 'both', src: 'https://frames.tideboard.test/', srcdoc: 'hi' }),
      )
      setTimeout(() => {
        named.setAttribute('srcdoc', 'hi')
        const before = [...all.children].map((f) => f.id)
        setTimeout(() => { said.textContent = JSON.stringify([before, [...all.children].map((f) => f.id)]) }, 50)
      }, 800)
    }
  </script>`
  const rules = { ...RULES, frames: ['https://frames.tideboard.test'] }
  await shown(body, page({ rules }), async (p, outside) => {
    assert.deepEqual(await said(p), [['named'], []])
    assert.deepEqual(outside, ['https://frames.tideboard.test/map'])
  })
})

test('a window that isn’t the page’s own can’t ask in its name', async () => {
  await shown(`<p id="said">[]</p>`, page(), async (p) => {
    await said(p)
    const heard = p.evaluate(() => new Promise((done) => addEventListener('message', (e) => done(e.data.params.name))))
    await p.evaluate(() => {
      const ask = { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name: 'a stranger' } }
      const other = document.createElement('iframe')
      other.srcdoc = `<script>parent.postMessage(${JSON.stringify(ask)}, '*')</script>`
      document.body.append(other)
    })
    assert.equal(await heard, 'a stranger')
    assert.ok(await unsent(p, 'page_ask'))
  })
})

test('a page hears the call’s input once, then its answer, and how Corra looks', async () => {
  const body = `<p id="said"></p><script>${BRIDGE}
    ask('ui/initialize', { protocolVersion: '2026-01-26' }).then(({ result }) => {
      say({ method: 'ui/notifications/initialized' })
      setTimeout(() => { said.textContent = JSON.stringify([result.protocolVersion, result.hostContext.theme, !!result.hostContext.styles.variables['--color-text-primary'], heard]) }, 600)
    })
  </script>`
  await shown(body, page(), async (p) => {
    assert.deepEqual(await said(p), [
      '2026-01-26',
      'light',
      true,
      [
        ['ui/notifications/tool-input', { arguments: { place: 'skagen' } }],
        ['ui/notifications/tool-result', { content: [], structuredContent: { tide: 'low' } }],
      ],
    ])
  })
})

test('the camera, a link and a message wait for your yes', async () => {
  const body = `<button id="go">Map</button><button id="tell">Tell</button><p id="said"></p><script>${BRIDGE}
    go.onclick = () => ask('ui/open-link', { url: 'https://tideboard.test/map' }).then((a) => { said.textContent = JSON.stringify(!!a.result) })
    tell.onclick = () => ask('ui/message', { role: 'user', content: [{ type: 'text', text: 'Plan around low tide.' }] })
  </script>`
  await shown(body, page({ rules: { ...RULES, permissions: ['camera', 'usb'] } }), async (p, outside) => {
    const frame = p.locator('iframe')
    assert.ok(!(await frame.getAttribute('allow')))
    await p.getByRole('button', { name: 'Allow' }).click()
    await p.waitForFunction(() => document.querySelector('iframe')?.getAttribute('allow') === 'camera *')

    const inside = p.frameLocator('iframe')
    await inside.getByRole('button', { name: 'Map' }).click()
    await p.getByText('https://tideboard.test/map').waitFor()
    assert.deepEqual(outside, [])
    await p.getByRole('button', { name: 'No' }).click()
    assert.equal(await said(p), false)
    assert.deepEqual(outside, [])
    await inside.getByRole('button', { name: 'Map' }).click()
    const opened = p.context().waitForEvent('page')
    await p.getByRole('button', { name: 'Open', exact: true }).click()
    await opened
    assert.equal(await said(p), true)

    await inside.getByRole('button', { name: 'Tell' }).click()
    await p.getByText('Plan around low tide.').waitFor()
    assert.equal(await p.evaluate(() => window.draft()), null)
    await p.getByRole('button', { name: /message box/ }).click()
    assert.deepEqual(await p.evaluate(() => window.draft()), [[{ type: 'text', text: 'Plan around low tide.' }]])
  })
})

test('a refusal from the server reaches the page as one', async () => {
  const body = `<button id="go">Go</button><p id="said"></p><script>${BRIDGE}
    go.onclick = () => ask('tools/call', { name: 'x' }).then((a) => { said.textContent = JSON.stringify(a.error) })
  </script>`
  await shown(body, page(), async (p) => {
    await answers(p, 'page_ask', { error: { code: -32001, message: 'switched off' } })
    await p.frameLocator('iframe').getByRole('button', { name: 'Go' }).click()
    assert.deepEqual(await said(p), { code: -32001, message: 'switched off' })
  })
})
