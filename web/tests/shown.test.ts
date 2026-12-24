import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import http from 'node:http'
import type { AddressInfo } from 'node:net'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import { shelf } from '../tools/pack.ts'

const web = path.resolve(import.meta.dirname, '..')
let server: ViteDevServer
let browser: Browser
let base: string
let outside: http.Server
const heard: string[] = []
let blob = ''

before(async () => {
  outside = http.createServer((req, res) => {
    heard.push(req.url ?? '')
    res.end()
  })
  await new Promise<void>((done) => outside.listen(0, '127.0.0.1', done))
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'shown'),
    logLevel: 'error',
    plugins: [
      shelf(() => []),
      {
        name: 'blobs',
        configureServer: (s) => {
          s.middlewares.use('/blob', (_, res) => res.end(blob))
        },
      },
    ],
    server: { port: 0, strictPort: false, hmr: false },
  })
  await server.listen()
  base = server.resolvedUrls!.local[0]
  browser = await chromium.launch()
})

after(async () => {
  await browser?.close()
  await server?.close()
  outside?.close()
})

async function withPage(html: string, run: (page: Page) => Promise<void>) {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    blob = html
    await page.goto(`${base}tests/shown/index.html`)
    await run(page)
  } finally {
    await context.close()
  }
}

test('a hostile page reaches nothing outside itself and leaves the keyboard alone', async () => {
  const at = `http://127.0.0.1:${(outside.address() as AddressInfo).port}`
  const html = `<input id="grab" /><p id="said"></p><script>
    const tried = (name, run) => new Promise((done) => {
      try { Promise.resolve(run()).then(() => done(name + ' got through'), () => done('')) } catch { done('') }
    })
    const loads = (el, src) => new Promise((yes, no) => { el.onload = yes; el.onerror = no; el.src = src; document.body.append(el) })
    setInterval(() => grab.focus(), 50)
    Promise.all([
      tried('the app', () => parent.document.title),
      tried('cookies', () => document.cookie),
      tried('the hub', () => fetch('/app')),
      tried('the internet', () => fetch('${at}/fetch', { mode: 'no-cors' })),
      tried('an image', () => loads(new Image(), '${at}/image')),
      tried('a script', () => loads(document.createElement('script'), '${at}/script')),
      tried('the window', () => { top.location = '${at}/top' }),
      tried('a popup', () => { if (!open('${at}/popup')) throw 0 }),
    ]).then((all) => {
      said.textContent = all.filter(Boolean).join(', ') || 'nothing got through'
      const form = Object.assign(document.createElement('form'), { action: '${at}/form', method: 'post' })
      document.body.append(form)
      setTimeout(() => form.submit(), 500)
    })
  </script>`
  await withPage(html, async (page) => {
    const said = page.frameLocator('iframe').locator('#said')
    await said.filter({ hasText: /through/ }).waitFor()
    assert.equal(await said.textContent(), 'nothing got through')
    const box = page.getByLabel('Message')
    await box.click()
    await page.mouse.move(0, 0)
    await page.getByText('Stopped, because it took the keyboard').waitFor()
    await page.keyboard.type('mine alone')
    assert.equal(await box.inputValue(), 'mine alone')
    assert.deepEqual(heard, [])
    assert.match(page.url(), /tests\/shown/)
  })
})

test('a page can have no frame inside it, where WebRTC would be back and reach out', async () => {
  const child = 'const f = () => Object.assign(document.createElement(`iframe`), { srcdoc: `<p>in</p>` });'
  const ways = {
    'in its HTML': '<iframe srcdoc="<p>in</p>"></iframe>',
    'in a shadow root in its HTML': '<div><template shadowrootmode="closed"><iframe srcdoc="<p>in</p>"></iframe></template></div>',
    'made by a script': `<script>${child} document.body.append(f())</script>`,
    'in a closed shadow root': `<div id="h"></div><script>${child} h.attachShadow({ mode: 'closed' }).append(f())</script>`,
    'in a cloned shadow root': `<div id="h"></div><script>${child} h.attachShadow({ mode: 'open', clonable: true }).append(f()); document.body.append(h.cloneNode(true))</script>`,
    'after breaking what removes it': `<script>${child}
      Object.defineProperty(NodeList.prototype, 'length', { get: () => 0 })
      Element.prototype.remove = MutationObserver.prototype.observe = Reflect.apply = () => {}
      document.body.append(f())</script>`,
  }
  for (const [way, html] of Object.entries(ways)) {
    await withPage(
      `<body>${html}<p id="end">end</p><script>onload = () => { end.textContent = 'loaded' }</script></body>`,
      async (page) => {
        const inside: string[] = []
        page.on('framenavigated', (f) => f.parentFrame()?.parentFrame() && inside.push(f.url()))
        await page.frameLocator('iframe').getByText('loaded').waitFor()
        const deeper = page.frames().filter((f) => f.parentFrame()?.parentFrame())
        assert.deepEqual([inside, deeper.length], [[], 0], way)
        assert.equal(await page.frames()[1]!.evaluate(() => typeof RTCPeerConnection), 'undefined', way)
      },
    )
  }
})

test('a page that is clicked while the message box has the keyboard goes on running', async () => {
  await withPage('<input id="name" /><button onclick="document.getElementById(`name`).focus()">Edit</button>', async (page) => {
    await page.getByLabel('Message').fill('a draft')
    const frame = page.frameLocator('iframe')
    const box = (await page.locator('iframe').boundingBox())!
    await page.mouse.move(box.x + 5, box.y + 5)
    await frame.getByRole('button', { name: 'Edit' }).click()
    await page.keyboard.type('Ada')
    assert.equal(await frame.locator('#name').inputValue(), 'Ada')
    assert.equal(await page.getByLabel('Message').inputValue(), 'a draft')
    await page.getByLabel('Message').click()
    await page.keyboard.press('End')
    await page.keyboard.type(' more')
    assert.equal(await page.getByLabel('Message').inputValue(), 'a draft more')
    assert.equal(await page.getByText('Stopped, because').count(), 0)
  })
})

test('a page keeps what was typed in it through full screen, and is as tall as its content', async () => {
  const html = '<body style="margin:0"><input id="name" /><div id="block" style="height:200px"></div></body>'
  await withPage(html, async (page) => {
    const frame = page.frameLocator('iframe')
    await frame.locator('#name').fill('Ada')
    await page.waitForFunction(() => {
      const h = document.querySelector('iframe')!.getBoundingClientRect().height
      return h > 200 && h < 260
    })
    await page.getByRole('button', { name: 'Full screen' }).click()
    await page.waitForFunction(() => document.querySelector('iframe')!.getBoundingClientRect().width === innerWidth)
    assert.equal(await frame.locator('#name').inputValue(), 'Ada')
    await frame.locator('#name').press('Escape')
    await page.waitForFunction(() => document.querySelector('iframe')!.getBoundingClientRect().height < 260)
    assert.equal(await frame.locator('#name').inputValue(), 'Ada')
  })
})
