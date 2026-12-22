import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser } from 'playwright'
import type { UsageReport } from '../src/proto/UsageReport.ts'

const web = path.resolve(import.meta.dirname, '..')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'usage-cache'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
  })
  await server.listen()
  base = server.resolvedUrls!.local[0]
  try {
    browser = await chromium.launch()
  } catch (e) {
    throw new Error(`Playwright has no Chromium here: cd web && pnpm exec playwright install chromium\n${e}`)
  }
})

after(async () => {
  await browser?.close()
  await server?.close()
})

function report(turns: number, usd: number): UsageReport {
  return {
    range: '7d',
    filter: {},
    until: 2_000,
    step: 'day',
    buckets: [],
    totals: {
      input_tokens: 0,
      output_tokens: 0,
      cache_read_tokens: 0,
      cache_write_tokens: 0,
      reasoning_tokens: 0,
      reported_usd: usd,
      estimated_usd: 0,
      calls_usd: 0,
      unpriced_tokens: 0,
      turns,
      timed_turns: 0,
      duration_ms: 0,
      compactions: 0,
    },
    agents: [],
    models: [],
    projects: [],
    threads: [],
    more_threads: 0,
    limits: [],
    limits_thinned: false,
    machines: [],
    exa: [],
  }
}

test('a second visit shows the cached report at once and updates it when the fresh reply arrives', async () => {
  const page = await browser.newPage()
  let holdNext = false
  let releaseHeld = () => {}
  let sendHeld: ((next: UsageReport) => void) | undefined
  await page.routeWebSocket('**/app*', (ws) => {
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as { id: number; op: string }
      if (msg.op === 'usage_stats') {
        if (holdNext) {
          holdNext = false
          sendHeld = (next) => ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: next }))
          releaseHeld()
          return
        }
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: report(1, 1) }))
        return
      }
      if (msg.op === 'refresh_usage') {
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: [] }))
        return
      }
      if (msg.op === 'ping') ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: null }))
    })
  })
  try {
    await page.goto(`${base}tests/usage-cache/index.html`)
    await page.getByText('$1.00', { exact: true }).waitFor()
    await page.evaluate(() => window.usagePage.leave())
    await page.getByText('Agents at API prices').waitFor({ state: 'detached' })
    const held = new Promise<void>((resolve) => {
      releaseHeld = resolve
    })
    holdNext = true
    await page.evaluate(() => window.usagePage.visit())
    await held
    assert.equal(await page.getByText('$1.00', { exact: true }).isVisible(), true)
    assert.ok(sendHeld)
    sendHeld(report(2, 2))
    await page.getByText('$2.00', { exact: true }).waitFor()
    assert.equal(await page.getByText('$1.00', { exact: true }).count(), 0)
  } finally {
    await page.close()
  }
})
