import { For, Index, Show, createEffect, createSignal, on, onCleanup, untrack, type JSX } from 'solid-js'
import { Portal } from 'solid-js/web'
import { closes } from '../lib/nav'

export type MenuItem =
  | {
      label: string
      hint?: string
      detail?: string
      icon?: JSX.Element
      danger?: boolean
      checked?: boolean
      soft?: boolean
      current?: boolean
      tail?: JSX.Element
      disabled?: boolean
      onSelect: () => void
    }
  | 'sep'
  | 'col'
  | { heading: string; note?: string }

export type RailItem = { label: string; icon: JSX.Element; shown: boolean; current: boolean; onSelect: () => void }

type Box = { x: number; y: number; w: number; h: number }

const boxOf = (el: Element): Box => {
  const r = el.getBoundingClientRect()
  return { x: r.left, y: r.top, w: r.width, h: r.height }
}

const moved = (el: Element, at: Box) => {
  const r = el.getBoundingClientRect()
  return r.left !== at.x || r.top !== at.y || r.width !== at.w || r.height !== at.h
}

export function Menu(props: {
  items: MenuItem[]
  rail?: RailItem[]
  onOpen?: () => void
  align?: 'start' | 'end'
  side?: 'top' | 'bottom' | 'right'
  label: string
  title?: string
  disabled?: boolean
  class?: string
  children: JSX.Element
}) {
  const [open, setOpen] = createSignal(false)
  const [pos, setPos] = createSignal<Box>({ x: 0, y: 0, w: 0, h: 0 })
  const [first, setFirst] = createSignal<{ w: number; h: number }>()
  let btn!: HTMLButtonElement
  let menuEl: HTMLDivElement | undefined
  let focusLast = false
  const close = () => {
    const inside = menuEl?.contains(document.activeElement)
    setOpen(false)
    if (inside && btn.isConnected) btn.focus({ preventScroll: true })
  }
  closes(open, close)
  createEffect(
    on(open, (now) => {
      if (!now) return setFirst(undefined)
      untrack(() => props.onOpen?.())
      if (props.rail) queueMicrotask(() => menuEl && setFirst({ w: menuEl.offsetWidth, h: menuEl.offsetHeight }))
    }),
  )
  createEffect(() => {
    if (!open()) return
    queueMicrotask(() => {
      const list = menuEl ? [...menuEl.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)')] : []
      ;(focusLast ? list[list.length - 1] : list[0])?.focus()
    })
  })
  const onMenuKey = (e: KeyboardEvent) => {
    if (e.key === 'Tab') {
      if (open()) close()
      return
    }
    if (open() && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
      const cols = [...menuEl!.querySelectorAll('[data-col]')].filter((c) => c.querySelector('button:not(:disabled)'))
      const to = cols[cols.findIndex((c) => c.contains(document.activeElement)) + (e.key === 'ArrowLeft' ? -1 : 1)]
      const button = to?.querySelector<HTMLElement>('[data-on]:not(:disabled)') ?? to?.querySelector<HTMLElement>('button:not(:disabled)')
      if (!button) return
      e.preventDefault()
      e.stopPropagation()
      return button.focus()
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp' && e.key !== 'Home' && e.key !== 'End') return
    if (!open()) {
      if (e.key === 'Home' || e.key === 'End') return
      e.preventDefault()
      e.stopPropagation()
      focusLast = e.key === 'ArrowUp'
      setPos(boxOf(btn))
      setOpen(true)
      return
    }
    e.preventDefault()
    e.stopPropagation()
    const rail = document.activeElement?.closest('[data-col="rail"]')
    const list = [...(rail ?? menuEl!).querySelectorAll<HTMLButtonElement>(rail ? 'button' : '[role="menuitem"]:not(:disabled)')]
    if (!list.length) return
    const at = list.indexOf(document.activeElement as HTMLButtonElement)
    const next =
      e.key === 'Home'
        ? 0
        : e.key === 'End'
          ? list.length - 1
          : e.key === 'ArrowDown'
            ? (at + 1) % list.length
            : at < 0
              ? list.length - 1
              : (at - 1 + list.length) % list.length
    list[next].focus()
  }
  createEffect(() => {
    if (!open()) return
    const at = pos()
    const onScroll = () => {
      if (moved(btn, at)) close()
    }
    const onResize = () => setPos(boxOf(btn))
    window.addEventListener('resize', onResize)
    window.addEventListener('scroll', onScroll, true)
    onCleanup(() => {
      window.removeEventListener('resize', onResize)
      window.removeEventListener('scroll', onScroll, true)
    })
  })
  const columns = () => {
    const out: Exclude<MenuItem, 'col'>[][] = [[]]
    for (const it of props.items) {
      if (it === 'col') out.push([])
      else out[out.length - 1].push(it)
    }
    return out
  }
  const toggle = () => {
    if (open()) return close()
    focusLast = false
    setPos(boxOf(btn))
    setOpen(true)
  }
  const style = (): JSX.CSSProperties => {
    const p = pos()
    const s: JSX.CSSProperties = { position: 'fixed' }
    if (props.side === 'right') {
      const room = window.innerHeight - p.y - 4
      const up = room < 320 && p.y + p.h > room
      const left = p.x + p.w + 10
      s.left = `${left}px`
      s.width = `${Math.min(300, window.innerWidth - left - 8)}px`
      if (up) s.bottom = `${window.innerHeight - p.y - p.h - 4}px`
      else s.top = `${p.y - 4}px`
      s['max-height'] = `${up ? p.y + p.h - 4 : room}px`
      return s
    }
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
      const right = props.rail && window.innerWidth < 640 ? 8 : Math.max(8, window.innerWidth - p.x - p.w)
      s.right = `${right}px`
      s['max-width'] = `${window.innerWidth - right - 8}px`
    }
    return s
  }
  return (
    <>
      <button
        data-ui="button"
        ref={btn}
        type="button"
        aria-label={props.label}
        title={props.title ?? props.label}
        aria-haspopup="menu"
        aria-expanded={open()}
        disabled={props.disabled}
        class={props.class}
        onClick={toggle}
        onKeyDown={onMenuKey}
      >
        {props.children}
      </button>
      <Show when={open()}>
        <Portal>
          <div class="fixed inset-0 z-40" onClick={close} />
          <div
            ref={menuEl}
            role="menu"
            data-ui="menu"
            style={{
              ...style(),
              'min-width': first() && `min(${first()!.w}px, calc(100vw - 1rem))`,
              'min-height': first() && `${first()!.h}px`,
            }}
            onKeyDown={onMenuKey}
            class="z-50 flex min-w-44 flex-col rounded-xl border border-line p-1 text-[13px]"
            classList={{ 'shadow-[var(--shadow)]': true }}
          >
            <div class="flex min-h-0 flex-1 gap-1">
              <Show when={props.rail?.length}>
                <div data-col="rail" class="flex shrink-0 flex-col gap-0.5 overflow-y-auto border-r border-line pr-1">
                  <Index each={props.rail}>
                    {(r) => (
                      <button
                        data-ui="button"
                        type="button"
                        aria-label={r().label}
                        aria-pressed={r().shown}
                        data-on={r().shown ? '' : undefined}
                        title={r().label}
                        class="relative flex size-9 shrink-0 items-center justify-center rounded-lg text-mute hover:bg-ink/5 hover:text-ink max-md:size-11"
                        classList={{ 'bg-ink/[0.07] text-ink': r().shown }}
                        onClick={() => r().onSelect()}
                      >
                        {r().icon}
                        <Show when={r().current}>
                          <span class="absolute top-1/2 left-0 h-4 w-0.5 -translate-y-1/2 rounded-full bg-accent" />
                        </Show>
                      </button>
                    )}
                  </Index>
                </div>
              </Show>
              {columns().map((items, i) => (
                <div
                  data-col
                  class="min-w-28 overflow-y-auto overscroll-contain sm:min-w-36"
                  classList={{ 'flex-auto': i === 0, 'shrink-0 border-l border-line pl-1': i > 0 }}
                >
                  {items.map((it) =>
                    it === 'sep' ? (
                      <div class="my-1 h-px bg-line" />
                    ) : 'heading' in it ? (
                      <>
                        <div class="px-2.5 pt-1.5 pb-1 text-[11px] font-medium text-faint">{it.heading}</div>
                        <Show when={it.note}>
                          <div class="max-w-64 px-2.5 pb-1.5 text-[12px] leading-snug text-mute">{it.note}</div>
                        </Show>
                      </>
                    ) : (
                      <button
                        data-ui="button"
                        role="menuitem"
                        data-on={it.checked ? '' : undefined}
                        disabled={it.disabled}
                        class="flex w-full items-center gap-3 rounded-lg px-2.5 py-1.5 text-left hover:bg-ink/5 disabled:opacity-40 max-md:py-2.5"
                        classList={{ 'text-bad': it.danger, 'bg-ink/[0.06]': it.current }}
                        aria-current={it.current ? 'page' : undefined}
                        onClick={() => {
                          close()
                          it.onSelect()
                        }}
                      >
                        <Show when={it.icon}>
                          <span class="-mr-1 flex w-5 shrink-0 justify-center text-mute">{it.icon}</span>
                        </Show>
                        <span class={it.hint ? 'shrink-0' : 'min-w-0 flex-1 break-words'}>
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
                        <Show when={it.tail}>
                          <span class="num shrink-0 text-[12px]">{it.tail}</span>
                        </Show>
                        <Show when={it.checked}>
                          <span class={it.soft ? 'text-faint' : 'text-accent'}>✓</span>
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

const [ctx, setCtx] = createSignal<{ x: number; y: number; items: MenuItem[]; anchor: Element | null; box: Box | null } | null>(null)

const NO_LONG_PRESS =
  typeof navigator !== 'undefined' &&
  (/iP(hone|ad|od)/.test(navigator.userAgent) || (navigator.userAgent.includes('Macintosh') && navigator.maxTouchPoints > 1))
const LONG_PRESS_MS = 500

export function openMenuAt(at: { target: EventTarget | null; clientX: number; clientY: number }, items: MenuItem[]) {
  const raw = at.target instanceof Element ? at.target : null
  const anchor = raw?.closest('a,button,[tabindex]') ?? raw
  setCtx({ x: at.clientX, y: at.clientY, items, anchor, box: anchor ? boxOf(anchor) : null })
}

export function contextMenu(items: () => MenuItem[]) {
  let timer: ReturnType<typeof setTimeout> | undefined
  let held = false
  const open = (at: { target: EventTarget | null; clientX: number; clientY: number }) => openMenuAt(at, items())
  const stop = () => clearTimeout(timer)
  onCleanup(stop)
  return {
    onContextMenu: (e: MouseEvent) => {
      e.preventDefault()
      open(e)
    },
    onTouchStart: (e: TouchEvent) => {
      stop()
      held = false
      const touch = e.touches[0]
      if (!NO_LONG_PRESS || !touch || e.touches.length > 1) return
      timer = setTimeout(() => {
        held = true
        open(touch)
      }, LONG_PRESS_MS)
    },
    onTouchMove: stop,
    onTouchCancel: stop,
    onTouchEnd: (e: TouchEvent) => {
      stop()
      if (held) e.preventDefault()
    },
  }
}

export function ContextMenuHost() {
  let menuEl: HTMLDivElement | undefined
  const close = () => {
    const inside = menuEl?.contains(document.activeElement)
    const anchor = ctx()?.anchor
    setCtx(null)
    if (inside && anchor instanceof HTMLElement && anchor.isConnected) anchor.focus({ preventScroll: true })
  }
  closes(ctx, close)
  createEffect(() => {
    if (!ctx()) return
    queueMicrotask(() => menuEl?.querySelector<HTMLButtonElement>('[role="menuitem"]:not(:disabled)')?.focus())
  })
  const onMenuKey = (e: KeyboardEvent) => {
    if (e.key === 'Tab') {
      close()
      return
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp' && e.key !== 'Home' && e.key !== 'End') return
    e.preventDefault()
    e.stopPropagation()
    const list = menuEl ? [...menuEl.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)')] : []
    if (!list.length) return
    const at = list.indexOf(document.activeElement as HTMLButtonElement)
    const next =
      e.key === 'Home'
        ? 0
        : e.key === 'End'
          ? list.length - 1
          : e.key === 'ArrowDown'
            ? (at + 1) % list.length
            : at < 0
              ? list.length - 1
              : (at - 1 + list.length) % list.length
    list[next].focus()
  }
  createEffect(() => {
    const c = ctx()
    if (!c) return
    const onScroll = () => {
      if (!c.anchor || !c.anchor.isConnected || !c.box || moved(c.anchor, c.box)) close()
    }
    window.addEventListener('resize', onScroll)
    window.addEventListener('scroll', onScroll, true)
    onCleanup(() => {
      window.removeEventListener('resize', onScroll)
      window.removeEventListener('scroll', onScroll, true)
    })
  })
  return (
    <Show when={ctx()}>
      {(c) => (
        <Portal>
          <div class="fixed inset-0 z-50" onPointerDown={close} onContextMenu={(e) => (e.preventDefault(), close())}>
            <div
              ref={menuEl}
              role="menu"
              data-ui="menu"
              onKeyDown={onMenuKey}
              class="absolute min-w-48 rounded-xl border border-line p-1 shadow-[var(--shadow)]"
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
                      data-ui="button"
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
