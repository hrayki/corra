import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'

const web = path.resolve(import.meta.dirname, '..')
let server: ViteDevServer
let browser: Browser
let page: Page

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'markdown'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
  })
  await server.listen()
  browser = await chromium.launch()
  page = await browser.newPage()
  await page.goto(`${server.resolvedUrls!.local[0]}tests/markdown/index.html`)
  await page.waitForFunction(() => typeof window.renderMarkdown === 'function')
})

after(async () => {
  await browser?.close()
  await server?.close()
})

const render = (src: string, opts?: { thread?: string; base?: string }) =>
  page.evaluate(([s, o]) => window.renderMarkdown(s, o).trim(), [src, opts] as const)

for (const [src, html] of [
  ['<script>alert(1)</script>hi', 'hi'],
  ['[x](JaVaScRiPt:alert(1))', '<p><a>x</a></p>'],
  ['<a href="data:text/html,<script>alert(1)</script>">x</a>', '<p><a>x</a></p>'],
  ['<img src=x onerror="alert(1)">', '<img src="x">'],
  ['<svg><g onload="alert(1)"></g></svg>', '<p><svg><g></g></svg></p>'],
  ['<iframe src="https://example.com"></iframe>', ''],
  ['<div style="position:fixed;inset:0">Sign in again</div>', '<div>Sign in again</div>'],
  ['<p style="color:red">x</p>', '<p>x</p>'],
  ['[notes](file:///home/me/notes.txt)', '<p><a href="file:///home/me/notes.txt">notes</a></p>'],
  ['[mail](mailto:me@example.com)', '<p><a href="mailto:me@example.com">mail</a></p>'],
  ['[rel](./docs/a.md)', '<p><a href="./docs/a.md">rel</a></p>'],
] as const) {
  test(`markdown ${JSON.stringify(src)} renders as ${JSON.stringify(html)}`, async () => {
    assert.equal(await render(src), html)
  })
}

test('an image beside the thread loads through the hub, and its text cannot break out of the tag', async () => {
  const opts = { thread: 't1', base: '/home/me/r' }
  assert.equal(
    await render('![x" onerror="alert(1)](shots/b.png "the \\"best\\" one")', opts),
    '<p><img src="/media/t1?path=%2Fhome%2Fme%2Fr%2Fshots%2Fb.png" alt="x&quot; onerror=&quot;alert(1)" title="the &quot;best&quot; one" data-media-path="/home/me/r/shots/b.png" loading="lazy" decoding="async"></p>',
  )
})
