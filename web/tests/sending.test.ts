import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import type { ServerResponse } from 'node:http'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
let server: ViteDevServer
let browser: Browser
let base: string
let got: string[] = []
let held: (() => void)[] = []
let holding = false
let arrived: () => void = () => {}

const answer = (res: ServerResponse, name: string) => res.end(JSON.stringify({ name, path: `/up/${got.length}-${name}`, size: 1 }))

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'sending'),
    logLevel: 'error',
    plugins: [
      {
        name: 'uploads',
        configureServer: (s) => {
          s.middlewares.use('/upload', (req, res) => {
            const name = new URL(req.url!, 'http://x').searchParams.get('name')!
            req.resume().on('end', () => {
              got.push(name)
              if (holding) held.push(() => answer(res, name))
              else answer(res, name)
              arrived()
            })
          })
        },
      },
    ],
    server: { port: 0, strictPort: false, hmr: false, proxy: {} },
  })
  await server.listen()
  base = server.resolvedUrls!.local[0]
  browser = await chromium.launch()
})

after(async () => {
  await browser?.close()
  await server?.close()
})

const reached = (n: number) =>
  new Promise<void>((done) => {
    arrived = () => got.length >= n && done()
    arrived()
  })

async function withPage(run: (page: Page) => Promise<void>) {
  got = []
  held = []
  holding = false
  const page = await browser.newPage()
  try {
    await page.goto(`${base}tests/sending/index.html`)
    await page.waitForFunction(() => !!window.sending)
    await run(page)
  } finally {
    await page.close()
  }
}

test('a picture uploads once: when attached, and never again for the same thread', async () => {
  await withPage(async (page) => {
    await page.evaluate(() => window.sending.attach('a'))
    await reached(1)
    const first = await page.evaluate(() => window.sending.send(['a', 'b']))
    const again = await page.evaluate(() => window.sending.send(['a', 'b']))
    assert.deepEqual(first, again)
    assert.deepEqual(got.toSorted(), ['a.png', 'b.png'])
  })
})

test('several pictures go at the same time, and a cancelled one is sent anew', async () => {
  await withPage(async (page) => {
    holding = true
    const sent = page.evaluate(() => window.sending.send(['a', 'b', 'c']))
    await reached(3)
    for (const go of held) go()
    assert.equal((await sent).length, 3)
    holding = false
    assert.deepEqual(await page.evaluate(() => window.sending.send(['d'], true)), ['cancelled'])
    const [anew] = await page.evaluate(() => window.sending.send(['d']))
    assert.match(anew!, /d\.png$/)
  })
})

test('an upload whose connection drops is tried again by itself, and what the hub refuses is not', async () => {
  await withPage(async (page) => {
    await page.route('**/upload/**', (route) => route.abort('connectionreset'), { times: 1 })
    const [saved] = await page.evaluate(() => window.sending.send(['a']))
    assert.match(saved!, /a\.png$/)
    assert.deepEqual(got, ['a.png'])
    let asked = 0
    await page.route('**/upload/**', (route) => {
      asked++
      return route.fulfill({ status: 502, contentType: 'application/json', body: JSON.stringify({ error: 'the disk is full' }) })
    })
    assert.match((await page.evaluate(() => window.sending.send(['b'])))[0]!, /the disk is full/)
    assert.equal(asked, 1)
  })
})
