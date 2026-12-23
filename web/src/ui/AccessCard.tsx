import { For, Show, createSignal, onCleanup, onMount, type JSX } from 'solid-js'
import GitBranch from 'lucide-solid/icons/git-branch'
import KeyRound from 'lucide-solid/icons/key-round'
import Laptop from 'lucide-solid/icons/laptop'
import { accessState, holdsFile, hoursText, nameOf, type AccessState } from '../lib/access'
import { errorText } from '../lib/action'
import { clock } from '../lib/format'
import { threadMachine } from '../lib/machines'
import { call } from '../lib/transport'
import type { RequestView } from '../lib/timeline'
import type { AccessAsk } from '../proto/AccessAsk'
import type { AccessEnd } from '../proto/AccessEnd'
import type { AccessThing } from '../proto/AccessThing'
import type { RequestResponse } from '../proto/RequestResponse'
import { Btn } from './controls'

const ICONS = { env: KeyRound, repo: GitBranch, computer: Laptop }

const REPO_READS = 'Fetch it, and work with its issues, pull requests and workflow runs.'

function lets(things: AccessThing[]): JSX.Element {
  const [first] = things
  if (first.kind === 'env') return things.length === 1 ? 'Use its value in commands' : 'Use their values in commands'
  if (first.kind === 'computer')
    return (
      <>
        <p class="text-ink">Agents there can read every file you can, without asking, and send what they find to this thread.</p>
        <p class="mt-1">
          They start in an empty folder of their own and ask before they change anything. This thread can message, stop and read only those
          agents, and only until the access ends. They stay after that.
        </p>
      </>
    )
  return first.push
    ? `${REPO_READS} Push branches, which can run workflows with the repo's secrets. The default branch, tags and merges still ask you.`
    : `${REPO_READS} Corra's GitHub account can't push to it.`
}

const BECAUSE: Record<AccessEnd, string> = {
  time: 'Its time was up',
  user: 'You ended it',
  thread: 'The thread was settled or rewound',
  removed: 'It, or the computer the thread ran on, was removed from Corra',
  changed: 'It was changed in Corra',
  extended: 'You allowed it for longer',
  fork: 'It stays with the thread this was forked from',
  restored: "The hub's data was restored from a copy",
  refused: 'You said no to something in it',
}

function Variable(props: { name: string }) {
  return (
    <span class="inline-block max-w-full font-mono text-[12px] text-mute">
      <For each={props.name.split(/(?<=_)/)}>
        {(part) => (
          <>
            {part}
            <wbr />
          </>
        )}
      </For>
    </span>
  )
}

const idOf = (t: AccessThing) => `${t.kind} ${t.kind === 'env' ? t.key : t.kind === 'repo' ? t.repo : t.machine}`

function Name(props: { thing: AccessThing; past?: boolean }) {
  return (
    <span data-names={idOf(props.thing)} class="flex min-w-0 flex-wrap items-baseline gap-x-1.5 break-words">
      <bdi class="min-w-0 font-medium" classList={{ 'text-ink': !props.past, 'text-mute': props.past }}>
        {nameOf(props.thing)}
      </bdi>
      <Show when={props.thing.kind === 'env' && props.thing.var}>{(name) => <Variable name={name()} />}</Show>
    </span>
  )
}

export function Things(props: { things: AccessThing[]; past?: boolean }) {
  return (
    <ul class="mt-1 flex flex-wrap gap-x-4 gap-y-1">
      <For each={props.things}>
        {(t) => {
          const Icon = ICONS[t.kind]
          return (
            <li class="flex min-w-0 gap-1.5">
              <Icon size={13} class="mt-[3px] shrink-0 text-mute" />
              <Name thing={t} past={props.past} />
            </li>
          )
        }}
      </For>
    </ul>
  )
}

function grouped(things: AccessThing[]): AccessThing[][] {
  const kind = (t: AccessThing) => (t.kind === 'repo' ? `repo ${t.push}` : t.kind)
  return [...new Set(things.map(kind))].map((k) => things.filter((t) => kind(t) === k))
}

const SHORT = 3
const EDGE_PX = 12

function scrollerOf(el: Element): Element {
  for (let up = el.parentElement; up; up = up.parentElement) if (/auto|scroll/.test(getComputedStyle(up).overflowY)) return up
  return document.documentElement
}

function NamesAgain(props: { things: AccessThing[]; list: () => HTMLElement; buttons: () => HTMLElement }) {
  const [tall, setTall] = createSignal(false)
  let line: HTMLParagraphElement | undefined
  onMount(() => {
    const [list, buttons] = [props.list(), props.buttons()]
    const scroller = scrollerOf(list)
    const measure = () => {
      const own = line?.isConnected ? buttons.getBoundingClientRect().top - line.getBoundingClientRect().top : 0
      const all = buttons.getBoundingClientRect().bottom - list.getBoundingClientRect().top - own
      setTall(all + 2 * EDGE_PX > scroller.clientHeight)
    }
    const sizes = new ResizeObserver(measure)
    for (const el of [list.parentElement!, scroller]) sizes.observe(el)
    onCleanup(() => sizes.disconnect())
    measure()
  })
  const named = () => (props.things.length > SHORT ? props.things.slice(0, SHORT - 1) : props.things)
  const more = () => props.things.length - named().length
  const joint = (i: number) => (i === 0 ? '' : i === props.things.length - 1 ? ' and ' : ', ')
  return (
    <Show when={tall()}>
      <p ref={line} class="mt-4 text-[13px] break-words">
        Allow{' '}
        <For each={named()}>
          {(t, i) => (
            <>
              {joint(i())}
              <bdi data-names={idOf(t)} class="font-medium">
                {nameOf(t)}
              </bdi>
            </>
          )}
        </For>
        <Show when={more()}>
          {' and '}
          <button
            type="button"
            data-ui="button"
            data-free
            class="-mx-1 -my-3 px-1 py-3 font-medium underline decoration-ink/30 underline-offset-2 hover:decoration-ink"
            onClick={() => props.list().scrollIntoView({ block: 'center' })}
          >
            {more()} more
          </button>
        </Show>
      </p>
    </Show>
  )
}

type Answering = { ask: AccessAsk; sending: boolean; onRespond: (r: RequestResponse) => void }

export function AccessQuestion(props: Answering) {
  const [forGood, setForGood] = createSignal(false)
  let always: HTMLDivElement | undefined
  const back = () => {
    setForGood(false)
    always?.querySelector('button')?.focus()
  }
  return (
    <Show when={forGood()} fallback={<ForAWhile {...props} alwaysRef={(el) => (always = el)} onAlways={() => setForGood(true)} />}>
      <ForGood {...props} onBack={back} />
    </Show>
  )
}

function ForAWhile(props: Answering & { alwaysRef: (el: HTMLDivElement) => void; onAlways: () => void }) {
  let list!: HTMLUListElement
  let buttons!: HTMLDivElement
  return (
    <>
      <div class="text-[14px] font-medium break-words">{props.ask.project} asks for access</div>
      <ul ref={list} class="mt-2.5 space-y-2.5 rounded-xl border border-line bg-bg/70 px-3.5 py-3 text-[13px]">
        <For each={grouped(props.ask.things)}>
          {(things) => {
            const Icon = ICONS[things[0].kind]
            return (
              <li class="flex gap-2.5">
                <Icon size={14} class="mt-0.5 shrink-0 text-mute" />
                <div class="min-w-0 space-y-0.5">
                  <For each={things}>{(t) => <Name thing={t} />}</For>
                  <div class="text-[12.5px] text-mute">{lets(things)}</div>
                </div>
              </li>
            )
          }}
        </For>
      </ul>
      <figure class="mt-3 text-[13px]">
        <figcaption class="text-[12.5px] text-mute">The agent's reason, in its own words</figcaption>
        <blockquote class="mt-1 border-l-2 border-ink/15 pl-3 break-words text-ink/85">
          “<bdi>{props.ask.why}</bdi>”
        </blockquote>
      </figure>
      <NamesAgain things={props.ask.things} list={() => list} buttons={() => buttons} />
      <div ref={buttons} class="mt-4 flex flex-wrap gap-2 max-md:flex-col">
        <Btn kind="primary" class="max-md:h-11" disabled={props.sending} onClick={() => props.onRespond({ type: 'allow', always: false })}>
          Allow for {hoursText(props.ask.hours)}
        </Btn>
        <Show when={props.ask.always}>
          <div class="contents" ref={props.alwaysRef}>
            <Btn free class="max-md:h-11" disabled={props.sending} onClick={props.onAlways}>
              Always for this project
            </Btn>
          </div>
        </Show>
        <Btn free kind="ghost" class="max-md:h-11" disabled={props.sending} onClick={() => props.onRespond({ type: 'deny' })}>
          No
        </Btn>
      </div>
    </>
  )
}

function ForGood(props: Answering & { onBack: () => void }) {
  let heading!: HTMLHeadingElement
  onMount(() => heading.focus({ preventScroll: true }))
  const one = () => props.ask.things.length === 1
  return (
    <>
      <h3 ref={heading} tabindex="-1" class="text-[14px] font-medium break-words outline-none">
        Attach{' '}
        <bdi data-names={one() ? idOf(props.ask.things[0]) : undefined}>
          {one() ? nameOf(props.ask.things[0]) : `these ${props.ask.things.length}`}
        </bdi>{' '}
        to <bdi>{props.ask.project}</bdi> for good?
      </h3>
      <Show when={!one()}>
        <Things things={props.ask.things} />
      </Show>
      <p class="mt-1.5 text-[13px] text-mute">
        Every thread of {props.ask.project} can use {one() ? 'it' : 'them'} from now on, until you take {one() ? 'it' : 'them'} off on the
        project's page.
      </p>
      <div class="mt-4 flex flex-wrap gap-2 max-md:flex-col">
        <Btn kind="primary" class="max-md:h-11" disabled={props.sending} onClick={() => props.onRespond({ type: 'allow', always: true })}>
          Attach for good
        </Btn>
        <Btn free kind="ghost" class="max-md:h-11" disabled={props.sending} onClick={props.onBack}>
          Back
        </Btn>
      </div>
    </>
  )
}

function says(s: AccessState, project: string): { head: string; why?: string } {
  switch (s.is) {
    case 'waiting':
      return { head: `${project} asks for access` }
    case 'allowed':
      return { head: `Allowed until ${clock(s.until)}` }
    case 'always':
      return { head: `Always allowed for ${project}` }
    case 'refused':
      return { head: 'You said no' }
    case 'cancelled':
      return { head: 'Access request cancelled', why: s.why && BECAUSE[s.why] }
    case 'ended':
      return { head: `Access ended at ${clock(s.at)}`, why: BECAUSE[s.why] }
  }
}

function awayMachine(thread: string) {
  const m = threadMachine(thread)
  return m && m.status !== 'connected' && m.status !== 'destroyed' ? m : undefined
}

export function EndNow(props: { thread: string; request: string; ask: AccessAsk; small?: boolean; onError: (text: string) => void }) {
  const [ending, setEnding] = createSignal(false)
  const end = () => {
    setEnding(true)
    props.onError('')
    void call({ op: 'end_access', thread: props.thread, request: props.request })
      .catch((e) => props.onError(errorText(e)))
      .finally(() => setEnding(false))
  }
  return (
    <Btn small={props.small} class="max-md:h-11" disabled={ending()} onClick={end}>
      End now
    </Btn>
  )
}

export function FileStays(props: { thread: string; ask: AccessAsk; endedAt?: number }) {
  const away = () => {
    const m = holdsFile(props.ask) ? awayMachine(props.thread) : undefined
    return m && (props.endedAt === undefined || (m.last_seen ?? 0) < props.endedAt) ? m : undefined
  }
  return (
    <Show when={away()}>
      {(m) => (
        <div class="mt-1.5 text-[12.5px] text-mute">
          {props.endedAt === undefined
            ? `${m().name} is offline. End now takes effect there when it reconnects.`
            : `Its file on ${m().name} goes when that machine reconnects.`}
        </div>
      )}
    </Show>
  )
}

export function AccessAnswer(props: { thread: string; r: RequestView; ask: AccessAsk }) {
  const [error, setError] = createSignal('')
  const state = () => accessState(props.r, props.ask)
  const text = () => says(state(), props.ask.project)
  const holds = () => state().is === 'allowed' || state().is === 'always'
  const endedAt = () => {
    const s = state()
    return s.is === 'ended' ? s.at : undefined
  }
  return (
    <div
      data-safe
      data-request={props.r.id}
      class="flex flex-wrap items-center gap-x-3 gap-y-2.5 rounded-2xl border border-line px-4 py-3 text-[13px]"
      classList={{ 'bg-raised': holds() }}
    >
      <div class="min-w-0 flex-1 basis-56">
        <div class="flex flex-wrap items-baseline gap-x-2" classList={{ 'text-mute': !holds() }}>
          <span class="font-medium">{text().head}</span>
          <Show when={text().why}>{(why) => <span class="text-[12.5px] text-mute">{why()}</span>}</Show>
        </div>
        <Things things={props.ask.things} past={!holds()} />
        <Show when={state().is === 'allowed' || endedAt() !== undefined}>
          <FileStays thread={props.thread} ask={props.ask} endedAt={endedAt()} />
        </Show>
        <Show when={error()}>
          <div class="mt-1.5 text-[12.5px] text-bad">{error()}</div>
        </Show>
      </div>
      <Show when={state().is === 'allowed'}>
        <EndNow thread={props.thread} request={props.r.id} ask={props.ask} onError={setError} />
      </Show>
    </div>
  )
}
