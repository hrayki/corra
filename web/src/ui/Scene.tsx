import { Show, createEffect, createSignal, on, onCleanup } from 'solid-js'
import { mode, theme } from '../lib/theme'
import { state, liveStatus } from '../lib/state'
import { boxOf, frames, happened, keepOff, moveSurface, surfaces, tell, whenResized } from '../lib/scene'
import { themeFile, type Theme } from '../themes'

const zero = performance.timeOrigin + performance.now()
const calm = matchMedia('(prefers-reduced-motion: reduce)')
const SETTLES = 400
const AGAIN_AFTER = [500, 2000, 8000, 30_000]
const RAN_WELL = 60_000

async function sceneFile(t: Theme, name: string): Promise<string | ArrayBuffer | ImageBitmap> {
  const res = await fetch(themeFile(t, name))
  if (!res.ok) throw new Error(`the hub answered ${res.status} for ${name}`)
  if (/\.(js|glsl|json)$/.test(name)) return res.text()
  if (/\.(webp|avif|png|jpg)$/.test(name)) return createImageBitmap(await res.blob())
  return res.arrayBuffer()
}

export default function Scene() {
  return (
    <Show when={theme().scene && theme()} keyed>
      {(t) => (
        <>
          <Frame theme={t} layer="back" />
          <Show when={t.scene!.front}>
            <Frame theme={t} layer="front" />
          </Show>
        </>
      )}
    </Show>
  )
}

function Frame(props: { theme: Theme; layer: 'back' | 'front' }) {
  let el!: HTMLIFrameElement
  const [broken, setBroken] = createSignal(false)
  const scene = props.theme.scene!

  const start = async () => {
    const names = scene.files ?? []
    const [code, ...files] = await Promise.all([scene.file, ...names].map((n) => sceneFile(props.theme, n)))
    el.contentWindow?.postMessage(
      {
        type: 'start',
        code,
        files: Object.fromEntries(names.map((n, i) => [n, files[i]])),
        mode: mode(),
        layer: props.layer,
        still: calm.matches,
        zero,
      },
      '*',
      files.filter((f) => typeof f !== 'string'),
    )
    tell({ type: 'working', count: working() })
    tell({ type: 'composer', box: boxOf(document.querySelector('[data-ui="composer"]')) })
    tell({ type: 'surfaces', list: surfaces() })
  }

  const heard = (e: MessageEvent) => {
    if (e.source !== el.contentWindow) return
    if (e.data?.type === 'ready') run()
    if (e.data?.type === 'failed') fail(e.data.message)
    if (e.data?.type === 'move') moveSurface(e.data.id, e.data.by)
  }
  let tries = 0
  let began = 0
  let again: ReturnType<typeof setTimeout> | undefined
  const run = () => {
    began = performance.now()
    void start().catch(fail)
  }
  const fail = (e: unknown) => {
    if (performance.now() - began > RAN_WELL) tries = 0
    const wait = AGAIN_AFTER[tries++]
    console.warn(`the ${props.theme.name} theme's scene stopped`, e)
    clearTimeout(again)
    if (wait === undefined) setBroken(true)
    else again = setTimeout(run, wait)
  }

  addEventListener('message', heard)
  onCleanup(() => {
    removeEventListener('message', heard)
    clearTimeout(again)
    frames.delete(el)
  })
  if (props.layer === 'back') follow()

  return (
    <Show when={!broken()}>
      <iframe
        ref={(f) => {
          el = f
          frames.add(f)
        }}
        data-ui="scene"
        data-layer={props.layer}
        data-safe={props.layer === 'front' ? '' : undefined}
        src="/scene.html"
        sandbox="allow-scripts"
        aria-hidden="true"
        tabindex={-1}
      />
    </Show>
  )
}

const working = () => Object.values(state.threads).filter((t) => liveStatus(t) === 'running').length

function follow() {
  createEffect(on(mode, (m) => tell({ type: 'mode', mode: m }), { defer: true }))
  createEffect(on(working, (count) => tell({ type: 'working', count }), { defer: true }))
  createEffect<Record<string, string>>((was) => {
    const now = Object.fromEntries(Object.values(state.threads).map((t) => [t.id, liveStatus(t)]))
    for (const [id, status] of Object.entries(now)) {
      if (!was[id] || was[id] === status) continue
      if (status === 'waiting') happened('waiting')
      else if (status === 'error') happened('failed')
      else if (status === 'idle' && was[id] === 'running') happened('done')
    }
    return now
  }, {})

  let queued = false
  let at = [0, 0]
  const move = (e: PointerEvent) => {
    at = [e.clientX, e.clientY]
    if (queued) return
    queued = true
    requestAnimationFrame(() => {
      queued = false
      tell({ type: 'pointer', x: at[0], y: at[1] })
    })
  }
  const focus = () => tell({ type: 'focus', on: document.hasFocus() })
  addEventListener('pointermove', move, { passive: true })
  addEventListener('focus', focus)
  addEventListener('blur', focus)

  const press = (e: PointerEvent) => tell({ type: 'press', x: e.clientX, y: e.clientY })
  addEventListener('pointerdown', press, { passive: true })
  const typing = (e: Event) => {
    if (e.target instanceof Element && e.target.closest('[data-ui="composer"]')) happened('typed')
  }
  addEventListener('input', typing, { passive: true })

  let looking = 0
  let last = ''
  let until = 0
  const report = () => {
    for (const f of frames) if (f.dataset.layer === 'front') keepOff(f)
    const list = surfaces()
    resized.follow()
    const now = JSON.stringify(list)
    if (now === last) return
    last = now
    tell({ type: 'surfaces', list })
    tell({ type: 'composer', box: list.find((s) => s.kind === 'composer')?.box })
  }
  const resized = whenResized(report)
  const look = (at: number) => {
    looking = at < until ? requestAnimationFrame(look) : 0
    report()
  }
  const soon = () => {
    looking ||= requestAnimationFrame(look)
  }
  const changes = new MutationObserver(() => {
    until = performance.now() + SETTLES
    soon()
  })
  changes.observe(document.body, { childList: true, subtree: true, attributeFilter: ['class', 'data-open'] })
  addEventListener('scroll', soon, { capture: true, passive: true })
  addEventListener('resize', soon)
  const checks = setInterval(soon, 1000)
  soon()
  onCleanup(() => {
    removeEventListener('pointermove', move)
    removeEventListener('focus', focus)
    removeEventListener('blur', focus)
    removeEventListener('pointerdown', press)
    removeEventListener('input', typing)
    removeEventListener('scroll', soon, { capture: true })
    removeEventListener('resize', soon)
    clearInterval(checks)
    cancelAnimationFrame(looking)
    changes.disconnect()
    resized.stop()
  })
}
