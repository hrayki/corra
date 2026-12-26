import { For, Show } from 'solid-js'
import ChevronRight from 'lucide-solid/icons/chevron-right'
import GitBranch from '~glyph/git-branch'
import GitFork from '~glyph/git-fork'
import Check from 'lucide-solid/icons/check'
import Pencil from '~glyph/pencil-simple'
import Pin from '~glyph/push-pin'
import PinOff from '~glyph/push-pin-slash'
import RotateCcw from '~glyph/arrow-counter-clockwise'
import Search from '~glyph/magnifying-glass'
import MoveTo from '~glyph/arrow-square-right'
import Trash from '~glyph/trash'
import { paired, providerLabel } from '../lib/catalog'
import { clock } from '../lib/format'
import { machineLook, threadPlace } from '../lib/machines'
import { go, route } from '../lib/nav'
import { setPanel } from '../lib/panel'
import { href } from '../lib/route'
import { harnessOf, liveStatus } from '../lib/state'
import { statusTone, toneText } from '../lib/status'
import { checkDot, type ThreadFacts } from '../lib/threadFacts'
import { threadActs } from './actions'
import { ProviderIcon } from './icons'
import { PopOut } from './PanelToggle'
import { totals } from '../lib/changes'
import { ThreadUsage } from './ThreadUsage'

const row = 'flex h-8 max-md:h-11 w-full min-w-0 items-center gap-2 rounded-lg px-2.5 text-left'
const link = `${row} hover:bg-ink/[0.04]`

function Name(props: { children: string }) {
  return <span class="w-[78px] shrink-0 text-mute">{props.children}</span>
}

const chevron = () => <ChevronRight size={14} class="ml-auto shrink-0 text-faint" />

function Changed(props: { thread: string }) {
  const t = () => totals(props.thread)
  return (
    <Show when={t().files > 0}>
      <span class="num font-mono text-[12px] whitespace-nowrap">
        <span class="text-ok">+{t().added}</span> <span class="text-bad">−{t().removed}</span>
      </span>
    </Show>
  )
}

export function Machine(props: { facts: ThreadFacts }) {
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

export function Meter(props: { full: number; class: string }) {
  return (
    <span class={`h-1 overflow-hidden rounded-full bg-ink/10 ${props.class}`}>
      <span
        class={`block h-full rounded-full ${props.full >= 0.8 ? 'bg-warn' : 'bg-mute'}`}
        style={{ width: `${Math.min(100, props.full * 100)}%` }}
      />
    </span>
  )
}

export function ThreadCard(props: {
  facts: ThreadFacts
  onFind?: () => void
  onError: (message: string) => void
  onLeave: () => void
  onAct?: () => void
}) {
  const f = () => props.facts
  const thread = () => f().thread()!
  const acts = () => threadActs(thread(), props.onError)
  const leaving = (act: () => void) => () => {
    props.onLeave()
    act()
  }
  const showChanges = () => {
    const at = route()
    if (at.kind !== 'thread' || at.id !== thread().id) go({ kind: 'thread', id: thread().id })
    setPanel({ kind: 'diff' })
  }
  const buttons = () => {
    const a = acts()
    return [
      ...(props.onFind ? [{ label: 'Find', icon: Search, act: { label: 'Find in thread', onSelect: leaving(props.onFind) } }] : []),
      { label: 'Rename', icon: Pencil, act: { ...a.rename, onSelect: leaving(a.rename.onSelect) } },
      { label: a.pin.label, icon: thread().pinned_at ? PinOff : Pin, act: a.pin },
      { label: a.settle.label, icon: thread().settled_at ? RotateCcw : Check, act: a.settle },
      ...(a.fork ? [{ label: 'Fork', icon: GitFork, act: a.fork }] : []),
      ...(a.move ? [{ label: 'Move', icon: MoveTo, act: { ...a.move, onSelect: leaving(a.move.onSelect) } }] : []),
      { label: 'Trash', icon: Trash, act: a.trash },
    ]
  }
  return (
    <section
      data-ui="thread-card"
      role="dialog"
      aria-label="Thread details"
      class="min-h-0 overflow-y-auto rounded-xl border border-line p-1.5 text-[13px] shadow-[var(--shadow)]"
    >
      <div class="flex items-start gap-2 pt-1 pb-1.5 pl-2.5">
        <div class="min-w-0 flex-1 pr-2.5">
          <h2 class="text-[14px] leading-5 font-semibold wrap-anywhere">{thread().title}</h2>
          <Show when={f().word()} fallback={<span class="text-mute">{harnessOf(thread().agent).name}</span>}>
            <span class={statusTone[liveStatus(thread())]}>{f().word()}</span>
          </Show>
        </div>
        <PopOut thread={thread().id} />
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
        <button data-ui="button" type="button" class={link} onClick={leaving(showChanges)}>
          <Name>Changes</Name>
          <Changed thread={thread().id} />
          {chevron()}
        </button>
      </Show>
      <Show when={f().context()}>
        {(c) => (
          <div class={row} title={c().hint}>
            <Name>Context</Name>
            <span class="num shrink-0">{c().used}</span>
            <Show when={c().full}>{(full) => <Meter full={full()} class="min-w-4 flex-1" />}</Show>
            <Show when={c().window}>
              <span class="num shrink-0 text-mute">{c().window}</span>
            </Show>
          </div>
        )}
      </Show>
      <ThreadUsage thread={thread().id} class={link}>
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
              onClick={() => {
                b.act.onSelect()
                props.onAct?.()
              }}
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
