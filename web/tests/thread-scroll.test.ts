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
  } catch (e) {
    throw new Error(`Playwright has no Chromium here: cd web && pnpm exec playwright install chromium\n${e}`)
  }
})

after(async () => {
  await browser?.close()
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

test('confirming a sent message does not jump the timeline when reading near the bottom', () =>
  withPage(async (page) => {
    await page
      .locator('.overflow-y-auto')
      .first()
      .evaluate((el) => {
        el.scrollTop = el.scrollHeight - el.clientHeight - 4
        el.dispatchEvent(new Event('scroll'))
      })
    const before = await messageTop(page, 'Reply a 4')
    await page.evaluate(() => window.threadFixture.sendPending('a', 'ping'))
    await page.evaluate(() => window.threadFixture.confirmPending('a', 'ping'))
    await page.getByText('Reply to ping', { exact: true }).waitFor({ state: 'attached' })
    await page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
    const after = await messageTop(page, 'Reply a 4')
    assert.ok(Math.abs(after - before) <= 2, `reply a 4 moved from ${before} to ${after}`)
    assert.ok((await fromBottom(page)) > 4, 'the timeline jumped to the bottom')
  }))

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
    await page.getByText('Sending', { exact: true }).waitFor()
    const bubble = await bubbles.last().elementHandle()
    await page.evaluate(() => window.threadFixture.startPending('a'))
    await page.getByText('Working', { exact: true }).waitFor()
    assert.deepEqual(await seen('first'), sent)
    assert.equal(await bubble!.evaluate((el) => el.isConnected), true, 'the message was drawn again')
    await page.evaluate(() => window.threadFixture.sendPending('a', 'and this'))
    const steered = await seen('and this')
    await page.evaluate(() => window.threadFixture.steerPending('a'))
    await page.getByText('Sending', { exact: true }).waitFor({ state: 'detached' })
    assert.deepEqual(await seen('and this'), steered)
  }))

test('a step opened while it runs is still open when it finishes', () =>
  withPage(async (page) => {
    await page.evaluate(() => {
      window.threadFixture.sendPending('a', 'build it')
      window.threadFixture.startPending('a')
      window.threadFixture.step('a', 'running')
    })
    const row = page.locator('[data-ui="tool-call"]').last()
    await row.locator('button').first().click()
    await page.evaluate(() => window.threadFixture.step('a', 'completed'))
    await row.and(page.locator('[data-status="completed"]')).waitFor()
    assert.equal(await row.locator('button').first().getAttribute('aria-expanded'), 'true')
  }))

test('an answer that beats the news of its turn leaves the message in place', () =>
  withPage(async (page) => {
    const below = async () => {
      await messageTop(page, 'first')
      return page.evaluate(() => {
        const top = (text: string) =>
          [...document.querySelectorAll('*')].find((el) => !el.children.length && el.textContent === text)!.getBoundingClientRect().top
        return top('first') - top('Reply a 12')
      })
    }
    await page.evaluate(() => window.threadFixture.sendPending('a', 'first'))
    const sent = await below()
    await page.evaluate(() => window.threadFixture.answerEarly('a', 'Early words'))
    await page.getByText('Early words').waitFor()
    assert.equal(await below(), sent)
    await page.evaluate(() => window.threadFixture.startPending('a'))
    assert.equal(await below(), sent)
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

test('a reload keeps a thread where you were reading', () =>
  withPage(async (page) => {
    await scrollMessageTo(page, 'Reply a 5', 60)
    const before = await messageTop(page, 'Reply a 5')
    assert.ok(before > 50 && before < 70)

    await page.reload()
    await page.getByRole('heading', { name: 'Thread a' }).waitFor()
    await page.getByText('Reply a 5', { exact: true }).waitFor()
    const after = await messageTop(page, 'Reply a 5')
    assert.ok(Math.abs(after - before) <= 2, `reply a 5 moved from ${before} to ${after}`)
  }))

test('a remembered message that is no longer loaded opens at the top of what is loaded', () =>
  withPage(async (page) => {
    await scrollMessageTo(page, 'Reply a 2', 50)
    await openThread(page, 'b')
    await page.evaluate(() => window.threadFixture.unloadBefore('a', 'a-t8'))
    await openThread(page, 'a')
    await page.getByText('Reply a 8', { exact: true }).waitFor()
    const top = await messageTop(page, 'Ask a 8')
    assert.ok(top >= 0 && top < 120, `the oldest loaded message should be near the top, got ${top}`)
    assert.ok((await fromBottom(page)) > 100, 'the timeline should not jump to the bottom')
  }))

test('a thread reopens at the message you were reading when something above it in its turn grew', () =>
  withPage(async (page) => {
    await scrollMessageTo(page, 'Reply a 4', -20)
    const before = await messageTop(page, 'Reply a 4')
    assert.ok(before > -30 && before < -10)

    await openThread(page, 'b')
    await page.evaluate(() => window.threadFixture.lengthenAsk('a', 4))
    await openThread(page, 'a')
    await page.getByText('A longer question.', { exact: false }).first().waitFor({ state: 'attached' })
    await page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))

    const after = await messageTop(page, 'Reply a 4')
    assert.ok(Math.abs(after - before) <= 2, `reply a 4 moved from ${before} to ${after}`)
  }))

test('an approval names the subagent that asks, and answering it leaves nothing to jump to', () =>
  withPage(async (page) => {
    await openThread(page, 'b')
    await page.evaluate(() => window.threadFixture.askApproval('a'))
    await openThread(page, 'a')
    await page.getByText('Asked by its subagent: Clean the build').waitFor()
    await page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
    await page.getByRole('button', { name: 'Allow once' }).click()
    await page.evaluate(() => window.threadFixture.answerApproval('a'))
    await page.getByRole('button', { name: 'Allow once' }).waitFor({ state: 'detached' })
    await page.waitForFunction(() => {
      const el = document.querySelector('.overflow-y-auto')
      return !!el && el.scrollHeight - el.scrollTop - el.clientHeight < 2
    })
    await page.getByRole('button', { name: 'Jump to latest' }).waitFor({ state: 'detached', timeout: 2000 })
  }))

test('wide tables and code spread evenly beside the text and never past the chat', async () => {
  for (const width of [1600, 1068, 800, 390]) {
    const context = await browser.newContext({ viewport: { width, height: 800 } })
    const page = await context.newPage()
    try {
      await page.goto(`${base}tests/thread-scroll/index.html?popout=1#/t/w`)
      await page.getByText('Text below.').waitFor()
      const seen = await page.evaluate(() => {
        const box = (el: Element) => {
          const r = el.getBoundingClientRect()
          return { left: r.left, right: r.right, width: r.width }
        }
        const text = [...document.querySelectorAll('[data-ui="agent-message"] p')].find((p) => p.textContent === 'Text below.')!
        const scroller = text.closest<HTMLElement>('.overflow-y-auto')!
        const from = scroller.getBoundingClientRect().left
        return {
          text: box(text),
          chat: { left: from, right: from + scroller.clientWidth },
          sideways: scroller.scrollWidth - scroller.clientWidth,
          blocks: [...document.querySelectorAll('[data-ui="agent-message"] :is(table, .codewrap)')].map(box),
          quote: box(document.querySelector('[data-ui="agent-message"] blockquote')!),
        }
      })
      const [table, code, nested, small, quoted] = seen.blocks
      assert.equal(seen.sideways, 0, `the chat scrolls sideways at ${width} px`)
      for (const b of seen.blocks) assert.ok(b.left >= seen.chat.left && b.right <= seen.chat.right, `past the chat at ${width} px`)
      for (const b of [table!, code!]) {
        const uneven = seen.text.left - b.left - (b.right - seen.text.right)
        assert.ok(Math.abs(uneven) <= 1.5, `off center by ${uneven} px at ${width} px`)
        assert.equal(b.width > seen.text.width + 100, width >= 1068, `${b.width} px wide at ${width} px`)
      }
      assert.equal(nested!.width > seen.text.width, width >= 1068)
      assert.ok(Math.abs(small!.width - seen.text.width) < 1, 'a small table is not as wide as the text')
      const inQuote = quoted!.left > seen.quote.left && quoted!.right <= seen.quote.right
      assert.ok(inQuote, `a quoted table leaves its quote at ${width} px`)
    } finally {
      await context.close()
    }
  }
})

test('the card beside the chat steps aside while a wide block passes, and scrolling over it scrolls the chat', async () => {
  const context = await browser.newContext({ viewport: { width: 1300, height: 700 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/thread-scroll/index.html?popout=1#/t/w`)
    const card = page.getByRole('region', { name: 'Thread details' })
    await card.waitFor()
    const box = (await card.boundingBox())!
    await page.mouse.move(box.x + 40, box.y + 60)
    await page.mouse.wheel(0, -200)
    await page.waitForFunction(() => {
      const el = document.querySelector('.overflow-y-auto')!
      return el.scrollHeight - el.scrollTop - el.clientHeight > 150
    })
    const top = () => page.evaluate(() => document.querySelector('.overflow-y-auto')!.scrollTop)
    for (const side of [card, page.getByRole('navigation', { name: 'Your messages' })]) {
      const at = (await side.boundingBox())!
      const from = await top()
      await page.mouse.click(at.x + 30, at.y + 20, { button: 'middle' })
      await page.mouse.move(at.x + 30, at.y - 5)
      await page.mouse.move(at.x + 30, 0)
      await page.waitForFunction((from) => document.querySelector('.overflow-y-auto')!.scrollTop !== from, from)
      await page.keyboard.press('Escape')
    }
    await scrollMessageTo(page, 'Text above.', 40)
    await card.waitFor({ state: 'hidden' })
    assert.equal(await page.getByRole('button', { name: 'Changes, files and terminal' }).isVisible(), true)
    await scrollMessageTo(page, 'Reply w 1', 40)
    await card.waitFor({ state: 'visible' })
  } finally {
    await context.close()
  }
})

test('what opens beside the chat ends above the composer, however long the draft', async () => {
  const context = await browser.newContext({ viewport: { width: 1140, height: 640 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/thread-scroll/index.html?popout=1#/t/w`)
    const composer = page.locator('[data-ui="composer"]')
    await composer.locator('textarea').fill(Array(12).fill('a line of the draft').join('\n'))
    for (const name of ['Your messages', 'Thread details']) {
      await page.getByRole('button', { name }).hover()
      const opened = page.getByRole('region', { name })
      await opened.waitFor()
      const [a, b] = [(await opened.boundingBox())!, (await composer.boundingBox())!]
      assert.ok(a.y + a.height <= b.y, `${name} ends at ${a.y + a.height} and the composer starts at ${b.y}`)
      assert.ok(a.height > 100, `${name} is only ${a.height} tall`)
      await composer.hover()
      await opened.waitFor({ state: 'detached' })
    }
  } finally {
    await context.close()
  }
})

test('my messages are listed beside the chat, mark the one I am reading, and jump there', async () => {
  const context = await browser.newContext({ viewport: { width: 1300, height: 700 } })
  const page = await context.newPage()
  try {
    await page.goto(`${base}tests/thread-scroll/index.html?popout=1#/t/a`)
    const list = page.getByRole('navigation', { name: 'Your messages' })
    const marked = (text: string) => list.locator('[aria-current="true"]').getByText(text, { exact: true }).waitFor()
    await marked('Ask a 12')
    assert.equal(await list.getByRole('button').count(), 12)
    for (const text of ['Ask a 2', 'Ask a 7', 'Ask a 11']) {
      await list.getByRole('button', { name: text, exact: true }).click()
      await marked(text)
      assert.equal(await page.locator('[data-ui="user-message"]').getByText(text, { exact: true }).isVisible(), true)
    }
    await list.getByRole('button', { name: 'Ask a 2', exact: true }).click()
    await page.waitForFunction(() => {
      const scroller = document.querySelector('.overflow-y-auto')!.getBoundingClientRect()
      const bubble = [...document.querySelectorAll('[data-ui="user-message"]')].find((el) => el.textContent === 'Ask a 2')!
      return Math.abs(bubble.getBoundingClientRect().top - scroller.top - 28) < 2
    })
    await page.locator('[data-ui="agent-message"]').first().hover()
    await page.mouse.wheel(0, -4000)
    await marked('Ask a 1')
  } finally {
    await context.close()
  }
})
