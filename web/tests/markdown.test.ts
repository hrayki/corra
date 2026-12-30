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

test('what an agent writes renders without scripts, remote pictures or page-covering styles', async () => {
  for (const [src, html] of [
    ['<script>alert(1)</script>hi', 'hi'],
    ['[x](JaVaScRiPt:alert(1))', '<p><a>x</a></p>'],
    ['<a href="data:text/html,<script>alert(1)</script>">x</a>', '<p><a>x</a></p>'],
    ['<img src=x onerror="alert(1)">', '<a href="x">x</a>'],
    ['<svg><g onload="alert(1)"></g></svg>', '<p></p>'],
    ['<iframe src="https://example.com"></iframe>', ''],
    ['<div style="position:fixed;inset:0">Sign in again</div>', '<div>Sign in again</div>'],
    ['<p style="color:red">x</p>', '<p>x</p>'],
    ['[notes](file:///home/me/notes.txt)', '<p><a href="file:///home/me/notes.txt">notes</a></p>'],
    ['[mail](mailto:me@example.com)', '<p><a href="mailto:me@example.com">mail</a></p>'],
    ['[rel](./docs/a.md)', '<p><a href="./docs/a.md">rel</a></p>'],
    ['![a cat](https://example.com/cat.png "Cat")', '<p><a href="https://example.com/cat.png" title="Cat">a cat</a></p>'],
    ['![](https://example.com/cat.png)', '<p><a href="https://example.com/cat.png">https://example.com/cat.png</a></p>'],
    ['![x](javascript:alert(1))', '<p><a>x</a></p>'],
    ['![dot](data:image/gif;base64,R0lGODlhAQABAAAAACw=)', '<p><img src="data:image/gif;base64,R0lGODlhAQABAAAAACw=" alt="dot"></p>'],
  ] as const)
    assert.equal(await render(src), html, src)
})

test('an image beside the thread loads through the hub, and its text cannot break out of the tag', async () => {
  const opts = { thread: 't1', base: '/home/me/r' }
  assert.equal(
    await render('![x" onerror="alert(1)](shots/b.png "the \\"best\\" one")', opts),
    '<p><img src="/media/t1?path=%2Fhome%2Fme%2Fr%2Fshots%2Fb.png" alt="x&quot; onerror=&quot;alert(1)" title="the &quot;best&quot; one" data-media-path="/home/me/r/shots/b.png" loading="lazy" decoding="async"></p>',
  )
})

test('nothing in agent output fetches from another host, with or without a thread', async () => {
  const asked: string[] = []
  page.on('request', (r) => {
    if (r.url().startsWith('http://remote.test/')) asked.push(r.url())
  })
  const outputs = [
    '![cat](http://remote.test/1.png)',
    '![cat](//remote.test/2.png)',
    '<img src="http://remote.test/3.png">',
    '<img src="data:image/gif;base64,R0lGODlhAQABAAAAACw=" srcset="http://remote.test/4.png 1x">',
    '<picture><source srcset="http://remote.test/5.png"><img alt="p"></picture>',
    '<video src="http://remote.test/6.mp4" poster="http://remote.test/7.png" autoplay></video>',
    '<audio src="http://remote.test/8.mp3" autoplay></audio>',
    '<video autoplay><source src="http://remote.test/9.mp4"><track default src="http://remote.test/10.vtt"></video>',
    '<input type="image" src="http://remote.test/11.png">',
    '<table background="http://remote.test/12.png"><tr><td background="http://remote.test/13.png">x</td></tr></table>',
    '<p>x</p><style>@import "http://remote.test/14.css"; p { background: url(http://remote.test/15.png) }</style>',
    '<div style="background:url(http://remote.test/16.png)">x</div>',
    '<svg><image href="http://remote.test/17.png" width="9" height="9"/></svg>',
    '<svg><image xlink:href="http://remote.test/18.png" width="9" height="9"/></svg>',
    '<svg><filter id="f"><feImage href="http://remote.test/19.png"/></filter><rect filter="url(#f)" width="9" height="9"/></svg>',
    '<svg><style>@import "http://remote.test/20.css";</style></svg>',
    '<link rel="stylesheet" href="http://remote.test/21.css">',
    '<object data="http://remote.test/22.png"></object><embed src="http://remote.test/23.png">',
    '<body background="http://remote.test/24.png">x</body>',
  ]
  await page.evaluate(async (all) => {
    const box = document.createElement('div')
    document.body.append(box)
    box.innerHTML = all
      .flatMap((s) => [window.renderMarkdown(s), window.renderMarkdown(s, { thread: 't1', base: '/home/me/r' })])
      .join('\n')
    void box.offsetHeight
    await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)))
    const last = new Image()
    await new Promise((done) => {
      last.onerror = done
      last.src = 'http://remote.test/last.png'
    })
  }, outputs)
  assert.deepEqual(asked, ['http://remote.test/last.png'])
})

test('code stays plain while its colours cannot load, and gets them once they can', async () => {
  const plain = await browser.newPage()
  const ask = () => plain.evaluate(() => window.highlightCode('const a = 1', 'ts'))
  try {
    await plain.goto(page.url())
    await plain.waitForFunction(() => !!window.highlightCode)
    await plain.route(/colour\.worker/, (route) => route.abort())
    assert.equal(await ask(), undefined)
    await plain.unroute(/colour\.worker/)
    assert.match((await ask()) ?? '', /<span[^>]*>const<\/span>/)
  } finally {
    await plain.close()
  }
})
