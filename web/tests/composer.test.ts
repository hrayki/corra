import { after, before, test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { createServer } from 'vite'
import { chromium } from 'playwright'
import type { ViteDevServer } from 'vite'
import type { Browser, Locator, Page, Route } from 'playwright'
import type { StateMessage } from '../src/lib/model.ts'
import type { Dictated } from '../src/proto/Dictated.ts'
import type { JsonValue } from '../src/proto/serde_json/JsonValue.ts'
import { refusing, says, sent, unsent } from './hub.ts'

const web = path.resolve(import.meta.dirname, '..')
const src = path.join(web, 'src')
const recordingTransport = path.join(web, 'tests', 'composer', 'transport.ts')
let server: ViteDevServer
let browser: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'composer'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
    plugins: [
      {
        name: 'record-calls',
        enforce: 'pre',
        resolveId: (source, importer) => (/(^|\/)transport$/.test(source) && importer?.startsWith(src) ? recordingTransport : null),
      },
    ],
  })
  await server.listen()
  base = server.resolvedUrls!.local[0]
  try {
    browser = await chromium.launch({ args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream'] })
  } catch (e) {
    throw new Error(`Playwright has no Chromium here: cd web && pnpm exec playwright install chromium\n${e}`)
  }
})

after(async () => {
  await browser?.close()
  await server?.close()
})

test('a message still uploading is sent after you switch to another thread, and leaves its box empty', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    let held: (r: Route) => void = () => {}
    const reached = new Promise<Route>((resolve) => (held = resolve))
    await page.route('**/upload/a?**', (r) => held(r))
    await page.goto(`${base}tests/composer/index.html`)
    await page.locator('[data-composer]').fill('the train plan')
    await page.getByLabel('Attach files').setInputFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('stops') })
    await page.getByRole('button', { name: 'Send' }).click()
    const upload = await reached
    await page.getByRole('button', { name: 'Open b' }).click()
    await upload.fulfill({ json: { name: 'notes.txt', path: '/tmp/up/notes.txt', size: 5 } })
    const sent = await page.waitForFunction(() => window.heard.find((c) => c.op === 'send' && c.thread === 'a')?.input, undefined, {
      timeout: 5000,
    })
    assert.deepEqual(await sent.jsonValue(), [
      { type: 'file', name: 'notes.txt', path: '/tmp/up/notes.txt', size: 5 },
      { type: 'text', text: 'the train plan' },
    ])
    await page.getByRole('button', { name: 'Open a' }).click()
    assert.equal(await page.locator('[data-composer]').inputValue(), '')
    assert.equal(await page.getByLabel('Remove notes.txt').count(), 0)
  } finally {
    await context.close()
  }
})

test('Stop stays in reach while a running thread has text or only an image in its box', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/composer/index.html`)
    await page.getByRole('button', { name: 'Open c' }).click()
    const stop = page.getByRole('button', { name: 'Stop', exact: true })
    await stop.waitFor()
    await page.locator('[data-composer]').fill('one more thing')
    assert.equal(await stop.count(), 1, 'a typed draft hid Stop')
    assert.equal(await page.getByRole('button', { name: 'Queue', exact: true }).count(), 1)
    await page.locator('[data-composer]').fill('')
    await page.getByLabel('Attach files').setInputFiles({ name: 'shot.png', mimeType: 'image/png', buffer: Buffer.from('png') })
    assert.equal(await stop.count(), 1, 'an image-only draft hid Stop')
    await stop.click()
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'interrupt' && c.thread === 'c'))
  } finally {
    await context.close()
  }
})

test('a message whose upload a reload cuts off is back in its box, and one that went is not', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  const box = page.locator('[data-composer]')
  const submit = async (text: string) => {
    await box.fill(text)
    await page.getByLabel('Attach files').setInputFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('stops') })
    await page.getByRole('button', { name: 'Send' }).click()
  }
  try {
    let held: (r: Route) => void = () => {}
    const reached = new Promise<Route>((resolve) => (held = resolve))
    await page.route('**/upload/a?**', (r) => held(r))
    await page.goto(`${base}tests/composer/index.html`)
    await submit('a long thought')
    await reached
    await box.fill('and one more')
    const other = await context.newPage()
    await other.goto(`${base}tests/composer/index.html`)
    await other.waitForFunction(() => document.querySelector<HTMLTextAreaElement>('[data-composer]')?.value === 'and one more')
    await other.evaluate(async () => {
      await navigator.locks.query()
      await new Promise((r) => requestAnimationFrame(r))
    })
    assert.equal(await other.locator('[data-composer]').inputValue(), 'and one more', 'another tab took a message still on its way')
    await other.close()
    await page.reload()
    await page.waitForFunction(
      () => document.querySelector<HTMLTextAreaElement>('[data-composer]')?.value === 'a long thought\n\nand one more',
      undefined,
      { timeout: 5000 },
    )

    held = (r) => void r.fulfill({ json: { name: 'notes.txt', path: '/tmp/up/notes.txt', size: 5 } })
    await submit('this one goes')
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'send'))
    await page.waitForFunction(() => !Object.keys(localStorage).some((k) => k.includes('sending')))
    await page.reload()
    await box.waitFor()
    assert.equal(await box.inputValue(), '')
  } finally {
    await context.close()
  }
})

test('what you type while a message uploads is neither sent with it nor erased', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    let held: (r: Route) => void = () => {}
    const reached = new Promise<Route>((resolve) => (held = resolve))
    await page.route('**/upload/a?**', (r) => held(r))
    await page.goto(`${base}tests/composer/index.html`)
    const box = page.locator('[data-composer]')
    await box.fill('the original')
    await page.getByLabel('Attach files').setInputFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('stops') })
    await page.getByRole('button', { name: 'Send' }).click()
    const upload = await reached
    await box.fill('a follow-up for later')
    await upload.fulfill({ json: { name: 'notes.txt', path: '/tmp/up/notes.txt', size: 5 } })
    const sent = await page.waitForFunction(() => window.heard.find((c) => c.op === 'send' && c.thread === 'a')?.input, undefined, {
      timeout: 5000,
    })
    assert.deepEqual(await sent.jsonValue(), [
      { type: 'file', name: 'notes.txt', path: '/tmp/up/notes.txt', size: 5 },
      { type: 'text', text: 'the original' },
    ])
    assert.equal(await box.inputValue(), 'a follow-up for later')
  } finally {
    await context.close()
  }
})

test('Stop gives back a queued message with its attachment beside the draft', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/composer/index.html`)
    await page.evaluate(() => {
      window.replies.interrupt = {
        unsent: [
          {
            id: 'q1',
            at: 1,
            input: [
              { type: 'file', name: 'plan.md', path: '/tmp/up/plan.md', size: 9 },
              { type: 'text', text: 'queued words' },
            ],
          },
        ],
      }
    })
    await page.getByRole('button', { name: 'Open c' }).click()
    const box = page.locator('[data-composer]')
    await box.fill('typed meanwhile')
    await page.getByRole('button', { name: 'Stop', exact: true }).click()
    await page.getByLabel('Remove plan.md').waitFor({ timeout: 5000 })
    assert.equal(await box.inputValue(), 'typed meanwhile\n\nqueued words')
  } finally {
    await context.close()
  }
})

test('a Stop answered after you open another thread gives its messages back to the stopped thread', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/composer/index.html`)
    await page.evaluate(() => {
      const w = window as Window & { stopped?: () => void }
      w.replies.interrupt = () =>
        new Promise((resolve) => {
          w.stopped = () =>
            resolve({
              unsent: [
                {
                  id: 'q1',
                  at: 1,
                  input: [{ type: 'file', name: 'shot.png', path: '/tmp/up/shot.png', size: 3, media_type: 'image/png' }],
                },
              ],
            })
        })
    })
    await page.getByRole('button', { name: 'Open c' }).click()
    await page.getByRole('button', { name: 'Stop', exact: true }).click()
    await page.getByRole('button', { name: 'Open a' }).click()
    await page.locator('[data-composer]').fill('notes for a')
    await page.evaluate(() => (window as Window & { stopped?: () => void }).stopped!())
    await page.getByRole('button', { name: 'Open c' }).click()
    await page.getByLabel('Remove shot.png').waitFor({ timeout: 5000 })
    await page.getByRole('button', { name: 'Open a' }).click()
    assert.equal(await page.locator('[data-composer]').inputValue(), 'notes for a')
    assert.equal(await page.getByLabel('Remove shot.png').count(), 0)
  } finally {
    await context.close()
  }
})

test('a failed upload puts the message back in its own thread after you switch away', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    let held: (r: Route) => void = () => {}
    const reached = new Promise<Route>((resolve) => (held = resolve))
    await page.route('**/upload/a?**', (r) => held(r))
    await page.goto(`${base}tests/composer/index.html`)
    await page.locator('[data-composer]').fill('with a picture')
    await page.getByLabel('Attach files').setInputFiles({ name: 'shot.png', mimeType: 'image/png', buffer: Buffer.from('png') })
    await page.getByRole('button', { name: 'Send' }).click()
    const upload = await reached
    await page.getByRole('button', { name: 'Open b' }).click()
    await upload.fulfill({ status: 500, body: 'disk full' })
    await page.getByRole('button', { name: 'Open a' }).click()
    await page.getByLabel('Remove shot.png').waitFor({ timeout: 5000 })
    assert.equal(await page.locator('[data-composer]').inputValue(), 'with a picture')
    await page.getByRole('button', { name: 'Open b' }).click()
    assert.equal(await page.locator('[data-composer]').inputValue(), '')
    assert.equal(await page.getByLabel('Remove shot.png').count(), 0)
  } finally {
    await context.close()
  }
})

test('a picture in a draft is still there after the app was closed', async () => {
  const context = await browser.newContext()
  try {
    const page = await context.newPage()
    await page.goto(`${base}tests/composer/index.html`)
    await page.locator('[data-composer]').fill('look')
    await page.getByLabel('Attach files').setInputFiles({ name: 'shot.png', mimeType: 'image/png', buffer: Buffer.from('png') })
    await page.getByLabel('Remove shot.png').waitFor({ timeout: 5000 })
    await page.evaluate(() => window.draftsSaved())
    await page.close()

    const again = await context.newPage()
    await again.goto(`${base}tests/composer/index.html`)
    await again.getByLabel('Remove shot.png').click({ timeout: 5000 })
    assert.equal(await again.locator('[data-composer]').inputValue(), 'look')
    await again.evaluate(() => window.draftsSaved())
    await again.reload()
    await again.locator('[data-composer]').waitFor()
    await again.evaluate(() => window.draftImages('a')).then((left) => assert.equal(left, 0))
  } finally {
    await context.close()
  }
})

test('a message cut off while sending comes back with its picture', async () => {
  const context = await browser.newContext()
  try {
    const page = await context.newPage()
    const reached = new Promise<void>((resolve) => void page.route('**/upload/a?**', () => resolve()))
    await page.goto(`${base}tests/composer/index.html`)
    await page.locator('[data-composer]').fill('look')
    await page.getByLabel('Attach files').setInputFiles({ name: 'shot.png', mimeType: 'image/png', buffer: Buffer.from('png') })
    await page.getByRole('button', { name: 'Send' }).click()
    await reached
    assert.equal(await page.locator('[data-composer]').inputValue(), '')
    await page.evaluate(() => window.draftsSaved())
    await page.close()

    const again = await context.newPage()
    await again.goto(`${base}tests/composer/index.html`)
    await again.getByLabel('Remove shot.png').waitFor({ timeout: 5000 })
    assert.equal(await again.locator('[data-composer]').inputValue(), 'look')
  } finally {
    await context.close()
  }
})

test('files dropped beside the message box attach to it, and other drags do nothing', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/composer/index.html`)
    const drop = (kind: 'file' | 'text', on: string) =>
      page.evaluate(
        ([kind, on]) => {
          const data = new DataTransfer()
          if (kind === 'file') data.items.add(new File(['stops'], 'notes.txt', { type: 'text/plain' }))
          else data.setData('text/plain', 'words')
          return ['dragover', 'drop'].map((type) => {
            const e = new DragEvent(type, { dataTransfer: data, bubbles: true, cancelable: true })
            document.querySelector(on)!.dispatchEvent(e)
            return e.defaultPrevented
          })
        },
        [kind, on] as const,
      )
    assert.deepEqual(await drop('text', 'main'), [false, false])
    assert.deepEqual(await drop('file', 'body'), [true, true])
    assert.equal(await page.getByLabel('Remove notes.txt').count(), 0)
    assert.deepEqual(await drop('file', 'main'), [true, true])
    await page.getByLabel('Remove notes.txt').waitFor({ timeout: 5000 })
  } finally {
    await context.close()
  }
})

test('a failed send gives its file back once, ready to send again', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    let held: (r: Route) => void = () => {}
    const reached = new Promise<Route>((resolve) => (held = resolve))
    await page.route('**/upload/a?**', (r) => held(r))
    await page.goto(`${base}tests/composer/index.html`)
    await page.evaluate(() => {
      window.replies.send = () => Promise.reject(new Error('hub away'))
    })
    await page.locator('[data-composer]').fill('try this')
    await page.getByLabel('Attach files').setInputFiles({ name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('stops') })
    await page.getByRole('button', { name: 'Send' }).click()
    await (await reached).fulfill({ json: { name: 'notes.txt', path: '/tmp/up/notes.txt', size: 5 } })
    await page.getByText('hub away').waitFor({ timeout: 5000 })
    assert.equal(await page.getByLabel('Remove notes.txt').count(), 1, 'the file came back twice')
    assert.equal(await page.locator('[data-composer]').inputValue(), 'try this')
    await page.evaluate(() => delete window.replies.send)
    await page.getByRole('button', { name: 'Send' }).click()
    const sent = await page.waitForFunction(() => window.heard.filter((c) => c.op === 'send').at(-1)?.input, undefined, { timeout: 5000 })
    assert.deepEqual(await sent.jsonValue(), [
      { type: 'file', name: 'notes.txt', path: '/tmp/up/notes.txt', size: 5 },
      { type: 'text', text: 'try this' },
    ])
  } finally {
    await context.close()
  }
})

test('Stop while a queued message uploads keeps it in the box and never sends it', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    let held: (r: Route) => void = () => {}
    const reached = new Promise<Route>((resolve) => (held = resolve))
    await page.route('**/upload/c?**', (r) => held(r))
    await page.goto(`${base}tests/composer/index.html`)
    await page.getByRole('button', { name: 'Open c' }).click()
    await page.locator('[data-composer]').fill('after this turn')
    await page.getByLabel('Attach files').setInputFiles({ name: 'shot.png', mimeType: 'image/png', buffer: Buffer.from('png') })
    await page.getByRole('button', { name: 'Queue', exact: true }).click()
    const upload = await reached
    await page.getByRole('button', { name: 'Stop', exact: true }).click()
    await page.getByLabel('Remove shot.png').waitFor({ timeout: 5000 })
    await upload.fulfill({ json: { name: 'shot.png', path: '/tmp/up/shot.png', size: 3, media_type: 'image/png' } }).catch(() => {})
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'interrupt'))
    assert.equal(await page.locator('[data-composer]').inputValue(), 'after this turn')
    assert.equal(await page.evaluate(() => window.heard.filter((c) => c.op === 'send').length), 0, 'the message went out after Stop')
  } finally {
    await context.close()
  }
})

type Piece = { op: string; dictation: string; thread: string; from: number; pcm: string; last?: boolean }

const pieces = (page: Page) => page.evaluate(() => window.heard.filter((c) => c.op === 'dictate') as unknown as Piece[])

const push = (page: Page, d: Dictated) => page.evaluate((d) => window.dictated(d), d)

async function dictate(page: Page, load = true) {
  if (load) await page.goto(`${base}tests/composer/index.html`)
  await page.waitForFunction(() => 'connect' in window)
  await page.evaluate(() => window.connect())
  await page.getByRole('button', { name: 'Dictate' }).click({ timeout: 5000 })
  await page.waitForFunction(() => window.heard.filter((c) => c.op === 'dictate').length >= 6)
  const { dictation } = (await pieces(page))[0]
  return { t: 'dictated', dictation, start: 0, settled: '', settled_to: 0, rest: '' }
}

test('Enter while dictating sends the message once the last words are written, marked as dictated', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    const began = Date.now()
    const said = await dictate(page)
    const heard = await pieces(page)
    let at = 0
    let loudest = 0
    for (const p of heard) {
      assert.equal(p.from, at)
      const pcm = Buffer.from(p.pcm, 'base64')
      for (let i = 0; i < pcm.length; i += 2) loudest = Math.max(loudest, Math.abs(pcm.readInt16LE(i)))
      at += pcm.length / 2
    }
    assert.ok(loudest > 1000, `the loudest sample is ${loudest}`)
    assert.ok(at / 16_000 < (Date.now() - began) / 1000, `${at} samples came too soon for 16 kHz`)
    await push(page, { ...said, settled: 'Open the', settled_to: 3200, rest: ' door' })
    assert.equal(await page.locator('[data-composer]').inputValue(), 'Open the door')
    await page.keyboard.press('Enter')
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'dictate' && c.last))
    const sends = () => page.evaluate(() => window.heard.filter((c) => c.op === 'send').map((c) => c.input))
    assert.deepEqual(await sends(), [])
    await push(page, { ...said, settled: 'Open the door slowly.', settled_to: at, done: true })
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'send'))
    assert.deepEqual(await sends(), [[{ type: 'dictated' }, { type: 'text', text: 'Open the door slowly.' }]])
  } finally {
    await context.close()
  }
})

test('dictation says when no words come, when the microphone is silent and when it stops', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.addInitScript(() => {
      const open = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices)
      navigator.mediaDevices.getUserMedia = async (o) => {
        const stream = await open(o)
        Object.assign(window, { track: stream.getAudioTracks()[0] })
        return stream
      }
    })
    const said = await dictate(page)
    const strip = page.locator('[data-ui=dictation]')
    const wordless = strip.getByText('Corra hears sound but no words.')
    await push(page, { ...said, wordless: true })
    await wordless.waitFor({ timeout: 3000 })
    await push(page, { ...said, settled: 'Water the plants.', settled_to: 1 })
    await wordless.waitFor({ state: 'detached', timeout: 3000 })
    const track = (does: (t: MediaStreamTrack) => void) => page.evaluate(`(${does})(window.track)`)
    await track((t) => (t.enabled = false))
    await strip.getByText('No sound from the microphone.').waitFor({ timeout: 12_000 })
    await track((t) => (t.enabled = true))
    await strip.getByText('No sound from the microphone.').waitFor({ state: 'detached', timeout: 3000 })
    await track((t) => t.dispatchEvent(new Event('ended')))
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'dictate' && c.last))
    await push(page, { ...said, settled: 'Water the plants.', settled_to: 1, done: true })
    await page.getByRole('alert').getByText('The microphone stopped').waitFor({ timeout: 3000 })
    assert.equal(await page.locator('[data-composer]').inputValue(), 'Water the plants.')
  } finally {
    await context.close()
  }
})

test('leaving a thread while dictating keeps its last words in its own box', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    const said = await dictate(page)
    await page.getByRole('button', { name: 'Open b' }).click()
    await page.waitForFunction(() => window.heard.some((c) => c.op === 'dictate' && c.last))
    await push(page, { ...said, settled: 'Water the plants.', settled_to: 1, done: true })
    assert.equal(await page.locator('[data-composer]').inputValue(), '')
    await page.getByRole('button', { name: 'Open a' }).click()
    assert.equal(await page.locator('[data-composer]').inputValue(), 'Water the plants.')
    assert.equal(await page.locator('[data-ui=dictation]').count(), 0)
  } finally {
    await context.close()
  }
})

test('a message that comes back while you dictate the next one is kept, with what you say after it', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/composer/index.html`)
    await page.waitForFunction(() => 'connect' in window)
    await page.evaluate(() => {
      const w = window as Window & { refuse?: () => void }
      w.replies.send = () => new Promise((_, reject) => (w.refuse = () => reject(new Error('no room'))))
    })
    const draft = page.locator('[data-composer]')
    await draft.fill('The first message')
    await page.keyboard.press('Enter')
    await page.waitForFunction(() => 'refuse' in window)
    const said = await dictate(page, false)
    await push(page, { ...said, rest: 'Then the' })
    await page.evaluate(() => (window as Window & { refuse?: () => void }).refuse!())
    await page.waitForFunction(() => document.querySelector<HTMLTextAreaElement>('[data-composer]')!.value.includes('first'))
    await push(page, { ...said, settled: 'Then the second.', settled_to: 1, done: true })
    assert.equal(await draft.inputValue(), 'The first message\n\nThen the second.')
  } finally {
    await context.close()
  }
})

test('leaving a thread before dictation has loaded never opens the microphone', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  let load = () => {}
  const loads = new Promise<void>((done) => (load = done))
  try {
    await page.route('**/src/lib/dictation.ts*', async (route) => {
      await loads
      await route.continue()
    })
    await page.goto(`${base}tests/composer/index.html`)
    await page.waitForFunction(() => 'connect' in window)
    await page.evaluate(() => window.connect())
    await page.getByRole('button', { name: 'Dictate' }).click()
    await page.getByRole('button', { name: 'Open b' }).click()
    load()
    await page.evaluate(async () => {
      await import('/src/lib/dictation.ts' as string)
      await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)))
    })
    const ops = await page.evaluate(() => window.heard.map((c) => c.op))
    assert.ok(!ops.includes('prepare_dictation'), ops.join(', '))
  } finally {
    load()
    await context.close()
  }
})

test('pictures picked together are saved with the draft once, not again for each', async () => {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.addInitScript(() => {
      const put = IDBObjectStore.prototype.put
      window.pictureSaves = []
      IDBObjectStore.prototype.put = function (value, key) {
        if (this.name === 'pictures') window.pictureSaves.push(value.length)
        return put.call(this, value, key)
      }
    })
    await page.goto(`${base}tests/composer/index.html`)
    const names = ['one', 'two', 'three', 'four']
    await page
      .getByLabel('Attach files')
      .setInputFiles(names.map((n) => ({ name: `${n}.png`, mimeType: 'image/png', buffer: Buffer.from(n) })))
    await page.getByRole('button', { name: 'Remove four.png' }).waitFor()
    await page.waitForFunction(() => window.pictureSaves.at(-1) === 4)
    assert.deepEqual(await page.evaluate(() => window.pictureSaves), [4])
  } finally {
    await context.close()
  }
})

async function onThread(id: string, run: (page: Page) => Promise<void>) {
  const page = await browser.newPage()
  try {
    await page.goto(`${base}tests/composer/index.html`)
    await page.getByRole('button', { name: `Open ${id}` }).click()
    await page.evaluate(() => window.connect())
    await run(page)
  } finally {
    await page.close()
  }
}

test('a queued message is sent now, taken back to edit or removed, and stays when the hub says no', () =>
  onThread('c', async (page) => {
    const queue = page.getByRole('region', { name: 'Queued messages' })
    const queued = (...texts: string[]) =>
      says(page, { t: 'queue', thread: 'c', items: texts.map((text) => ({ id: `q-${text}`, at: 1, input: [{ type: 'text', text }] })) })
    const press = (text: string, name: string) =>
      queue.getByRole('listitem').filter({ hasText: text }).getByRole('button', { name }).click()
    const draft = page.locator('[data-composer]')
    await queued('first', 'second', 'third')
    await refusing(page, 'unqueue', async (why) => {
      await press('second', 'Edit')
      await queue.getByText(why).waitFor()
      assert.equal(await draft.inputValue(), '')
      assert.equal(await queue.getByRole('listitem').count(), 3)
    })
    await press('first', 'Send now')
    assert.deepEqual(await sent(page, 'unqueue'), { op: 'unqueue', thread: 'c', item: 'q-first', send: true })
    await queued('second', 'third')
    await press('second', 'Edit')
    assert.deepEqual(await sent(page, 'unqueue'), { op: 'unqueue', thread: 'c', item: 'q-second', send: false })
    await page.waitForFunction(() => document.querySelector<HTMLTextAreaElement>('[data-composer]')!.value === 'second')
    await queued('third')
    await press('third', 'Remove')
    assert.deepEqual(await sent(page, 'unqueue'), { op: 'unqueue', thread: 'c', item: 'q-third', send: false })
    await queued()
    await queue.waitFor({ state: 'detached' })
    assert.equal(await draft.inputValue(), 'second')
  }))

test('a reminder is called off, and resuming after a limit turns off and on', () =>
  onThread('a', async (page) => {
    const live = (status: Record<string, JsonValue>) => says(page, { t: 'status', thread: 'a', status })
    await live({ reminders: [{ id: 'r1', at: Date.now() + 3_600_000, message: 'Look at the build' }] })
    const cancel = page.getByRole('button', { name: 'Cancel reminder' })
    await refusing(page, 'cancel_reminder', async (why) => {
      await cancel.click()
      await page.getByText(why).waitFor()
    })
    await cancel.click()
    assert.deepEqual(await sent(page, 'cancel_reminder'), { op: 'cancel_reminder', thread: 'a', reminder: 'r1' })
    await live({ reminders: [] })
    await cancel.waitFor({ state: 'detached' })

    const continue_at = Date.now() + 3_600_000
    await live({ continue_at, continue_off: false })
    const resume = (pressed: boolean) => page.getByRole('button', { name: /^Resume at/, pressed })
    await refusing(page, 'set_resume', async (why) => {
      await resume(true).click()
      await page.getByText(why).waitFor()
    })
    await resume(true).click()
    assert.deepEqual(await sent(page, 'set_resume'), { op: 'set_resume', thread: 'a', on: false })
    await live({ continue_at, continue_off: true })
    await resume(false).click()
    assert.deepEqual(await sent(page, 'set_resume'), { op: 'set_resume', thread: 'a', on: true })
  }))

test('a thread takes another model or another agent, and the hub remembers the pick', () =>
  onThread('a', async (page) => {
    const picker = page.getByRole('button', { name: 'Model and effort' })
    const item = (name: string) => page.getByRole('menu').getByRole('menuitem', { name: new RegExp(`^${name}`) })
    await picker.click()
    await item('Haiku').click()
    assert.deepEqual(await sent(page, 'update_thread'), { op: 'update_thread', thread: 'a', settings: { model: 'haiku' } })
    assert.deepEqual(await sent(page, 'set_pick'), { op: 'set_pick', agent: 'claude', settings: { model: 'haiku' } })

    const toCodex = async () => {
      await picker.click()
      await page.getByRole('menu').getByRole('button', { name: 'Codex' }).click()
      await item('GPT').click()
    }
    await refusing(page, 'switch_agent', async (why) => {
      await toCodex()
      await page.getByText(why).waitFor()
      assert.ok(await unsent(page, 'set_pick'), 'a pick the hub refused was remembered')
    })
    await toCodex()
    const settings = { account: 'main', model: 'gpt' }
    assert.deepEqual(await sent(page, 'switch_agent'), { op: 'switch_agent', thread: 'a', agent: 'codex', settings })
    assert.deepEqual(await sent(page, 'set_pick'), { op: 'set_pick', agent: 'codex', settings })
    await page.getByRole('alert').waitFor({ state: 'detached' })
  }))

const edges = (el: Locator) =>
  el.evaluate((e) => {
    const r = e.getBoundingClientRect()
    return [r.left, r.top, r.right, r.bottom]
  })

test('the model menu keeps its size and place whichever agent is looked at, also when models arrive late', () =>
  onThread('a', async (page) => {
    const list = (agent: string, count: number) => ({
      agent,
      version: '1',
      modes: [],
      models: Array.from({ length: count }, (_, i) => ({
        id: `${agent}${i}`,
        name: `${agent} ${i}`,
        hint: 'For long work across many files',
      })),
    })
    const arrives = (...choices: ReturnType<typeof list>[]) => says(page, { t: 'choices', choices } as StateMessage)
    await arrives()
    await page.getByRole('button', { name: 'Model and effort' }).click()
    const menu = page.getByRole('menu')
    const agent = (name: string) => menu.getByRole('button', { name })
    const look = async () => [await edges(menu), await edges(agent('Claude Code')), await edges(agent('Codex'))]
    const before = await look()
    await arrives(list('claude', 2), list('codex', 40))
    await menu.getByRole('menuitem', { name: 'claude 1' }).waitFor()
    assert.deepEqual(await look(), before)
    await agent('Codex').click()
    await menu.getByRole('menuitem', { name: 'codex 39' }).waitFor()
    assert.deepEqual(await look(), before)
  }))

test('what a click led to is said beside it, and stays in sight when the button goes', () =>
  onThread('a', async (page) => {
    const reminders = (items: JsonValue[]) => says(page, { t: 'status', thread: 'a', status: { reminders: items } } as StateMessage)
    await reminders([{ id: 'r1', at: Date.now() + 3_600_000, message: 'Look at the build' }])
    const cancel = page.getByRole('button', { name: 'Cancel reminder' })
    await refusing(page, 'cancel_reminder', async (why) => {
      await cancel.click()
      const said = page.getByText(why)
      await said.waitFor()
      const [left, top, right, bottom] = await edges(cancel)
      const [x0, y0, x1, y1] = await edges(said)
      const apart = Math.max(x0 - right, left - x1, y0 - bottom, top - y1)
      assert.ok(apart > 0 && apart < 40, `the answer is ${apart}px from its button`)
      await reminders([])
      await cancel.waitFor({ state: 'detached' })
      assert.deepEqual(await edges(said), [x0, y0, x1, y1])
    })
  }))

test('a discarded dictation stops at the hub, and Undo brings its words back', () =>
  onThread('a', async (page) => {
    const said = await dictate(page, false)
    assert.deepEqual(await sent(page, 'prepare_dictation'), { op: 'prepare_dictation', thread: 'a' })
    await push(page, { ...said, settled: 'Water the plants.', settled_to: 1 })
    await page.getByRole('button', { name: 'Discard the dictation' }).click()
    assert.deepEqual(await sent(page, 'cancel_dictation'), { op: 'cancel_dictation', dictation: said.dictation })
    const draft = page.locator('[data-composer]')
    assert.equal(await draft.inputValue(), '')
    await page.getByRole('button', { name: 'Undo' }).click()
    assert.equal(await draft.inputValue(), 'Water the plants.')
  }))

test('on a phone everything beside the message stays on screen while the agent works', async () => {
  for (const width of [360, 412]) {
    const context = await browser.newContext({ viewport: { width, height: 800 }, hasTouch: true })
    const page = await context.newPage()
    try {
      await page.goto(`${base}tests/composer/index.html`)
      await page.getByRole('button', { name: 'Open d' }).click()
      await page.getByRole('textbox').fill('and one more thing')
      for (const name of ['Attach files', 'Permissions', 'Model and effort', 'Stop', 'Queue']) {
        const box = (await page.getByLabel(name, { exact: true }).last().boundingBox())!
        assert.ok(box.x >= 0 && box.x + box.width <= width, `${name} ends at ${box.x + box.width} of ${width}`)
      }
      await page.getByText('Bypass all').waitFor()
    } finally {
      await context.close()
    }
  }
})
