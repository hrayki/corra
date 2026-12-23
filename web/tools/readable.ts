import type { Page } from 'playwright'

export type Seen = { text: string; colour: number[]; least: number; box: [number, number, number, number] }

export async function scrollThread(page: Page, part: number, settle: number) {
  await page
    .locator('[data-ui="timeline"] > div')
    .first()
    .evaluate((el, part) => {
      el.dispatchEvent(new WheelEvent('wheel', { deltaY: -1 }))
      el.scrollTop = part * (el.scrollHeight - el.clientHeight)
    }, part)
  await page.waitForTimeout(settle)
}

export async function answersReady(page: Page) {
  await page
    .waitForFunction(
      () =>
        [...document.querySelectorAll('[data-request] [data-waits]')].every((button) => {
          const r = button.getBoundingClientRect()
          const top = document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2)
          return !top || !button.contains(top)
        }),
      undefined,
      { timeout: 3000 },
    )
    .catch(() => console.warn('a request still waits to be read'))
  await page.waitForTimeout(200)
}

export const showHoverControls = (page: Page) =>
  page.addStyleTag({ content: '[data-ui="timeline"] * { opacity: 1 !important; transition: none !important }' })

const painted = async (page: Page) => {
  for (let frame = 0; frame < 3; frame++) {
    await page.evaluate(() => new Promise<void>((done) => requestAnimationFrame(() => setTimeout(done))))
    await page.screenshot({ clip: { x: 0, y: 0, width: 1, height: 1 } })
  }
}

export const textOnScreen = (page: Page) =>
  page.evaluate(() => {
    const root = getComputedStyle(document.documentElement)
    const ctx = document.createElement('canvas').getContext('2d', { willReadFrequently: true })!
    const rgba = (colour: string) => {
      ctx.clearRect(0, 0, 1, 1)
      ctx.fillStyle = colour
      ctx.fillRect(0, 0, 1, 1)
      const [r, g, b, a] = ctx.getImageData(0, 0, 1, 1).data
      return [r, g, b, a / 255]
    }
    const quiet = ['--faint', '--accent', '--ok', '--warn', '--bad', '--done'].map((name) => rgba(root.getPropertyValue(name)).join())
    const seen: Seen[] = []
    const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT)
    for (let node = walk.nextNode(); node; node = walk.nextNode()) {
      const text = node.textContent!.trim()
      const el = node.parentElement!
      if (!text || el.closest('.sr-only, :disabled')) continue
      const range = document.createRange()
      range.selectNodeContents(node)
      let opacity = 1
      for (let up: Element | null = el; up; up = up.parentElement) opacity *= Number(getComputedStyle(up).opacity)
      if (opacity < 0.1) continue
      const colour = rgba(getComputedStyle(el).color)
      const least = quiet.includes(colour.join()) ? 3 : 4.5
      colour[3] *= opacity
      const shown = el.getBoundingClientRect()
      for (const full of range.getClientRects()) {
        const left = Math.max(full.left, shown.left)
        const r = new DOMRect(left, full.y, Math.min(full.right, shown.right) - left, full.height)
        const [across, down] = [Math.min(3, r.width / 4), Math.min(3, r.height / 4)]
        const spots = [r.x + across, r.x + r.width / 2, r.right - across].flatMap((x) =>
          [r.y + down, r.y + r.height / 2, r.bottom - down].map((y) => [x, y]),
        )
        if (r.width < 4 || !spots.every(([x, y]) => el.contains(document.elementFromPoint(x, y)))) continue
        if (r.x < 0 || r.y < 0 || r.right > innerWidth || r.bottom > innerHeight) continue
        seen.push({ text: text.slice(0, 40), colour, least, box: [r.x, r.y, r.width, r.height] })
      }
    }
    return seen
  })

export const unreadable = async (page: Page, seen: Seen[]) => {
  const hide = await page.addStyleTag({
    content: '*, *::placeholder { color: transparent !important; transition: none !important } svg { visibility: hidden !important }',
  })
  await painted(page)
  const shot = (await page.screenshot()).toString('base64')
  await hide.evaluate((el) => el.parentNode!.removeChild(el))
  await painted(page)
  return page.evaluate(
    async ({ shot, seen }) => {
      const img = new Image()
      img.src = `data:image/png;base64,${shot}`
      await img.decode()
      const canvas = document.createElement('canvas')
      canvas.width = img.width
      canvas.height = img.height
      const ctx = canvas.getContext('2d', { willReadFrequently: true })!
      ctx.drawImage(img, 0, 0)
      const linear = (x: number) => (x <= 10.31475 ? x / 255 / 12.92 : ((x / 255 + 0.055) / 1.055) ** 2.4)
      const light = (r: number, g: number, b: number) => 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
      const scale = img.width / innerWidth
      return seen.flatMap(({ text, colour, least, box }) => {
        const [x, y, w, h] = box.map((v) => Math.round(v * scale))
        const { data } = ctx.getImageData(x, y, Math.max(1, w), Math.max(1, h))
        const ratios: number[] = []
        for (let i = 0; i < data.length; i += 4) {
          const under = [data[i], data[i + 1], data[i + 2]]
          const [r, g, b] = under.map((v, n) => colour[n] * colour[3] + v * (1 - colour[3]))
          const [a, z] = [light(r, g, b), light(under[0], under[1], under[2])]
          ratios.push((Math.max(a, z) + 0.05) / (Math.min(a, z) + 0.05))
        }
        const worst = ratios.sort((a, z) => a - z)[Math.floor(ratios.length * 0.03)]
        return worst < least ? [`"${text}" ${worst.toFixed(2)} of ${least} at ${Math.round(box[0])},${Math.round(box[1])}`] : []
      })
    },
    { shot, seen },
  )
}
