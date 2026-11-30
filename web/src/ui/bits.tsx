import { For, Show, createEffect, createSignal, createUniqueId, onCleanup, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import type { ThreadStatus } from '../proto/ThreadStatus'
import type { InputPart } from '../proto/InputPart'
import type { AgentKind } from '../proto/AgentKind'

const CLAUDE_MARK =
  'm4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z'

const ARCH =
  'M89.7 93.7c4.67 3.5 11.67 1.17 5.25-5.25C75.7 69.78 79.78 18.45 55.87 18.45S36.03 69.78 16.78 88.45c-7 7 .59 8.75 5.25 5.25C40.12 81.45 38.95 59.86 55.87 59.86S71.62 81.45 89.7 93.7Z'

export function AgentIcon(props: { agent: AgentKind; size?: number; class?: string; title?: string }) {
  const s = () => props.size ?? 15
  const id = createUniqueId()
  return (
    <span
      class={`inline-flex shrink-0 items-center justify-center ${props.class ?? ''}`}
      title={props.title}
      aria-hidden={props.title ? undefined : 'true'}
    >
      <Show
        when={props.agent === 'claude'}
        fallback={
          <svg width={s()} height={s()} viewBox="12 12 88 88" aria-hidden="true">
            <defs>
              <linearGradient id={`${id}-hue`} x1="0" y1="0" x2="1" y2="0">
                <stop offset="0.15" stop-color="#00B95C" />
                <stop offset="0.42" stop-color="#FBBC04" />
                <stop offset="0.72" stop-color="#FC413D" />
              </linearGradient>
              <linearGradient id={`${id}-fade`} x1="0" y1="0" x2="0" y2="1">
                <stop offset="0.12" stop-color="#fff" />
                <stop offset="0.62" stop-color="#fff" stop-opacity="0" />
              </linearGradient>
              <mask id={`${id}-top`} maskUnits="userSpaceOnUse" x="12" y="12" width="88" height="88">
                <rect x="12" y="18" width="88" height="80" fill={`url(#${id}-fade)`} />
              </mask>
            </defs>
            <path d={ARCH} fill="#3186FF" />
            <path d={ARCH} fill={`url(#${id}-hue)`} mask={`url(#${id}-top)`} />
          </svg>
        }
      >
        <svg width={s()} height={s()} viewBox="0 0 24 24" aria-hidden="true">
          <path d={CLAUDE_MARK} fill="#D97757" />
        </svg>
      </Show>
    </span>
  )
}

export function StatusMark(props: { status: ThreadStatus | 'done'; class?: string }) {
  return (
    <span class={`relative inline-flex size-3.5 shrink-0 items-center justify-center ${props.class ?? ''}`} aria-hidden="true">
      <Show when={props.status === 'running' || props.status === 'starting'}>
        <span class="size-2 rounded-full bg-accent pulse" />
      </Show>
      <Show when={props.status === 'waiting'}>
        <span class="size-2 rounded-full bg-warn" />
      </Show>
      <Show when={props.status === 'error'}>
        <span class="size-2 rounded-full bg-bad" />
      </Show>
      <Show when={props.status === 'done'}>
        <span class="size-2 rounded-full bg-done" />
      </Show>
      <Show when={props.status === 'idle'}>
        <span class="size-1.5 rounded-full bg-faint/60" />
      </Show>
    </span>
  )
}

export const statusTone: Record<ThreadStatus | 'done', string> = {
  waiting: 'text-warn',
  error: 'text-bad',
  running: 'text-accent',
  starting: 'text-accent',
  done: 'text-done',
  idle: '',
}

export const statusWord: Record<ThreadStatus | 'done', string> = {
  idle: '',
  done: 'Done',
  starting: 'Starting',
  running: 'Working',
  waiting: 'Needs you',
  error: 'Failed',
}

type BtnProps = {
  kind?: 'primary' | 'plain' | 'ghost' | 'danger'
  type?: 'button' | 'submit'
  small?: boolean
  disabled?: boolean
  title?: string
  class?: string
  onClick?: (e: MouseEvent) => void
  children: JSX.Element
}

export function Btn(props: BtnProps) {
  const kind = () => props.kind ?? 'plain'
  return (
    <button
      type={props.type ?? 'button'}
      title={props.title}
      disabled={props.disabled}
      onClick={props.onClick}
      class={`inline-flex shrink-0 items-center justify-center gap-1.5 rounded-lg font-medium whitespace-nowrap transition-colors duration-100 disabled:opacity-40 ${
        props.small ? 'h-7 px-2.5 text-[12.5px]' : 'h-8 px-3 text-[13px]'
      } ${props.class ?? ''}`}
      classList={{
        'bg-ink text-bg hover:opacity-90': kind() === 'primary',
        'border border-line bg-raised hover:border-faint': kind() === 'plain',
        'text-mute hover:bg-ink/5 hover:text-ink': kind() === 'ghost',
        'border border-bad/40 text-bad hover:bg-bad/10': kind() === 'danger',
      }}
    >
      {props.children}
    </button>
  )
}

export function IconBtn(props: {
  label: string
  active?: boolean
  disabled?: boolean
  onClick?: (e: MouseEvent) => void
  class?: string
  children: JSX.Element
}) {
  return (
    <button
      type="button"
      aria-label={props.label}
      title={props.label}
      disabled={props.disabled}
      onClick={props.onClick}
      class={`inline-flex size-8 shrink-0 items-center justify-center rounded-lg text-mute transition-colors duration-100 hover:bg-ink/5 hover:text-ink disabled:pointer-events-none disabled:opacity-40 ${props.class ?? ''}`}
      classList={{ 'bg-ink/5 text-ink': props.active }}
    >
      {props.children}
    </button>
  )
}

export type MenuItem =
  | { label: string; hint?: string; detail?: string; danger?: boolean; checked?: boolean; disabled?: boolean; onSelect: () => void }
  | 'sep'
  | 'col'
  | { heading: string }

export function Menu(props: {
  items: MenuItem[]
  align?: 'start' | 'end'
  side?: 'top' | 'bottom'
  label: string
  class?: string
  children: JSX.Element
}) {
  const [open, setOpen] = createSignal(false)
  const [pos, setPos] = createSignal<{ x: number; y: number; w: number; h: number }>({ x: 0, y: 0, w: 0, h: 0 })
  let btn!: HTMLButtonElement
  const close = () => setOpen(false)
  const columns = () => {
    const out: Exclude<MenuItem, 'col'>[][] = [[]]
    for (const it of props.items) {
      if (it === 'col') out.push([])
      else out[out.length - 1].push(it)
    }
    return out
  }
  const onKey = (e: KeyboardEvent) => e.key === 'Escape' && close()
  const toggle = () => {
    if (open()) return close()
    const r = btn.getBoundingClientRect()
    setPos({ x: r.left, y: r.top, w: r.width, h: r.height })
    setOpen(true)
    document.addEventListener('keydown', onKey)
  }
  onCleanup(() => document.removeEventListener('keydown', onKey))
  const style = (): JSX.CSSProperties => {
    const p = pos()
    const s: JSX.CSSProperties = { position: 'fixed' }
    const above = p.y - 12
    const below = window.innerHeight - p.y - p.h - 12
    const want = props.side ?? 'bottom'
    const room = want === 'top' ? above : below
    const other = want === 'top' ? below : above
    const side = room < 320 && other > room ? (want === 'top' ? 'bottom' : 'top') : want
    if (side === 'bottom') s.top = `${p.y + p.h + 4}px`
    else s.bottom = `${window.innerHeight - p.y + 4}px`
    s['max-height'] = `${Math.max(120, Math.min(window.innerHeight * 0.7, side === 'top' ? above : below))}px`
    if ((props.align ?? 'start') === 'start') {
      const left = Math.min(p.x, window.innerWidth - 240)
      s.left = `${left}px`
      s['max-width'] = `${window.innerWidth - left - 8}px`
    } else {
      const right = Math.max(8, window.innerWidth - p.x - p.w)
      s.right = `${right}px`
      s['max-width'] = `${window.innerWidth - right - 8}px`
    }
    return s
  }
  return (
    <>
      <button
        ref={btn}
        type="button"
        aria-label={props.label}
        title={props.label}
        aria-haspopup="menu"
        aria-expanded={open()}
        class={props.class}
        onClick={toggle}
      >
        {props.children}
      </button>
      <Show when={open()}>
        <Portal>
          <div class="fixed inset-0 z-40" onClick={close} />
          <div
            role="menu"
            style={style()}
            class="z-50 flex min-w-44 flex-col rounded-xl border border-line bg-raised p-1 text-[13px]"
            classList={{ 'shadow-[var(--shadow)]': true }}
          >
            <div class="flex min-h-0 gap-1">
              {columns().map((items, i) => (
                <div
                  class="min-w-28 flex-auto overflow-y-auto overscroll-contain sm:min-w-36"
                  classList={{ 'border-l border-line pl-1': i > 0 }}
                >
                  {items.map((it) =>
                    it === 'sep' ? (
                      <div class="my-1 h-px bg-line" />
                    ) : 'heading' in it ? (
                      <div class="px-2.5 pt-1.5 pb-1 text-[11px] font-medium text-faint">{it.heading}</div>
                    ) : (
                      <button
                        role="menuitem"
                        disabled={it.disabled}
                        class="flex w-full items-center gap-3 rounded-lg px-2.5 py-1.5 text-left hover:bg-ink/5 disabled:opacity-40"
                        classList={{ 'text-bad': it.danger }}
                        onClick={() => {
                          close()
                          it.onSelect()
                        }}
                      >
                        <span class={it.hint ? 'shrink-0' : 'min-w-0 flex-1 truncate'}>
                          {it.label}
                          <Show when={it.detail}>
                            <span class="mt-0.5 mb-px block max-w-64 text-[11.5px] leading-snug whitespace-normal text-faint">
                              {it.detail}
                            </span>
                          </Show>
                        </span>
                        <Show when={it.hint}>
                          <span class="min-w-0 flex-1 truncate text-right text-[11.5px] text-faint">{it.hint}</span>
                        </Show>
                        <Show when={it.checked}>
                          <span class="text-accent">✓</span>
                        </Show>
                      </button>
                    ),
                  )}
                </div>
              ))}
            </div>
          </div>
        </Portal>
      </Show>
    </>
  )
}

export function Field(props: { label: string; hint?: string; children: JSX.Element }) {
  return (
    <label class="block">
      <div class="mb-1 text-[12.5px] font-medium">{props.label}</div>
      {props.children}
      <Show when={props.hint}>
        <div class="mt-1 text-[12px] text-mute">{props.hint}</div>
      </Show>
    </label>
  )
}

export const inputClass = 'h-8 min-w-0 rounded-lg border border-line bg-raised px-2.5 text-[13px] placeholder:text-faint focus:border-faint'

const [viewing, setViewing] = createSignal<string | null>(null)

export function Picture(props: { src: string; class?: string }) {
  return (
    <img
      class={`cursor-zoom-in ${props.class ?? ''}`}
      src={props.src}
      role="button"
      tabindex="0"
      aria-label="View image"
      onClick={() => setViewing(props.src)}
      onKeyDown={(e) => e.key === 'Enter' && setViewing(props.src)}
    />
  )
}

export function Thumbs(props: { parts: InputPart[]; class?: string }) {
  const images = () => props.parts.filter((p) => p.type === 'image')
  return (
    <Show when={images().length}>
      <div class={`flex max-w-[85%] flex-wrap justify-end gap-2 ${props.class ?? ''}`}>
        <For each={images()}>
          {(p) => <Picture class="size-14 rounded-lg border border-line object-cover" src={`data:${p.media_type};base64,${p.data}`} />}
        </For>
      </div>
    </Show>
  )
}

export function PictureViewer() {
  const close = () => setViewing(null)
  createEffect(() => {
    if (!viewing()) return
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && close()
    window.addEventListener('keydown', onKey)
    onCleanup(() => window.removeEventListener('keydown', onKey))
  })
  return (
    <Show when={viewing()}>
      <Portal>
        <div
          class="fixed inset-0 z-50 flex cursor-zoom-out items-center justify-center bg-black/80 p-4 sm:p-10"
          role="dialog"
          aria-label="Image"
          onClick={close}
        >
          <img class="max-h-full max-w-full rounded-lg object-contain shadow-2xl" src={viewing()!} />
          <button
            aria-label="Close"
            class="absolute top-4 right-4 flex size-9 items-center justify-center rounded-full bg-white/10 text-[18px] leading-none text-white hover:bg-white/20"
            onClick={close}
          >
            ×
          </button>
        </div>
      </Portal>
    </Show>
  )
}

const [ctx, setCtx] = createSignal<{ x: number; y: number; items: MenuItem[] } | null>(null)

export function openContextMenu(e: MouseEvent, items: MenuItem[]) {
  e.preventDefault()
  setCtx({ x: e.clientX, y: e.clientY, items })
}

export function ContextMenuHost() {
  const close = () => setCtx(null)
  createEffect(() => {
    if (!ctx()) return
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && close()
    window.addEventListener('keydown', onKey)
    window.addEventListener('resize', close)
    window.addEventListener('scroll', close, true)
    onCleanup(() => {
      window.removeEventListener('keydown', onKey)
      window.removeEventListener('resize', close)
      window.removeEventListener('scroll', close, true)
    })
  })
  return (
    <Show when={ctx()}>
      {(c) => (
        <Portal>
          <div class="fixed inset-0 z-50" onPointerDown={close} onContextMenu={(e) => (e.preventDefault(), close())}>
            <div
              role="menu"
              class="absolute min-w-48 rounded-xl border border-line bg-raised p-1 shadow-[var(--shadow)]"
              style={{
                left: `${Math.min(c().x, window.innerWidth - 216)}px`,
                top: `${Math.min(c().y, window.innerHeight - 16 - c().items.length * 34)}px`,
              }}
              onPointerDown={(e) => e.stopPropagation()}
            >
              <For each={c().items}>
                {(it) =>
                  it === 'sep' || it === 'col' ? (
                    <div class="my-1 h-px bg-line" />
                  ) : 'heading' in it ? (
                    <div class="px-2.5 py-1 text-[11.5px] text-faint">{it.heading}</div>
                  ) : (
                    <button
                      role="menuitem"
                      disabled={it.disabled}
                      class="flex w-full items-center rounded-lg px-2.5 py-1.5 text-left text-[13px] hover:bg-ink/5 disabled:opacity-40 max-md:py-2.5"
                      classList={{ 'text-bad': !!it.danger }}
                      onClick={() => {
                        close()
                        it.onSelect()
                      }}
                    >
                      {it.label}
                    </button>
                  )
                }
              </For>
            </div>
          </div>
        </Portal>
      )}
    </Show>
  )
}
