import { For, Show, createEffect, createSignal, onCleanup, type JSX } from 'solid-js'
import ChevronRight from 'lucide-solid/icons/chevron-right'
import CircleDollarSign from 'lucide-solid/icons/circle-dollar-sign'
import FileDiff from 'lucide-solid/icons/file-diff'
import Gauge from 'lucide-solid/icons/gauge'
import GitBranch from 'lucide-solid/icons/git-branch'
import GitFork from 'lucide-solid/icons/git-fork'
import GitPullRequest from 'lucide-solid/icons/git-pull-request'
import Check from 'lucide-solid/icons/check'
import Pencil from 'lucide-solid/icons/pencil'
import Pin from 'lucide-solid/icons/pin'
import PinOff from 'lucide-solid/icons/pin-off'
import RotateCcw from 'lucide-solid/icons/rotate-ccw'
import Search from 'lucide-solid/icons/search'
import Trash from 'lucide-solid/icons/trash'
import { paired, providerLabel } from '../lib/catalog'
import { clock } from '../lib/format'
import { poppedOut, sidebarCollapsed } from '../lib/layout'
import { machineLook, threadPlace } from '../lib/machines'
import { panel, setPanel } from '../lib/panel'
import { escapeCloses } from '../lib/keymap'
import { href } from '../lib/route'
import { harnessOf, liveStatus } from '../lib/state'
import { statusTone, toneText } from '../lib/status'
import { checkDot, type ThreadFacts } from '../lib/threadFacts'
import { threadActs } from './actions'
import { AgentIcon, ProviderIcon } from './icons'
import { Changed } from './PanelToggle'
import { StatusMark } from './status'
import { ThreadCost, ThreadUsage } from './ThreadUsage'

const card = 'rounded-xl border border-line bg-raised text-[13px]'
const row = 'flex h-8 w-full min-w-0 items-center gap-2 rounded-lg px-2.5 text-left'
const link = `${row} hover:bg-ink/[0.04]`
const small = 'flex h-7 min-w-0 items-center gap-2 px-2'

function Name(props: { children: string }) {
  return <span class="w-[78px] shrink-0 text-mute">{props.children}</span>
}

const chevron = () => <ChevronRight size={14} class="ml-auto shrink-0 text-faint" />

function Machine(props: { facts: ThreadFacts }) {
  return (
    <Show when={props.facts.machine()} fallback={<span class="truncate text-mute">No machine yet</span>}>
      {(m) => (
        <span
          class="flex min-w-0 items-center gap-1.5"
          title={m().ephemeral && m().expires_at ? `${m().name} · temporary machine until ${clock(m().expires_at!)}` : m().name}
        >
          <ProviderIcon provider={m().provider} mono size={14} class="shrink-0" />
          <Show when={machineLook(m()).tone === 'ok'}>
            <span class="truncate">{m().ephemeral ? 'Temporary' : paired(m().provider) ? m().name : providerLabel(m().provider)}</span>
            <span class="text-faint">·</span>
          </Show>
          <span class={`shrink-0 ${toneText[machineLook(m()).tone]}`}>{machineLook(m()).word}</span>
        </span>
      )}
    </Show>
  )
}

function Context(props: { facts: ThreadFacts }) {
  return (
    <Show when={props.facts.context()}>
      {(c) => (
        <>
          <span class="num shrink-0">{c().used}</span>
          <Show when={c().full}>
            {(full) => (
              <span class="h-1 min-w-4 flex-1 overflow-hidden rounded-full bg-ink/10">
                <span
                  class={`block h-full rounded-full ${full() >= 0.8 ? 'bg-warn' : 'bg-mute'}`}
                  style={{ width: `${Math.min(100, full() * 100)}%` }}
                />
              </span>
            )}
          </Show>
        </>
      )}
    </Show>
  )
}

export function ThreadCard(props: {
  facts: ThreadFacts
  onFind: () => void
  onError: (message: string) => void
  onPopover?: (open: boolean) => void
  class?: string
}) {
  const f = () => props.facts
  const thread = () => f().thread()!
  const acts = () => threadActs(thread(), props.onError)
  const buttons = () => {
    const a = acts()
    return [
      { label: 'Find', icon: Search, act: { label: 'Find in thread', onSelect: props.onFind } },
      { label: 'Rename', icon: Pencil, act: a.rename },
      { label: a.pin.label, icon: thread().pinned_at ? PinOff : Pin, act: a.pin },
      { label: a.settle.label, icon: thread().settled_at ? RotateCcw : Check, act: a.settle },
      ...(a.fork ? [{ label: 'Fork', icon: GitFork, act: a.fork }] : []),
      { label: 'Trash', icon: Trash, act: a.trash },
    ]
  }
  return (
    <section aria-label="Thread details" class={`${card} p-1.5 ${props.class ?? ''}`}>
      <div class="flex min-h-7 flex-col justify-center pt-1 pb-1.5 pl-2.5" classList={{ 'pr-8': !panel(), 'pr-2.5': !!panel() }}>
        <h1 class="line-clamp-3 text-[14px] leading-5 font-semibold wrap-anywhere">{thread().title}</h1>
        <Show when={f().word()} fallback={<span class="text-mute">{harnessOf(thread().agent).name}</span>}>
          <span class={statusTone[liveStatus(thread())]}>{f().word()}</span>
        </Show>
      </div>
      <a href={href({ kind: 'project', id: thread().project })} class={link}>
        <Name>Project</Name>
        <span class="truncate" title={thread().cwd}>
          {threadPlace(thread())}
        </span>
        {chevron()}
      </a>
      <div class={row}>
        <Name>Machine</Name>
        <Machine facts={f()} />
      </div>
      <Show when={f().branch()}>
        {(b) => (
          <div class={row}>
            <Name>Branch</Name>
            <GitBranch size={13} class="shrink-0 text-faint" />
            <span class="truncate font-mono text-[12.5px]" title={b()}>
              {b()}
            </span>
          </div>
        )}
      </Show>
      <Show when={f().pr()}>
        {(p) => (
          <a href={p().url} target="_blank" rel="noopener noreferrer" title={p().title} class={link}>
            <Name>Pull request</Name>
            <span class="num shrink-0">#{p().number}</span>
            <span class={`size-1.5 shrink-0 rounded-full ${checkDot[p().tone]}`} />
            <span class="truncate">{p().checks}</span>
            {chevron()}
          </a>
        )}
      </Show>
      <Show when={f().changed().files > 0}>
        <button data-ui="button" type="button" class={link} onClick={() => setPanel({ kind: 'diff' })}>
          <Name>Changes</Name>
          <Changed facts={f()} />
          {chevron()}
        </button>
      </Show>
      <Show when={f().context()}>
        {(c) => (
          <div class={row} title={c().hint}>
            <Name>Context</Name>
            <Context facts={f()} />
            <Show when={c().window}>
              <span class="num shrink-0 text-mute">{c().window}</span>
            </Show>
          </div>
        )}
      </Show>
      <ThreadUsage thread={thread().id} class={link} onOpen={props.onPopover}>
        {(cost) => (
          <>
            <Name>Cost</Name>
            <span class="num">{cost()}</span>
            {chevron()}
          </>
        )}
      </ThreadUsage>
      <div class="mx-1 mt-1.5 flex justify-between border-t border-line pt-1.5">
        <For each={buttons()}>
          {(b) => (
            <button
              data-ui="button"
              type="button"
              aria-label={b.act.label}
              title={'hint' in b.act && b.act.hint ? `${b.act.label}, ${b.act.hint}` : b.act.label}
              disabled={'disabled' in b.act && b.act.disabled}
              class="flex min-w-0 flex-1 flex-col items-center gap-1 rounded-lg py-1.5 text-[10.5px] text-mute hover:bg-ink/5 hover:text-ink disabled:pointer-events-none disabled:opacity-40"
              onClick={() => b.act.onSelect()}
            >
              <b.icon size={15} />
              {b.label}
            </button>
          )}
        </For>
      </div>
    </section>
  )
}

const OPEN_MS = 120
const CLOSE_MS = 200

export function peek() {
  const [open, setOpen] = createSignal(false)
  let timer: ReturnType<typeof setTimeout> | undefined
  let held = false
  const later = (value: boolean, ms: number) => {
    clearTimeout(timer)
    timer = setTimeout(() => (value || !held) && setOpen(value), ms)
  }
  let root: HTMLElement | undefined
  onCleanup(() => clearTimeout(timer))
  escapeCloses(open, () => setOpen(false))
  createEffect(() => {
    if (!open()) return
    const away = (e: PointerEvent) => {
      if (!held && e.target instanceof Node && !root?.contains(e.target)) setOpen(false)
    }
    window.addEventListener('pointerdown', away, true)
    onCleanup(() => window.removeEventListener('pointerdown', away, true))
  })
  return {
    open,
    root: (el: HTMLElement) => (root = el),
    toggle: () => {
      clearTimeout(timer)
      setOpen(!open())
    },
    hold: (on: boolean) => {
      held = on
      if (!on) later(false, CLOSE_MS)
    },
    pointer: {
      onPointerEnter: (e: PointerEvent) => e.pointerType === 'mouse' && later(true, OPEN_MS),
      onPointerLeave: (e: PointerEvent) => e.pointerType === 'mouse' && later(false, CLOSE_MS),
    },
  }
}

export function SmallCard(props: { facts: ThreadFacts; onFind: () => void; onError: (message: string) => void }) {
  const f = () => props.facts
  const thread = () => f().thread()!
  const full = peek()
  const titled = () => poppedOut() || sidebarCollapsed()
  const line = (icon: JSX.Element, value: JSX.Element) => (
    <span class={small}>
      <span class="flex w-3.5 shrink-0 justify-center text-faint">{icon}</span>
      {value}
    </span>
  )
  return (
    <div ref={full.root} class="relative" {...full.pointer}>
      <h1 class="sr-only">{thread().title}</h1>
      <button
        data-ui="button"
        type="button"
        aria-label="Thread details"
        aria-expanded={full.open()}
        class={`${card} block w-full p-1 text-left text-[12.5px]`}
        onClick={() => full.toggle()}
      >
        <Show when={titled()}>
          <span class="mt-1 mr-8 mb-0.5 ml-2 line-clamp-2 text-[13px] leading-[18px] font-semibold wrap-anywhere">{thread().title}</span>
        </Show>
        <span class={small} classList={{ 'pr-6': !panel() && !titled() }}>
          <Show
            when={f().word()}
            fallback={
              <>
                <AgentIcon agent={thread().agent} size={14} />
                <span class="truncate">{harnessOf(thread().agent).name}</span>
              </>
            }
          >
            <StatusMark status={liveStatus(thread())} />
            <span class={`truncate ${statusTone[liveStatus(thread())]}`}>{f().word()}</span>
          </Show>
        </span>
        <Show when={!f().awake() && f().machine()}>
          {(m) =>
            line(
              <ProviderIcon provider={m().provider} mono size={13} />,
              <span class={`truncate ${toneText[machineLook(m()).tone]}`}>{machineLook(m()).word}</span>,
            )
          }
        </Show>
        <Show when={f().branch()}>{(b) => line(<GitBranch size={13} />, <span class="truncate font-mono text-[12px]">{b()}</span>)}</Show>
        <Show when={f().pr()}>
          {(p) =>
            line(
              <GitPullRequest size={13} />,
              <>
                <span class="num">#{p().number}</span>
                <span class={`size-1.5 shrink-0 rounded-full ${checkDot[p().tone]}`} />
              </>,
            )
          }
        </Show>
        <Show when={f().changed().files > 0}>{line(<FileDiff size={13} />, <Changed facts={f()} />)}</Show>
        <Show when={f().context()}>{line(<Gauge size={13} />, <Context facts={f()} />)}</Show>
        <ThreadCost thread={thread().id}>{(cost) => line(<CircleDollarSign size={13} />, <span class="num">{cost()}</span>)}</ThreadCost>
      </button>
      <Show when={full.open()}>
        <div class="absolute top-0 right-0 z-10 w-[264px]">
          <ThreadCard {...props} onPopover={full.hold} class="shadow-[var(--shadow)]" />
        </div>
      </Show>
    </div>
  )
}
