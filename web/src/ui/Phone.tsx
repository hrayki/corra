import { Match, Show, Switch, createEffect, createMemo, createSignal, on, onCleanup } from 'solid-js'
import { produce } from 'solid-js/store'
import ChevronLeft from 'lucide-solid/icons/chevron-left'
import Circle from 'lucide-solid/icons/circle'
import Smartphone from '~glyph/device-mobile'
import Square from 'lucide-solid/icons/square'
import { b64bytes, listenPhone } from '../lib/connect'
import { hubConnected, setState, state } from '../lib/state'
import { call } from '../lib/transport'
import { providerLabel, providerOf } from '../lib/catalog'
import { updateSettings } from '../lib/hub'
import { go } from '../lib/nav'
import { errorText, useAction } from '../lib/action'
import { href } from '../lib/route'
import type { JsonValue } from '../proto/serde_json/JsonValue'
import type { PhoneInput } from '../proto/PhoneInput'
import type { PhoneOp } from '../proto/PhoneOp'
import type { PhoneStatus } from '../proto/PhoneStatus'
import { Btn, IconBtn } from './controls'

const KEYS: Record<string, string> = {
  Enter: 'enter',
  Backspace: 'backspace',
  Escape: 'back',
  Delete: 'delete',
  ArrowUp: 'up',
  ArrowDown: 'down',
  ArrowLeft: 'left',
  ArrowRight: 'right',
}

const STILL_EVERY_MS = 1500

const setPhone = (phone: PhoneStatus) =>
  setState(
    produce((s) => {
      s.phone = phone
    }),
  )

const canPlay = async () =>
  typeof VideoDecoder !== 'undefined' &&
  (await VideoDecoder.isConfigSupported({ codec: 'avc1.42e01f' })
    .then((r) => !!r.supported)
    .catch(() => false))

function codecOf(config: Uint8Array) {
  for (let i = 0; i + 4 < config.length; i++) {
    if (config[i] === 0 && config[i + 1] === 0 && config[i + 2] === 1 && (config[i + 3] & 0x1f) === 7) {
      return 'avc1.' + [config[i + 4], config[i + 5], config[i + 6]].map((b) => b.toString(16).padStart(2, '0')).join('')
    }
  }
  return 'avc1.42e01f'
}

type Shot = { image: { data: string }; width: number; height: number }

function parseShot(v: JsonValue): Shot {
  if (typeof v !== 'object' || v === null || Array.isArray(v)) throw new Error("The phone didn't return a screenshot.")
  const image = v.image
  if (typeof image !== 'object' || image === null || Array.isArray(image) || typeof image.data !== 'string') {
    throw new Error("The phone didn't return a screenshot.")
  }
  if (typeof v.width !== 'number' || typeof v.height !== 'number') throw new Error("The phone didn't return a screenshot.")
  return { image: { data: image.data }, width: v.width, height: v.height }
}

export function PhonePanel() {
  let canvas!: HTMLCanvasElement
  let box!: HTMLDivElement
  const enabled = () => state.settings?.phone ?? false
  const keyless = () => providerOf(state.phone?.provider)?.connected === false
  const phone = createMemo(() => {
    const id = state.phone?.machine
    const m = id ? state.machines[id] : undefined
    return m && !['destroyed', 'destroying'].includes(m.status) ? m : undefined
  })
  const status = () => phone()?.status
  const holder = () => state.phone?.holder
  const heldByThread = () => !!holder()
  const holderThread = () => {
    const id = holder()
    return id ? state.threads[id] : undefined
  }
  const userHeld = () => state.phone?.user ?? false
  const [error, setError] = createSignal('')
  const [shown, setShown] = createSignal(false)
  const [size, setSize] = createSignal<{ w: number; h: number } | null>(null)
  const [still, setStill] = createSignal('')
  const [live, setLive] = createSignal(true)
  const { run, busy } = useAction(setError)
  let failures = 0
  let stop: (() => void) | undefined
  let decoder: VideoDecoder | undefined
  let poll: number | undefined
  let missedStill = false
  let fallback: number | undefined
  let watching = false
  let generation = 0

  const send = (input: PhoneInput) => void call({ op: 'phone_input', input }).catch((e) => setError(errorText(e)))

  const clearTimers = () => {
    clearTimeout(poll)
    poll = undefined
    clearTimeout(fallback)
    fallback = undefined
  }

  const watch = () => {
    if (watching || !hubConnected() || !enabled()) return
    watching = true
    void call({ op: 'phone_open' })
      .then((s) => setPhone(s))
      .catch((e) => {
        watching = false
        setError(errorText(e))
      })
  }

  const retry = () => {
    setError('')
    watch()
  }

  const unwatch = () => {
    if (!watching) return
    watching = false
    if (!hubConnected()) return
    void call({ op: 'phone_close' }).catch((e) => console.warn("couldn't close the phone's screen", e))
  }

  const close = () => {
    generation++
    stop?.()
    stop = undefined
    clearTimers()
    if (decoder && decoder.state !== 'closed') decoder.close()
    decoder = undefined
    setShown(false)
  }

  const fetchStill = async (gen: number) => {
    const result = parseShot(await call({ op: 'phone', action: { do: 'shot' } }))
    if (gen !== generation) return false
    setStill(`data:image/jpeg;base64,${result.image.data}`)
    setSize({ w: result.width, h: result.height })
    setShown(true)
    return true
  }

  const startStill = async (gen: number) => {
    if (gen !== generation) return
    clearTimers()
    const asked = performance.now()
    try {
      if (!(await fetchStill(gen))) return
      if (missedStill) setError('')
      missedStill = false
    } catch (e) {
      if (gen !== generation) return
      missedStill = true
      setError(errorText(e))
    }
    poll = window.setTimeout(() => void startStill(gen), Math.max(0, STILL_EVERY_MS - (performance.now() - asked)))
  }

  const open = async () => {
    close()
    const gen = generation
    setError('')
    if (!(await canPlay()) || failures > 2) {
      if (gen !== generation) return
      setLive(false)
      await startStill(gen)
      return
    }
    if (gen !== generation) return
    setLive(true)
    let config: Uint8Array | undefined
    let n = 0
    let waiting = true
    const ctx = canvas.getContext('2d')
    if (!ctx) {
      setLive(false)
      await startStill(gen)
      return
    }
    const fresh = () => {
      if (gen !== generation) return
      waiting = true
      if (decoder && decoder.state !== 'closed') decoder.close()
      decoder = new VideoDecoder({
        output: (f) => {
          if (gen !== generation) {
            f.close()
            return
          }
          if (canvas.width !== f.displayWidth || canvas.height !== f.displayHeight) {
            canvas.width = f.displayWidth
            canvas.height = f.displayHeight
          }
          ctx.drawImage(f, 0, 0)
          f.close()
          setShown(true)
        },
        error: () => {
          if (gen !== generation) return
          failures++
          if (failures > 2) {
            clearTimers()
            stop?.()
            stop = undefined
            setLive(false)
            void startStill(gen)
          } else {
            void call({ op: 'phone_open' }).catch((e) => console.warn("couldn't reopen the phone's screen", e))
          }
        },
      })
    }
    fresh()
    stop = listenPhone((m) => {
      if (gen !== generation) return
      if (m.t === 'phone_video') {
        setSize({ w: m.width, h: m.height })
        return
      }
      const data = b64bytes(m.data)
      if (m.config) {
        config = data
        fresh()
        decoder!.configure({ codec: codecOf(data), optimizeForLatency: true })
        return
      }
      if (!config || !decoder || decoder.state !== 'configured' || (waiting && !m.key)) return
      waiting = false
      let chunk = data
      if (m.key) {
        chunk = new Uint8Array(config.length + data.length)
        chunk.set(config)
        chunk.set(data, config.length)
      }
      decoder.decode(new EncodedVideoChunk({ type: m.key ? 'key' : 'delta', timestamp: n++ * 33333, data: chunk }))
    })
    fallback = window.setTimeout(() => {
      if (gen !== generation) return
      if (!shown() && live()) {
        clearTimers()
        stop?.()
        stop = undefined
        if (decoder && decoder.state !== 'closed') decoder.close()
        decoder = undefined
        setLive(false)
        void startStill(gen)
      }
    }, 6000)
    try {
      await call({ op: 'phone_open' })
    } catch (e) {
      if (gen === generation) setError(errorText(e))
    }
  }

  createEffect(
    on(
      () => [hubConnected(), enabled()] as const,
      ([up, on]) => {
        if (up && on) watch()
        else if (!up) watching = false
        else unwatch()
      },
    ),
  )
  createEffect(
    on(
      () => [status(), phone()?.id, enabled()] as const,
      ([s, , on]) => {
        if (s === 'connected' && on) void open()
        else close()
      },
    ),
  )
  onCleanup(() => {
    close()
    unwatch()
  })

  const point = (e: MouseEvent) => {
    const el = live() ? canvas : box.querySelector('img')
    if (!el) return null
    const r = el.getBoundingClientRect()
    const s = size()
    if (!s || !r.width) return null
    return {
      x: Math.round(((e.clientX - r.left) / r.width) * s.w),
      y: Math.round(((e.clientY - r.top) / r.height) * s.h),
      width: s.w,
      height: s.h,
    }
  }
  let down: { x: number; y: number } | null = null
  const onDown = (e: PointerEvent) => {
    if (heldByThread()) return
    const p = point(e)
    if (!p) return
    box.focus()
    ;(e.currentTarget as HTMLElement).setPointerCapture(e.pointerId)
    down = p
    if (live()) send({ kind: 'touch', action: 'down', ...p })
  }
  const onMove = (e: PointerEvent) => {
    if (heldByThread()) return
    const p = point(e)
    if (down && p && live()) send({ kind: 'touch', action: 'move', ...p })
  }
  const onUp = (e: PointerEvent) => {
    if (heldByThread()) return
    const p = point(e)
    if (!down || !p) return
    const from = down
    down = null
    if (live()) return send({ kind: 'touch', action: 'up', ...p })
    const moved = Math.hypot(p.x - from.x, p.y - from.y) > 12
    const action: PhoneOp = moved ? { do: 'swipe', x1: from.x, y1: from.y, x2: p.x, y2: p.y } : { do: 'tap', x: p.x, y: p.y }
    void call({ op: 'phone', action }).catch((e) => setError(errorText(e)))
  }
  const onWheel = (e: WheelEvent) => {
    if (heldByThread()) return
    const p = point(e)
    if (!p || !live()) return
    e.preventDefault()
    send({ kind: 'scroll', ...p, dx: Math.sign(e.deltaX), dy: -Math.sign(e.deltaY) })
  }
  const type = (text: string) => {
    if (live()) return send({ kind: 'text', text })
    void call({ op: 'phone', action: { do: 'text', text } }).catch((e) => setError(errorText(e)))
  }
  const onKey = (e: KeyboardEvent) => {
    const shortcut = (e.ctrlKey || e.metaKey || e.altKey) && !e.getModifierState('AltGraph')
    if (heldByThread() || shortcut) return
    const named = KEYS[e.key]
    if (!named && e.key.length !== 1) return
    e.preventDefault()
    if (named) press(named)
    else type(e.key)
  }
  const onPaste = (e: ClipboardEvent) => {
    const text = e.clipboardData?.getData('text/plain')
    if (heldByThread() || !text) return
    e.preventDefault()
    type(text)
  }
  const press = (key: string) => {
    if (heldByThread()) return
    if (live()) return send({ kind: 'key', key })
    void call({ op: 'phone', action: { do: 'key', key } }).catch((e) => setError(errorText(e)))
  }

  const takeOver = () =>
    run(async () => {
      const s = await call({ op: 'phone_take_over' })
      setPhone(s)
    })

  const wake = () =>
    run(async () => {
      setPhone(await call({ op: 'phone_open' }))
    })

  const Notice = (p: { title: string; text?: string; children?: any }) => (
    <div class="flex h-full flex-col items-center justify-center gap-3 p-8 text-center">
      <Smartphone size={28} class="text-faint" />
      <div class="text-[14px] font-medium text-balance">{p.title}</div>
      <Show when={p.text}>
        <p class="max-w-[300px] text-[13px] text-mute text-balance">{p.text}</p>
      </Show>
      {p.children}
      <Show when={error()}>
        <p class="max-w-[320px] text-[12.5px] text-bad">{error()}</p>
      </Show>
    </div>
  )

  const holderBar = () => (
    <div class="flex shrink-0 flex-wrap items-center gap-2 border-b border-line px-3 py-2 text-[12.5px]">
      <Show
        when={userHeld()}
        fallback={
          <Show when={holder()} fallback={<span class="min-w-0 flex-1 text-mute">No thread is using the phone</span>}>
            {(id) => (
              <span class="min-w-0 flex-1 truncate">
                Held by{' '}
                <a href={href({ kind: 'thread', id: id() })} class="font-medium text-ink underline underline-offset-2">
                  {holderThread()?.title ?? id()}
                </a>
              </span>
            )}
          </Show>
        }
      >
        <span class="min-w-0 flex-1 font-medium text-ink">You hold the phone</span>
      </Show>
      <Show when={userHeld() || holder()}>
        <Btn small disabled={busy()} onClick={() => void takeOver()}>
          {userHeld() ? 'Let go' : 'Take over'}
        </Btn>
      </Show>
    </div>
  )

  return (
    <Switch>
      <Match when={!hubConnected()}>
        <Notice title="The phone runs through a hub" text="Reconnect to the hub to use its Android phone." />
      </Match>
      <Match when={!enabled()}>
        <Notice
          title="The phone is off"
          text={
            keyless()
              ? `It runs on ${providerLabel(state.phone?.provider)}, which needs its key first.`
              : 'One Android phone, shared by every thread on the hub.'
          }
        >
          <Show
            when={keyless()}
            fallback={
              <Btn kind="primary" disabled={busy()} onClick={() => void run(() => updateSettings({ phone: true }))}>
                Turn it on
              </Btn>
            }
          >
            <Btn kind="primary" onClick={() => go({ kind: 'settings', page: 'accounts' })}>
              Add the key
            </Btn>
          </Show>
        </Notice>
      </Match>
      <Match when={status() === 'failed' || (state.phone?.error && status() !== 'connected')}>
        <Notice
          title="The phone didn't start"
          text={
            state.phone?.error ||
            `Check that ${providerLabel(state.phone?.provider)} is connected in Settings, under Accounts, then try again.`
          }
        >
          <Btn
            kind="primary"
            disabled={busy()}
            onClick={() =>
              void run(async () => {
                await call({ op: 'phone_open' })
                setPhone(await call({ op: 'phone_status' }))
              })
            }
          >
            Try again
          </Btn>
        </Notice>
      </Match>
      <Match when={!phone() && error()}>
        <Notice title="Couldn't open the phone" text={error()}>
          <Btn kind="primary" onClick={retry}>
            Try again
          </Btn>
        </Notice>
      </Match>
      <Match when={!phone() || status() !== 'connected'}>
        <Notice
          title={
            status() === 'offline' ? 'The phone lost its connection' : status() === 'asleep' ? 'The phone is asleep' : 'Starting the phone'
          }
          text="An Android 14 emulator in the cloud. It takes a minute or two to boot, and wakes when you open this panel or a thread starts it."
        >
          <Show when={status() === 'asleep' || status() === 'offline'}>
            <Btn kind="primary" disabled={busy()} onClick={() => void wake()}>
              Wake the phone
            </Btn>
          </Show>
        </Notice>
      </Match>
      <Match when={true}>
        <div class="flex h-full flex-col">
          {holderBar()}
          <Show when={shown() && error()}>
            <p role="alert" class="shrink-0 border-b border-line px-3 py-2 text-[12.5px] text-bad">
              {error()}
            </p>
          </Show>
          <div
            ref={box}
            role="application"
            aria-label="Phone screen, typing goes to the phone"
            tabindex={0}
            class="relative flex min-h-0 flex-1 items-center justify-center overflow-hidden bg-panel p-4 focus-visible:ring-2 focus-visible:ring-accent focus-visible:ring-inset"
            onKeyDown={onKey}
            onPaste={onPaste}
          >
            <div
              class="relative flex max-h-full max-w-full overflow-hidden rounded-2xl"
              style={{ 'aspect-ratio': size() ? `${size()!.w} / ${size()!.h}` : undefined }}
            >
              <Show
                when={live()}
                fallback={
                  <img
                    src={still()}
                    alt=""
                    draggable={false}
                    class="block h-full w-full touch-none object-contain select-none"
                    classList={{ invisible: !shown() }}
                    onPointerDown={onDown}
                    onPointerUp={onUp}
                  />
                }
              >
                <canvas
                  ref={canvas}
                  class="block h-full w-full touch-none object-contain select-none"
                  classList={{ invisible: !shown() }}
                  onPointerDown={onDown}
                  onPointerMove={onMove}
                  onPointerUp={onUp}
                  onPointerCancel={onUp}
                  onWheel={onWheel}
                  onContextMenu={(e) => e.preventDefault()}
                />
              </Show>
            </div>
            <Show when={!shown()}>
              <div class="absolute inset-0 flex items-center justify-center p-6 text-center text-[13px] text-mute">
                {error() || 'Waking the phone'}
              </div>
            </Show>
          </div>
          <div class="flex shrink-0 items-center justify-center gap-1 border-t border-line px-2 py-1.5">
            <IconBtn label="Back" disabled={heldByThread()} onClick={() => press('back')}>
              <ChevronLeft size={17} />
            </IconBtn>
            <IconBtn label="Home" disabled={heldByThread()} onClick={() => press('home')}>
              <Circle size={13} />
            </IconBtn>
            <IconBtn label="Recent apps" disabled={heldByThread()} onClick={() => press('recents')}>
              <Square size={12} />
            </IconBtn>
          </div>
        </div>
      </Match>
    </Switch>
  )
}
