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
let scaled: Browser
let base: string

before(async () => {
  server = await createServer({
    root: web,
    configFile: path.join(web, 'vite.config.ts'),
    cacheDir: path.join(web, 'node_modules', '.vite-tests', 'thread-scroll'),
    logLevel: 'error',
    server: { port: 0, strictPort: false, hmr: false },
  })
  await server.listen()
  base = server.resolvedUrls!.local[0]
  try {
    browser = await chromium.launch({ args: ['--enable-blink-features=MiddleClickAutoscroll'] })
    scaled = await chromium.launch({ args: ['--force-device-scale-factor=1.25', '--window-size=1326,700'] })
  } catch (e) {
    throw new Error(`Playwright has no Chromium here: cd web && pnpm exec playwright install chromium\n${e}`)
  }
})

after(async () => {
  await browser?.close()
  await scaled?.close()
  await server?.close()
})

async function withPage(run: (page: Page) => Promise<void>) {
  const context = await browser.newContext()
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/thread-scroll/index.html`)
    await page.getByRole('heading', { name: 'Thread a' }).waitFor()
    await page.getByText('Reply a 1', { exact: true }).waitFor()
    await page.waitForFunction(() => {
      const el = document.querySelector('.overflow-y-auto')
      return !!el && el.scrollHeight - el.scrollTop - el.clientHeight < 2
    })
    await run(page)
  } finally {
    await context.close()
  }
}

async function openThread(page: Page, id: 'a' | 'b') {
  await page.getByRole('button', { name: `Open ${id}` }).click()
  await page.getByRole('heading', { name: `Thread ${id}` }).waitFor()
}

async function messageTop(page: Page, text: string) {
  const message = page.getByText(text, { exact: true })
  await message.waitFor()
  return message.evaluate((el) => {
    const scroller = el.closest('.overflow-y-auto')
    if (!scroller) throw new Error('message is outside the timeline scroller')
    return el.getBoundingClientRect().top - scroller.getBoundingClientRect().top
  })
}

async function scrollMessageTo(page: Page, text: string, offset: number) {
  const message = page.getByText(text, { exact: true })
  await message.waitFor()
  await message.evaluate(
    (el, offset) =>
      new Promise<void>((resolve) => {
        const scroller = el.closest('.overflow-y-auto')
        if (!scroller) throw new Error('message is outside the timeline scroller')
        const current = el.getBoundingClientRect().top - scroller.getBoundingClientRect().top
        scroller.addEventListener('scroll', () => resolve(), { once: true })
        scroller.scrollTop += current - offset
      }),
    offset,
  )
}

async function fromBottom(page: Page) {
  return page
    .locator('.overflow-y-auto')
    .first()
    .evaluate((el) => el.scrollHeight - el.scrollTop - el.clientHeight)
}

test('a message stays exactly where it was sent, once, while the hub confirms it', () =>
  withPage(async (page) => {
    const bubbles = page.locator('[data-ui="user-message"]')
    const settled = () => page.evaluate(() => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r()))))
    const seen = async (text: string) => {
      await settled()
      const mine = bubbles.getByText(text, { exact: true })
      assert.equal(await mine.count(), 1, `${text} shows ${await mine.count()} times`)
      return { top: await messageTop(page, text), before: await messageTop(page, 'Reply a 12'), end: await fromBottom(page) }
    }
    await page.evaluate(() => window.threadFixture.sendPending('a', 'first'))
    const sent = await seen('first')
    const bubble = await bubbles.last().elementHandle()
    await page.evaluate(() => window.threadFixture.startPending('a'))
    assert.deepEqual(await seen('first'), sent)
    assert.equal(await bubble!.evaluate((el) => el.isConnected), true, 'the message was drawn again')
    await page.evaluate(() => window.threadFixture.sendPending('a', 'and this'))
    const steered = await seen('and this')
    await page.evaluate(() => window.threadFixture.steerPending('a'))
    assert.deepEqual(await seen('and this'), steered)
  }))

test('confirming a sent message leaves a scrolled-up reader where they were', () =>
  withPage(async (page) => {
    await scrollMessageTo(page, 'Reply a 4', 40)
    const before = await messageTop(page, 'Reply a 4')
    await page.evaluate(() => window.threadFixture.sendPending('a', 'ping'))
    await page.evaluate(() => window.threadFixture.confirmPending('a', 'ping'))
    await page.getByText('Reply to ping', { exact: true }).waitFor({ state: 'attached' })
    await page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
    const after = await messageTop(page, 'Reply a 4')
    assert.ok(Math.abs(after - before) <= 2, `reply a 4 moved from ${before} to ${after}`)
    assert.ok((await fromBottom(page)) > 100, 'the timeline should not be stuck to the bottom')
  }))

test('closing a right-click menu leaves the thread where it was', () =>
  withPage(async (page) => {
    await scrollMessageTo(page, 'Reply a 4', 40)
    const before = await messageTop(page, 'Reply a 4')
    const box = (await page.getByText('Reply a 4', { exact: true }).boundingBox())!
    await page.mouse.click(box.x + 20, box.y + box.height / 2, { button: 'right' })
    const menu = page.getByRole('menuitem', { name: 'Copy message' })
    await menu.waitFor()
    await page.mouse.click(5, 300)
    await menu.waitFor({ state: 'detached' })
    await page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
    const after = await messageTop(page, 'Reply a 4')
    assert.ok(Math.abs(after - before) <= 2, `reply a 4 moved from ${before} to ${after}`)
  }))

test('a thread reopens at the message you were reading even when new output arrived while away', () =>
  withPage(async (page) => {
    await scrollMessageTo(page, 'Reply a 4', 40)
    const before = await messageTop(page, 'Reply a 4')
    assert.ok(before > 30 && before < 50)

    await openThread(page, 'b')
    await page.evaluate(() => window.threadFixture.addTurn('a', 99))
    await openThread(page, 'a')
    await page.getByText('Reply a 99', { exact: true }).waitFor({ state: 'attached' })

    const after = await messageTop(page, 'Reply a 4')
    assert.ok(Math.abs(after - before) <= 2, `reply a 4 moved from ${before} to ${after}`)
    assert.ok((await fromBottom(page)) > 100, 'the timeline should not be stuck to the bottom')
  }))

test('a long turn shows its end in the first picture and the rest joins without moving it', () =>
  withPage(async (page) => {
    const seen = await page.evaluate(async () => {
      window.threadFixture.open('long')
      const seen: { drawn: number; last: number }[] = []
      for (let i = 0; i < 400; i++) {
        await new Promise(requestAnimationFrame)
        const shown = [...document.querySelectorAll('[data-find^="long-t1-m"]')].filter((e) => e.getClientRects().length)
        if (shown.length) seen.push({ drawn: shown.length, last: shown.at(-1)!.getBoundingClientRect().bottom })
        if (shown.length === 90) break
      }
      return seen
    })
    assert.ok(seen[0]!.drawn < 45, `${seen[0]!.drawn} of 90 messages were drawn before the first picture`)
    assert.equal(seen.at(-1)!.drawn, 90)
    const spots = seen.map((s) => s.last)
    assert.ok(
      Math.max(...spots) - Math.min(...spots) <= 1,
      `the last message moved between ${Math.min(...spots)} and ${Math.max(...spots)}`,
    )
    assert.ok((await fromBottom(page)) < 2)
  }))

test('opening a thread with a waiting card above the end scrolls to the card', () =>
  withPage(async (page) => {
    await page.evaluate(() => {
      window.threadFixture.askAccess('b', 'in the turn')
      for (let i = 9; i <= 20; i++) window.threadFixture.addTurn('b', i)
    })
    await openThread(page, 'b')
    const card = page.locator('[data-request="hub-1"]')
    await card.waitFor()
    await page.waitForFunction(() => {
      const sc = document.querySelector('.overflow-y-auto')
      const el = document.querySelector('[data-request="hub-1"]')
      if (!sc || !el) return false
      const s = sc.getBoundingClientRect()
      const r = el.getBoundingClientRect()
      return r.height > 0 && r.bottom > s.top + 32 && r.top < s.bottom - 32
    })
  }))

test('a thread left at the bottom reopens at the bottom with new output that arrived while away', () =>
  withPage(async (page) => {
    await page
      .locator('.overflow-y-auto')
      .first()
      .evaluate((el) => (el.scrollTop = el.scrollHeight))
    await page.waitForFunction(() => {
      const el = document.querySelector('.overflow-y-auto')
      return !!el && el.scrollHeight - el.scrollTop - el.clientHeight < 2
    })

    await openThread(page, 'b')
    await page.evaluate(() => window.threadFixture.addTurn('a', 99))
    await openThread(page, 'a')
    await page.getByText('Reply a 99', { exact: true }).waitFor()
    await page.waitForFunction(() => {
      const el = document.querySelector('.overflow-y-auto')
      return !!el && el.scrollHeight - el.scrollTop - el.clientHeight < 2
    })
    assert.ok((await fromBottom(page)) < 2)
  }))

for (const where of ['in the turn', 'at the end'] as const)
  test(`a waiting card ${where} stays put and takes an answer while the agent writes`, () =>
    withPage(async (page) => {
      await page.evaluate((where) => window.threadFixture.askAccess('a', where), where)
      const allow = page.getByRole('button', { name: 'Allow for 2 hours' })
      await allow.waitFor()
      await page.evaluate(() => window.threadFixture.write('a'))
      await page.waitForFunction(() => window.threadFixture.wrote > 20)
      const top = () => page.evaluate(() => document.querySelector('[data-request="hub-1"]')!.getBoundingClientRect().top)
      const before = await top()
      await page.waitForFunction(() => window.threadFixture.wrote > 120)
      assert.ok(Math.abs((await top()) - before) <= 1.5, `the card moved from ${before} to ${await top()}`)
      const box = (await allow.boundingBox())!
      await page.mouse.click(box.x + box.width / 2, box.y + box.height / 2)
      await page.getByText("The hub isn't connected").waitFor({ timeout: 3000 })
    }))

test('a thread follows its newest line again once the waiting card is out of view', () =>
  withPage(async (page) => {
    await page.evaluate(() => window.threadFixture.askAccess('a', 'in the turn'))
    await page.getByRole('button', { name: 'Allow for 2 hours' }).waitFor()
    await page.evaluate(() => window.threadFixture.write('a'))
    await page.waitForFunction(() => window.threadFixture.wrote > 200)
    assert.ok((await fromBottom(page)) > 8, 'the thread still followed its newest line')
    await page.locator('.overflow-y-auto').first().hover()
    const past = () =>
      page.evaluate(() => {
        const el = document.querySelector('.overflow-y-auto')!
        const card = document.querySelector('[data-request="hub-1"]')!.getBoundingClientRect()
        return card.bottom < el.getBoundingClientRect().top && el.scrollHeight - el.scrollTop - el.clientHeight < 2
      })
    await page.waitForFunction(() => window.threadFixture.wrote > 500)
    while (!(await past())) await page.mouse.wheel(0, 2000)
    const wrote = await page.evaluate(() => window.threadFixture.wrote)
    await page.waitForFunction((n) => window.threadFixture.wrote > n + 60, wrote)
    assert.ok((await fromBottom(page)) < 40, 'the thread stopped following')
  }))

test('on a screen scaled by a fraction, steps folding at the end leave no way to jump to the end', async () => {
  const context = await scaled.newContext({ viewport: null })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/thread-scroll/index.html`)
    await page.getByText('Reply a 1', { exact: true }).waitFor()
    const strays = await page.evaluate(async () => {
      const scroller = document.querySelector<HTMLElement>('.overflow-y-auto')!
      const steps = document.createElement('div')
      scroller.querySelector('[data-ui="content"]')!.append(steps)
      const frame = () => new Promise((done) => requestAnimationFrame(done))
      const betweenFrames = () =>
        new Promise((done) => {
          const { port1, port2 } = new MessageChannel()
          port1.onmessage = done
          port2.postMessage(0)
        })
      let strays = 0
      for (let i = 0; i < 60; i++) {
        scroller.parentElement!.style.marginBottom = `${(i * 0.137) % 2}px`
        steps.style.height = `${100 + i * 0.37}px`
        await frame()
        await betweenFrames()
        steps.style.height = '10px'
        scroller.getBoundingClientRect()
        steps.style.height = `${50 + i * 0.13}px`
        await frame()
        await frame()
        await frame()
        const jump = [...document.querySelectorAll('button')].find((b) => b.textContent?.includes('Jump to latest'))
        if (jump) strays++
        jump?.click()
      }
      return strays
    })
    assert.equal(strays, 0, `the button showed ${strays} times`)
  } finally {
    await context.close()
  }
})
