import { Show, createEffect, createSignal, onCleanup } from 'solid-js'
import { Portal } from 'solid-js/web'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import { closes } from '../lib/nav'
import { poppedOut, sidebarCollapsed } from '../lib/layout'
import { projectLabel, projectOf } from '../lib/machines'
import { isManager } from '../lib/managers'
import { panel } from '../lib/panel'
import { href } from '../lib/route'
import { liveStatus } from '../lib/state'
import type { ThreadFacts } from '../lib/threadFacts'
import SlidersHorizontal from '~glyph/sliders-horizontal'
import { PanelToggle } from './PanelToggle'
import { ThreadMark } from './agentmark'
import { ThreadCard } from './cards'
import { LazyPane } from './controls'
import { Machine } from './ThreadMachine'

const CARD = 336
const NARROW = 480
const EDGE = 8
const INSET = 13

type HeaderProps = { facts: ThreadFacts; onFind: () => void; onError: (message: string) => void }

const alone = () => poppedOut() || sidebarCollapsed()

function Status(props: { facts: ThreadFacts }) {
  const word = () => props.facts.word() || undefined
  return (
    <span class="mr-1.5 flex shrink-0" role={word() ? 'img' : undefined} aria-label={word()} title={word()}>
      <ThreadMark t={props.facts.thread()!} status={liveStatus(props.facts.thread()!)} size={22} />
    </span>
  )
}

export function PhoneHeader(props: HeaderProps) {
  return (
    <header
      data-ui="header"
      class="flex h-11 shrink-0 items-center border-b border-line whitespace-nowrap text-mute md:hidden"
      classList={{ 'pr-3': !!panel() }}
    >
      <a
        href={href({ kind: 'home' })}
        aria-label="Back to threads"
        class="flex size-11 shrink-0 items-center justify-center hover:text-ink"
      >
        <ArrowLeft size={18} />
      </a>
      <Status facts={props.facts} />
      <Title {...props} />
      <ManagerSettings facts={props.facts} />
      <Show when={!panel()}>
        <PanelToggle />
      </Show>
    </header>
  )
}

export function ThreadCorners(props: HeaderProps) {
  const f = () => props.facts
  const away = () => !f().awake() && f().machine()
  return (
    <header
      class="pointer-events-none absolute inset-x-0 top-0 z-10 flex h-[51px] items-center pr-3 pl-4 text-[12.5px] whitespace-nowrap text-mute"
      classList={{ 'max-md:hidden': !poppedOut() }}
    >
      <Show when={alone()} fallback={<h1 class="sr-only">{f().thread()!.title}</h1>}>
        <div class="pointer-events-auto flex max-w-[calc((100%-48rem)/2-0.25rem)] min-w-0 items-center @max-[1200px]/thread:max-w-[calc(100%-2.75rem)]">
          <Status facts={f()} />
          <Show when={!isManager(f().thread()!)}>
            <Show
              when={projectOf(f().thread()!.id)}
              fallback={<span class="max-w-[min(12rem,40%)] truncate px-0.5">{projectLabel(f().thread()!.project)}</span>}
            >
              {(p) => (
                <a
                  href={href({ kind: 'project', id: p().id })}
                  title={`Project ${p().name}`}
                  class="-mx-1 flex h-[26px] max-w-[min(9rem,40%)] shrink-0 items-center rounded-md px-1.5 hover:bg-ink/5 hover:text-ink"
                >
                  <span class="truncate">{p().name}</span>
                </a>
              )}
            </Show>
            <Show when={away()}>
              <span class="ml-2 flex shrink-0">
                <Machine facts={f()} />
              </span>
            </Show>
            <span class="mr-2.5 ml-2 shrink-0 text-faint" aria-hidden="true">
              /
            </span>
          </Show>
          <Title {...props} />
          <Show when={isManager(f().thread()!) && away()}>
            <span class="ml-2 flex shrink-0">
              <Machine facts={f()} />
            </span>
          </Show>
        </div>
      </Show>
      <div class="pointer-events-auto ml-auto flex">
        <ManagerSettings facts={f()} />
        <Show when={!panel()}>
          <PanelToggle />
        </Show>
      </div>
    </header>
  )
}

export function clearsCorners(): { fade: string; room: string } {
  if (poppedOut()) return { fade: 'fade-sides @max-[1200px]/thread:fade-top', room: '@max-[1200px]/thread:pt-13' }
  if (sidebarCollapsed()) return { fade: 'md:fade-sides md:@max-[1200px]/thread:fade-top', room: 'md:@max-[1200px]/thread:pt-13' }
  if (panel()) return { fade: '', room: '' }
  return { fade: 'md:@max-[860px]/thread:fade-top', room: 'md:@max-[860px]/thread:pt-13' }
}

function ManagerSettings(props: { facts: ThreadFacts }) {
  return (
    <Show when={isManager(props.facts.thread())}>
      <a
        href={href({ kind: 'manager', id: props.facts.thread()!.id })}
        aria-label={`${props.facts.thread()!.title}'s settings`}
        title="Settings"
        class="relative flex size-8 shrink-0 items-center justify-center rounded-lg text-mute hover:bg-ink/5 hover:text-ink max-md:size-11"
      >
        <SlidersHorizontal size={18} />
      </a>
    </Show>
  )
}

function Title(props: HeaderProps) {
  const thread = () => props.facts.thread()!
  const [open, setOpen] = createSignal(false)
  const [at, setAt] = createSignal({ left: 0, top: 0, width: 0 })
  let title!: HTMLButtonElement
  let card: HTMLDivElement | undefined
  const close = () => {
    const inside = card?.contains(document.activeElement)
    setOpen(false)
    if (inside) title.focus()
  }
  closes(open, close)
  const place = () => {
    const chat = title.closest('[data-ui="chat"]')!.getBoundingClientRect()
    const own = title.getBoundingClientRect()
    const width = chat.width < NARROW ? chat.width - EDGE * 2 : CARD
    const left = Math.min(own.left - INSET, chat.right - EDGE - width)
    setAt({ left: Math.max(chat.left + EDGE, left), top: own.bottom + 6, width })
  }
  const show = () => {
    place()
    setOpen(true)
  }
  createEffect(() => {
    if (!open()) return
    const moves = new ResizeObserver(place)
    moves.observe(title.closest('[data-ui="chat"]')!)
    window.addEventListener('resize', place)
    onCleanup(() => {
      moves.disconnect()
      window.removeEventListener('resize', place)
    })
  })
  return (
    <>
      <h1 class="flex min-w-0 flex-1">
        <button
          ref={title}
          data-ui="button"
          type="button"
          aria-haspopup="dialog"
          aria-expanded={open()}
          title={thread().title}
          class="-ml-1.5 h-[26px] min-w-0 truncate rounded-md px-1.5 font-sans text-[13px] font-semibold tracking-normal text-ink [font-size-adjust:none] hover:bg-ink/5 max-md:h-11 max-md:text-[14px]"
          classList={{ 'bg-ink/5': open() }}
          onClick={() => (open() ? close() : show())}
        >
          {thread().title}
        </button>
      </h1>
      <Show when={open()}>
        <Portal>
          <div class="fixed inset-0 z-10" onClick={close} />
          <div
            ref={(el) => {
              card = el
              queueMicrotask(() => el.focus({ preventScroll: true }))
            }}
            tabindex="-1"
            class="fixed z-10 flex flex-col"
            style={{
              left: `${at().left}px`,
              top: `${at().top}px`,
              width: `${at().width}px`,
              'max-height': `calc(100dvh - ${at().top + 12}px)`,
            }}
          >
            <LazyPane what="this card">
              <ThreadCard facts={props.facts} onFind={props.onFind} onError={props.onError} onLeave={close} />
            </LazyPane>
          </div>
        </Portal>
      </Show>
    </>
  )
}
