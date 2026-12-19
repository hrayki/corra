import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Page } from 'playwright'
import type { StoredEvent } from '../src/proto/StoredEvent.ts'
import type { FoldBlock } from '../src/proto/FoldBlock.ts'

const web = path.resolve(import.meta.dirname, '..')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'folds'),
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

type Route = {
  thread: string
  events: StoredEvent[]
  folds?: FoldBlock[]
  hidden: StoredEvent[]
  find?: { seq: number; n: number }
}

async function withFoldedPage(route: Route, run: (page: Page, send: (msg: unknown) => void) => Promise<void>) {
  const context = await browser.newContext({ viewport: { width: 900, height: 720 } })
  const page = await context.newPage()
  const fetches: Array<Array<{ from_seq: number; to_seq: number }>> = []
  let socket: { send(data: string): void } | null = null
  await page.routeWebSocket('**/app*', (ws) => {
    socket = ws
    ws.onMessage((raw) => {
      const msg = JSON.parse(String(raw)) as {
        id?: number
        op: string
        thread?: string
        ranges?: Array<{ from_seq: number; to_seq: number }>
      }
      if (msg.op === 'subscribe') {
        ws.send(
          JSON.stringify({
            t: 'window',
            thread: route.thread,
            events: route.events,
            from_seq: 1,
            earlier: false,
            folds: route.folds,
          }),
        )
        ws.send(JSON.stringify({ t: 'events', thread: route.thread, events: [] }))
        ws.send(JSON.stringify({ t: 'queue', thread: route.thread, items: [] }))
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: { last_seq: route.events.at(-1)?.seq ?? 0 } }))
      } else if (msg.op === 'fold_events') {
        fetches.push(msg.ranges ?? [])
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: route.hidden }))
      } else if (msg.op === 'find') {
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: { capped: false, hits: route.find ? [route.find] : [] } }))
      } else if (msg.op === 'usage_stats' || msg.op === 'changes') {
        ws.send(JSON.stringify({ t: 'reply', id: msg.id, ok: {} }))
      }
    })
  })
  try {
    await page.goto(`${base}tests/folds/index.html#${route.thread}`)
    await run(page, (msg) => socket?.send(JSON.stringify(msg)))
  } finally {
    await context.close()
  }
  return fetches
}

test('unfolding a completed turn fetches its steps and keeps the fold open', async () => {
  const route: Route = {
    thread: 'a',
    events: [
      { seq: 1, ts: 1, kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'go' }], settings: {} },
      {
        seq: 2,
        ts: 2,
        kind: 'item_completed',
        turn: 't1',
        item: { id: 't1:input', type: 'user_message', content: [{ type: 'text', text: 'go' }] },
      },
      { seq: 5, ts: 5, kind: 'item_completed', turn: 't1', item: { id: 'answer', type: 'agent_message', text: 'Done.' } },
      { seq: 6, ts: 6, kind: 'turn_completed', turn: 't1', outcome: 'completed' },
    ],
    folds: [{ turn: 't1', at: 0, steps: 2, ranges: [{ from_seq: 3, to_seq: 4 }] }],
    hidden: [
      {
        seq: 3,
        ts: 3,
        kind: 'item_completed',
        turn: 't1',
        item: {
          id: 'a',
          type: 'tool_call',
          name: 'Bash',
          input: { command: 'echo a' },
          output: { text: 'a', is_error: false },
          status: 'completed',
        },
      },
      {
        seq: 4,
        ts: 4,
        kind: 'item_completed',
        turn: 't1',
        item: {
          id: 'b',
          type: 'tool_call',
          name: 'Read',
          input: { file_path: 'b.rs' },
          output: { text: 'b', is_error: false },
          status: 'completed',
        },
      },
    ],
  }
  const fetches = await withFoldedPage(route, async (page) => {
    await page.getByText('Done.').waitFor()
    await page.getByRole('button', { name: /2 steps/ }).waitFor()
    assert.equal(await page.locator('[data-ui="tool-call"]').count(), 0)
    await page.getByRole('button', { name: /2 steps/ }).click()
    await page.getByText('echo a').waitFor()
    assert.equal(await page.locator('[data-ui="tool-call"]').count(), 2)
    assert.equal(await page.getByRole('button', { name: /2 steps/ }).getAttribute('aria-expanded'), 'true')
  })
  assert.deepEqual(fetches, [[{ from_seq: 3, to_seq: 4 }]])
})

test('Find unfolds the fold holding its match and loads the hidden message', async () => {
  const route: Route = {
    thread: 'a',
    events: [
      { seq: 1, ts: 1, kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'go' }], settings: {} },
      {
        seq: 2,
        ts: 2,
        kind: 'item_completed',
        turn: 't1',
        item: { id: 't1:input', type: 'user_message', content: [{ type: 'text', text: 'go' }] },
      },
      { seq: 5, ts: 5, kind: 'item_completed', turn: 't1', item: { id: 'answer', type: 'agent_message', text: 'Done.' } },
      { seq: 6, ts: 6, kind: 'turn_completed', turn: 't1', outcome: 'completed' },
    ],
    folds: [{ turn: 't1', at: 0, steps: 1, ranges: [{ from_seq: 3, to_seq: 4 }] }],
    hidden: [
      { seq: 3, ts: 3, kind: 'item_completed', turn: 't1', item: { id: 'mid', type: 'agent_message', text: 'hidden zebra' } },
      {
        seq: 4,
        ts: 4,
        kind: 'item_completed',
        turn: 't1',
        item: {
          id: 'a',
          type: 'tool_call',
          name: 'Bash',
          input: { command: 'echo a' },
          output: { text: 'a', is_error: false },
          status: 'completed',
        },
      },
    ],
    find: { seq: 3, n: 1 },
  }
  await withFoldedPage(route, async (page) => {
    await page.getByText('Done.').waitFor()
    await page.keyboard.press('Control+f')
    await page.getByPlaceholder('Find in thread').fill('zebra')
    await page.getByText('hidden zebra').waitFor()
    assert.equal(await page.getByText('hidden zebra').isVisible(), true)
    assert.equal(await page.locator('[data-ui="tool-call"]').count(), 1)
  })
})

test('a running turn folds finished steps and streams its current step whole', async () => {
  const route: Route = {
    thread: 'b',
    events: [
      { seq: 1, ts: 1, kind: 'turn_started', turn: 't2', input: [{ type: 'text', text: 'go' }], settings: {} },
      {
        seq: 2,
        ts: 2,
        kind: 'item_completed',
        turn: 't2',
        item: { id: 't2:input', type: 'user_message', content: [{ type: 'text', text: 'go' }] },
      },
      {
        seq: 5,
        ts: 5,
        kind: 'item_started',
        turn: 't2',
        item: { id: 'run', type: 'tool_call', name: 'Bash', input: { command: 'sleep 1' }, status: 'running' },
      },
    ],
    folds: [{ turn: 't2', at: 0, steps: 1, ranges: [{ from_seq: 3, to_seq: 4 }] }],
    hidden: [
      {
        seq: 3,
        ts: 3,
        kind: 'item_started',
        turn: 't2',
        item: { id: 'h', type: 'tool_call', name: 'Bash', input: { command: 'echo h' }, status: 'running' },
      },
      {
        seq: 4,
        ts: 4,
        kind: 'item_completed',
        turn: 't2',
        item: {
          id: 'h',
          type: 'tool_call',
          name: 'Bash',
          input: { command: 'echo h' },
          output: { text: 'h', is_error: false },
          status: 'completed',
        },
      },
    ],
  }
  await withFoldedPage(route, async (page, send) => {
    await page.getByText('sleep 1').waitFor()
    await page.getByRole('button', { name: '1 step' }).waitFor()
    assert.equal(await page.locator('[data-ui="tool-call"]').count(), 1)
    send({
      t: 'events',
      thread: 'b',
      events: [
        {
          seq: 6,
          ts: 6,
          kind: 'item_completed',
          turn: 't2',
          item: {
            id: 'run',
            type: 'tool_call',
            name: 'Bash',
            input: { command: 'sleep 1' },
            output: { text: '1', is_error: false },
            status: 'completed',
          },
        },
        {
          seq: 7,
          ts: 7,
          kind: 'item_started',
          turn: 't2',
          item: { id: 'run2', type: 'tool_call', name: 'Bash', input: { command: 'sleep 2' }, status: 'running' },
        },
      ],
    })
    await page.getByText('sleep 2').waitFor()
    await page.getByRole('button', { name: '2 steps' }).waitFor()
    assert.equal(await page.locator('[data-ui="tool-call"]').count(), 1)
    await page.getByRole('button', { name: '2 steps' }).click()
    await page.getByText('echo h').waitFor()
    await page.getByText('sleep 1').waitFor()
    await page.getByText('sleep 2').waitFor()
    assert.equal(await page.locator('[data-ui="tool-call"]').count(), 3)
    assert.equal(await page.getByRole('button', { name: '2 steps' }).getAttribute('aria-expanded'), 'true')
  })
})
