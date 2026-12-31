import { Show, onCleanup, onMount, type JSX } from 'solid-js'
import X from 'lucide-solid/icons/x'
import { cancelDictation } from '../lib/dictating'
import { dictationSays, type Talk } from '../lib/talk'
import { hubConnected, state } from '../lib/state'

const mb = (bytes: number) => Math.round(bytes / 1e6)
const clock = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`

export default function DictationStrip(props: { talk: Talk; onDone: () => void; send: JSX.Element }) {
  const phase = () => props.talk.phase()
  const status = () => {
    const got = state.speech?.getting
    if (phase() === 'getting') return got ? `${mb(got.got)} of ${mb(got.size)} MB` : ''
    return clock(props.talk.seconds())
  }
  return (
    <div data-ui="dictation" class="col-span-3 flex min-w-0 flex-wrap items-center gap-1 pt-0.5 pr-2 pb-2 pl-2">
      <p role="status" class="w-full px-2 text-[12.5px] text-warn empty:hidden">
        {props.talk.trouble()}
      </p>
      <button
        data-ui="button"
        type="button"
        aria-label={phase() === 'getting' ? 'Close' : 'Discard the dictation'}
        title={phase() === 'getting' ? 'Close. The download carries on.' : 'Discard (Esc)'}
        class="flex size-8 shrink-0 items-center justify-center rounded-lg text-mute hover:bg-ink/5 hover:text-ink max-md:size-9"
        onClick={cancelDictation}
      >
        <X size={16} />
      </button>
      <Heron talk={props.talk} />
      <span class="sr-only" role="status">
        {dictationSays(props.talk)}
      </span>
      <Show when={!hubConnected() && phase() !== 'getting'}>
        <span class="shrink-0 text-[12.5px] text-warn" title="The recording is kept here and written down when the hub is back.">
          Offline
        </span>
      </Show>
      <span class="num shrink-0 px-1.5 text-[12.5px] whitespace-nowrap text-mute">{status()}</span>
      <Show when={phase() === 'listening' || phase() === 'finishing'}>
        <button
          data-ui="button"
          type="button"
          disabled={phase() === 'finishing'}
          class="h-8 shrink-0 rounded-lg bg-ink/[0.07] px-3 text-[13px] font-medium hover:bg-ink/[0.11] disabled:opacity-50 max-md:h-9"
          onClick={() => props.onDone()}
        >
          Done
        </button>
      </Show>
      {props.send}
    </div>
  )
}

const mix = (a: number, b: number, k: number) => a + (b - a) * k
const smooth = (k: number) => (k < 0 ? 0 : k > 1 ? 1 : k * k * (3 - 2 * k))

type Point = [number, number]

function turned(p: Point, degrees: number, around: Point): Point {
  const a = (degrees * Math.PI) / 180
  const [x, y] = [p[0] - around[0], p[1] - around[1]]
  return [around[0] + x * Math.cos(a) - y * Math.sin(a), around[1] + x * Math.sin(a) + y * Math.cos(a)]
}

const FEET: Point = [39.7, 48.6]
const NECK: Point = [34.4, 20]
const TIP: Point = [57.4, 26.2]
const STEP = 2
const RIPPLES = [
  { phase: 0, wide: 0.115, fine: 0.21, tall: 1, speed: 15 },
  { phase: 2.1, wide: 0.092, fine: 0.18, tall: 0.8, speed: 12.5 },
  { phase: 4.2, wide: 0.074, fine: 0.15, tall: 0.6, speed: 10 },
]

function Heron(props: { talk: Talk }) {
  let canvas!: HTMLCanvasElement
  let bird!: SVGGElement
  let head!: SVGGElement
  let plume!: SVGPathElement
  let upper!: SVGPathElement
  let lower!: SVGPathElement
  const calm = matchMedia('(prefers-reduced-motion: reduce)').matches

  onMount(() => {
    const at = canvas.getContext('2d')!
    let [width, height] = [0, 0]
    let warm = ''
    let cool = ''
    let line = ''
    let dark = false
    let frame = 0
    let last = performance.now()
    let level = 0
    let work = 0
    const heard: Point[] = []

    const measure = () => {
      const box = canvas.getBoundingClientRect()
      const dots = devicePixelRatio || 1
      ;[width, height] = [box.width, box.height]
      canvas.width = Math.round(width * dots)
      canvas.height = Math.round(height * dots)
      at.setTransform(dots, 0, 0, dots, 0, 0)
    }
    const colours = () => {
      const css = getComputedStyle(canvas)
      const part = (c: string) => (/[\d.]+/g[Symbol.match](c) ?? ['0', '0', '0']).slice(0, 3).join(',')
      cool = part(css.color)
      warm = part(css.caretColor)
      line = css.outlineColor
      dark = css.colorScheme.includes('dark')
    }
    const sized = new ResizeObserver(measure)
    sized.observe(canvas)
    const themed = new MutationObserver(colours)
    themed.observe(document.documentElement, { attributes: true })
    measure()
    colours()

    const stroke = (path: Point[], style: string | CanvasGradient, thick: number, blur = 0) => {
      at.strokeStyle = style
      at.lineWidth = thick
      at.lineCap = at.lineJoin = 'round'
      at.filter = blur ? `blur(${blur}px)` : 'none'
      at.beginPath()
      path.forEach(([x, y], i) => (i ? at.lineTo(x, y) : at.moveTo(x, y)))
      at.stroke()
      at.filter = 'none'
    }

    const progress = (now: number) => {
      const got = state.speech?.getting
      const done = got ? got.got / got.size : 0
      const [from, y] = [46, height * 0.55]
      const to = mix(from, width - 4, done)
      stroke(
        [
          [from, y],
          [width - 4, y],
        ],
        line,
        2,
      )
      const fill = at.createLinearGradient(from, 0, width, 0)
      fill.addColorStop(0, `rgb(${cool})`)
      fill.addColorStop(1, `rgb(${warm})`)
      const water: Point[] = []
      for (let x = from; x <= to; x += 3)
        water.push([x, y + (calm ? 0 : Math.sin(x * 0.09 - now / 260) * 1.6 * Math.min(1, (to - x) / 30))])
      if (water.length > 1) stroke(water, fill, 2)
    }

    const water = (now: number, [from, top]: Point) => {
      const middle = height * 0.55
      const run = width > 260 ? 330 : 190
      const loud = (x: number) => {
        const ago = ((x - from) / run) * 1000
        const i = heard.findIndex(([when]) => now - when >= ago)
        return heard.at(i)?.[1] ?? 0
      }
      const levels: number[] = []
      for (let x = from; x <= width; x += STEP) levels.push(loud(x))
      const ripples = RIPPLES.map((r) =>
        levels.map((heardThen, i): Point => {
          const along = i * STEP
          const x = from + along
          const time = calm ? 0 : (now / 1000) * r.speed
          const swell = heardThen * Math.min(1, along / 26) * (1 - (along / (width - from)) * 0.35)
          const wave = Math.sin(along * r.wide - time + r.phase) * 0.68 + Math.sin(along * r.fine - time * 1.7 + r.phase * 1.6) * 0.32
          const still = calm ? 0 : Math.sin(x * 0.05 - now / 700 + r.phase) * 0.7
          return [x, mix(top, middle, smooth(along / 60)) + still + wave * swell * height * 0.44 * r.tall]
        }),
      )
      const fade = (first: string, then: string, strong: number) => {
        const g = at.createLinearGradient(from, 0, width, 0)
        g.addColorStop(0, `rgba(${first},${strong})`)
        g.addColorStop(0.35, `rgba(${then},${strong})`)
        g.addColorStop(1, `rgba(${then},0)`)
        return g
      }
      if (dark) {
        at.globalCompositeOperation = 'lighter'
        stroke(ripples[0], fade(warm, cool, 0.35 + 0.4 * level), 5, 5)
      }
      stroke(ripples[2], fade(cool, cool, 0.28), 1.2)
      stroke(ripples[1], fade(cool, cool, 0.55), 1.4)
      stroke(ripples[0], fade(warm, cool, 1), 1.9)
      if (!calm && work > 0.05) {
        const far = Math.min(width, from + 260)
        for (let i = 0; i < 3; i++) {
          const u = (now / 620 + i / 3) % 1
          const x = far - (far - from) * u
          const y = ripples[0][Math.min(ripples[0].length - 1, Math.max(0, Math.round((x - from) / STEP)))]?.[1]
          if (y === undefined) continue
          const glow = at.createRadialGradient(x, y, 0, x, y, 9)
          glow.addColorStop(0, `rgba(${warm},1)`)
          glow.addColorStop(1, `rgba(${warm},0)`)
          at.globalAlpha = work * Math.sin(u * Math.PI) * 0.9
          at.fillStyle = glow
          at.beginPath()
          at.arc(x, y, 9, 0, 7)
          at.fill()
        }
        at.globalAlpha = 1
      }
      at.globalCompositeOperation = 'source-over'
    }

    const draw = (now: number) => {
      frame = requestAnimationFrame(draw)
      const passed = Math.min(0.05, (now - last) / 1000)
      last = now
      const { talk } = props
      const busy = talk.hearing || talk.phase() === 'finishing'
      level += (talk.level - level) * (1 - Math.exp(-passed * (talk.level > level ? 26 : 7)))
      work = mix(work, busy ? 1 : 0, 1 - Math.exp(-passed * 12))
      heard.unshift([now, level])
      heard.length = Math.min(heard.length, 240)
      const caught = (now - talk.landed) / 1000
      const dip = calm || caught > 0.5 || caught < 0 ? 0 : Math.sin(Math.min(1, caught / 0.5) * Math.PI) ** 1.5
      const sway = calm ? 0 : Math.sin(now / 900) * 1.2
      const lean = sway * 0.5 - level * 3 + dip * 13
      const nod = level * -7 + dip * 20 + work * 5 + sway
      const turn = (el: SVGElement, degrees: number, x: number, y: number) =>
        el.setAttribute('transform', `rotate(${degrees.toFixed(2)} ${x} ${y})`)
      turn(bird, lean, ...FEET)
      turn(head, nod, ...NECK)
      turn(upper, level * -17, 35, 20.2)
      turn(lower, level * 13, 35, 20.2)
      turn(plume, level * 9 - dip * 8, 33, 16.6)
      const tip = turned(turned(TIP, nod, NECK), lean, FEET)
      at.clearRect(0, 0, width, height)
      if (talk.phase() === 'getting') progress(now)
      else water(now, [((tip[0] - 8) / 52) * 40 + 3, ((tip[1] - 10) / 47) * 36 + 1])
    }
    frame = requestAnimationFrame(draw)
    onCleanup(() => {
      cancelAnimationFrame(frame)
      sized.disconnect()
      themed.disconnect()
    })
  })

  return (
    <div class="relative h-8 min-w-11 flex-1" aria-hidden="true">
      <canvas ref={canvas} class="dictation-water absolute inset-x-0 -top-0.5 h-9 w-full" />
      <svg width="40" height="36" viewBox="8 10 52 47" class="absolute -top-0.5 left-0 overflow-visible">
        <g ref={bird}>
          <path d="M34.6 20A16 16 0 1 0 39.7 48.6" class="dictation-neck" />
          <g ref={head}>
            <path ref={plume} d="M34.1 16.9Q25 11.8 12.1 17.1Q23.7 15.7 30.8 16.4Z" class="dictation-plume" />
            <path ref={upper} d="M36.1 16.8L57.4 26.2L34.6 20.6Z" class="dictation-beak" />
            <path ref={lower} d="M34.3 23.6L57.4 26.2L34.6 19.6Z" class="dictation-beak" />
            <circle cx="33.9" cy="19.3" r="1.25" class="dictation-eye" />
          </g>
        </g>
      </svg>
    </div>
  )
}
