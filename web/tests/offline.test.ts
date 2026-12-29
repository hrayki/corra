import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import fs from 'node:fs'
import http from 'node:http'
import path from 'node:path'
import type { AddressInfo } from 'node:net'
import { chromium } from 'playwright'
import type { Browser } from 'playwright'

const worker = fs.readFileSync(path.resolve(import.meta.dirname, '..', 'public', 'sw.js'))
const served: Record<string, { type: string; body: string | Buffer; status?: number }> = {
  '/sw.js': { type: 'text/javascript', body: worker },
  '/favicon.svg': { type: 'image/svg+xml', body: '<svg xmlns="http://www.w3.org/2000/svg"/>' },
  '/assets/app-1.js': { type: 'text/javascript', body: 'document.title = "build 1"' },
  '/assets/app-2.js': { type: 'text/javascript', body: 'document.title = "build 2"' },
}
const page = (build: number) => ({ type: 'text/html', body: `<!doctype html><script src="/assets/app-${build}.js"></script>` })

let hub: http.Server
let browser: Browser
let base: string

before(async () => {
  hub = http.createServer((req, res) => {
    const it = served[req.url!]
    res.writeHead(it?.status ?? (it ? 200 : 404), { 'content-type': it?.type ?? 'text/plain' })
    res.end(it?.body)
  })
  await new Promise<void>((up) => hub.listen(0, '127.0.0.1', up))
  base = `http://127.0.0.1:${(hub.address() as AddressInfo).port}/`
  browser = await chromium.launch()
})

after(async () => {
  await browser?.close()
  hub?.close()
})

test('the installed app opens with no network, and takes the hub’s newer page as soon as there is one', async () => {
  const context = await browser.newContext()
  try {
    served['/'] = page(1)
    const first = await context.newPage()
    await first.goto(base)
    await first.evaluate(async () => {
      const ready = new Promise((taken) => navigator.serviceWorker.addEventListener('controllerchange', taken, { once: true }))
      await navigator.serviceWorker.register('/sw.js')
      await ready
    })
    await first.close()

    const open = async () => {
      const tab = await context.newPage()
      await tab.goto(`${base}#/t/1`)
      const title = await tab.title()
      await tab.close()
      return title
    }
    await context.setOffline(true)
    assert.equal(await open(), 'build 1')
    await context.setOffline(false)
    served['/'] = page(2)
    assert.equal(await open(), 'build 2')
    served['/'] = { ...page(2), status: 502 }
    assert.match(await open(), /^build [12]$/)
  } finally {
    await context.close()
  }
})
