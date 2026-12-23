import { Show, createEffect, createSignal, onCleanup } from 'solid-js'
import { Portal } from 'solid-js/web'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import GitBranch from 'lucide-solid/icons/git-branch'
import { escapeCloses } from '../lib/keymap'
import { poppedOut, sidebarCollapsed } from '../lib/layout'
import { projectOf } from '../lib/machines'
import { backCloses } from '../lib/nav'
import { panel } from '../lib/panel'
import { href } from '../lib/route'
import { liveStatus } from '../lib/state'
import { checkDot, type ThreadFacts } from '../lib/threadFacts'
import { AccessMark } from './AccessMark'
import { Changed, PanelToggle } from './PanelToggle'
import { StatusMark } from './status'
import { Machine, Meter, ThreadCard } from './ThreadCard'
import { ThreadUsage } from './ThreadUsage'

const CARD = 336
const NARROW = 480
const EDGE = 8
const INSET = 13

const press = 'flex h-[26px] items-center rounded-md px-1.5 hover:bg-ink/5 hover:text-ink'

export function ThreadHeader(props: { facts: ThreadFacts; onFind: () => void; onError: (message: string) => void }) {
  const f = () => props.facts
  const thread = () => f().thread()!
  const alone = () => poppedOut() || sidebarCollapsed()
  const away = () => !f().awake() && f().machine()
  return (
    <header
      data-ui="header"
      class="flex h-8 shrink-0 items-center border-b border-line pl-4 text-[12.5px] whitespace-nowrap text-mute max-md:h-11"
      classList={{ 'max-md:pl-0': !poppedOut(), 'pr-2 max-md:pr-0': !panel(), 'pr-3': !!panel() }}
    >
      <Show when={!poppedOut()}>
        <a
          href={href({ kind: 'home' })}
          aria-label="Back to threads"
          class="flex size-11 shrink-0 items-center justify-center hover:text-ink md:hidden"
        >
          <ArrowLeft size={18} />
        </a>
      </Show>
      <div class="@container/bar flex h-full min-w-0 flex-1 items-center">
        <span
          class="mr-[5px] -ml-[3px] flex shrink-0"
          role={f().word() ? 'img' : undefined}
          aria-label={f().word() || undefined}
          title={f().word() || undefined}
        >
          <StatusMark status={liveStatus(thread())} />
        </span>
        <Show when={alone()}>
          <div class="mr-2.5 flex shrink-0 items-center gap-2.5 @max-[290px]/bar:hidden" classList={{ 'max-md:hidden': !poppedOut() }}>
            <Show when={projectOf(thread().id)}>
              {(p) => (
                <a
                  href={href({ kind: 'project', id: p().id })}
                  title={`Project ${p().name}`}
                  class={`${press} -mx-1.5 max-w-[min(11rem,24cqw)]`}
                  classList={{ '@max-[400px]/bar:hidden': !!away() }}
                >
                  <span class="truncate">{p().name}</span>
                </a>
              )}
            </Show>
            <Show when={away()}>
              <Machine facts={f()} />
            </Show>
            <span class="text-faint" aria-hidden="true">
              /
            </span>
          </div>
        </Show>
        <div class="@container/facts flex h-full min-w-0 flex-1 items-center">
          <Title facts={f()} onFind={props.onFind} onError={props.onError} />
          <AccessMark thread={thread().id} class={`${press} num ml-2 shrink-0 gap-1 max-md:h-11 max-md:min-w-11 max-md:justify-center`} />
          <div class="num ml-1 flex shrink-0 items-center" classList={{ 'max-md:hidden': !poppedOut() }}>
            <Show when={f().branch()}>
              {(b) => (
                <span
                  tabindex="0"
                  role="img"
                  aria-label={`Branch ${b()}`}
                  title={`Branch ${b()}`}
                  class="ml-3.5 flex items-center gap-1.5 rounded-sm font-mono text-[12px] @max-[610px]/facts:hidden"
                >
                  <GitBranch size={13} class="shrink-0 opacity-75" />
                  <span class="max-w-36 truncate">{b()}</span>
                </span>
              )}
            </Show>
            <Show when={f().pr()}>
              {(p) => (
                <a
                  href={p().url}
                  target="_blank"
                  rel="noopener noreferrer"
                  aria-label={p().title}
                  title={p().title}
                  class={`${press} ml-2 gap-1.5 @max-[420px]/facts:hidden`}
                >
                  #{p().number}
                  <span class={`size-[7px] shrink-0 rounded-full ${checkDot[p().tone]}`} />
                </a>
              )}
            </Show>
            <Show when={f().context()}>
              {(c) => (
                <span
                  tabindex="0"
                  role="img"
                  aria-label={c().hint}
                  title={c().hint}
                  class="ml-3 flex items-center gap-1.5 rounded-sm @max-[350px]/facts:hidden"
                >
                  <span class="text-ink">{c().used}</span>
                  <Show when={c().full}>{(full) => <Meter full={full()} class="w-[52px] @max-[680px]/facts:hidden" />}</Show>
                  <Show when={c().window}>
                    <span class="text-faint @min-[680px]/facts:hidden">/</span>
                    <span>{c().window}</span>
                  </Show>
                </span>
              )}
            </Show>
            <ThreadUsage thread={thread().id} class={`${press} ml-3 text-ink @max-[270px]/facts:hidden`}>
              {(cost) => cost()}
            </ThreadUsage>
          </div>
        </div>
      </div>
      <Show when={!panel()}>
        <div class="ml-1.5 flex shrink-0">
          <PanelToggle>
            <Changed thread={thread().id} />
          </PanelToggle>
        </div>
      </Show>
    </header>
  )
}

function Title(props: { facts: ThreadFacts; onFind: () => void; onError: (message: string) => void }) {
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
  escapeCloses(open, close)
  backCloses(open, close)
  const place = () => {
    const bar = title.closest('header')!.getBoundingClientRect()
    const width = bar.width < NARROW ? bar.width - EDGE * 2 : CARD
    const left = Math.min(title.getBoundingClientRect().left - INSET, bar.right - EDGE - width)
    setAt({ left: Math.max(bar.left + EDGE, left), top: bar.bottom + 6, width })
  }
  const show = () => {
    place()
    setOpen(true)
  }
  createEffect(() => {
    if (!open()) return
    const moves = new ResizeObserver(place)
    moves.observe(title.closest('header')!)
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
            <ThreadCard facts={props.facts} onFind={props.onFind} onError={props.onError} onLeave={close} />
          </div>
        </Portal>
      </Show>
    </>
  )
}
