import '../../src/index.css'
import { Match, Switch, createSignal } from 'solid-js'
import { render } from 'solid-js/web'
import { produce, reconcile } from 'solid-js/store'
import { actLikeAnApp } from '../../src/ui/desk'
import { ContextMenuHost } from '../../src/ui/menus'
import { ThreadPane } from '../../src/ui/ThreadPane'
import { takeEvents } from '../../src/lib/model'
import { setState, state } from '../../src/lib/state'
import { applyDelta, buildView } from '../../src/lib/timeline'
import type { CorraDesktopApi } from '../../src/lib/bridge'
import type { Project } from '../../src/proto/Project'
import type { StoredEvent } from '../../src/proto/StoredEvent'
import type { Thread } from '../../src/proto/Thread'

declare global {
  interface Window {
    threadFixture: {
      open(id: string): void
      addTurn(id: string, n: number): void
      sendPending(id: string, text: string): void
      startPending(id: string): void
      steerPending(id: string): void
      confirmPending(id: string, text: string): void
      askAccess(id: string, where: 'in the turn' | 'at the end'): void
      write(id: string): void
      wrote: number
    }
  }
}

let serial = 0
let pendingSerial = 0
const next = () => ({ seq: ++serial, ts: 1_700_000_000_000 + serial * 1000 })

function turnEvents(id: string, n: number): StoredEvent[] {
  const turn = `${id}-t${n}`
  return [
    {
      ...next(),
      kind: 'turn_started',
      turn,
      input: [{ type: 'text', text: `Ask ${id} ${n}` }],
      settings: {},
    },
    {
      ...next(),
      kind: 'item_completed',
      turn,
      item: {
        id: `${turn}-m`,
        type: 'agent_message',
        text: `Reply ${id} ${n}\n\n${'Context for this turn. '.repeat(10)}`,
      },
    },
    { ...next(), kind: 'turn_completed', turn, outcome: 'completed' },
  ]
}

function longTurn(id: string, messages: number): StoredEvent[] {
  const turn = `${id}-t1`
  const start: StoredEvent = { ...next(), kind: 'turn_started', turn, input: [{ type: 'text', text: 'Ask long' }], settings: {} }
  const said = Array.from({ length: messages }, (_, i): StoredEvent[] => [
    {
      ...next(),
      kind: 'item_completed',
      turn,
      item: { id: `${turn}-s${i}`, type: 'tool_call', name: 'Bash', input: { command: `step ${i}` }, status: 'completed' },
    },
    {
      ...next(),
      kind: 'item_completed',
      turn,
      item: { id: `${turn}-m${i}`, type: 'agent_message', text: `Long ${i}\n\n${'What it found. '.repeat(20)}` },
    },
  ])
  return [start, ...said.flat()]
}

const events: Record<string, StoredEvent[]> = {
  long: longTurn('long', 90),
  a: Array.from({ length: 12 }, (_, i) => turnEvents('a', i + 1)).flat(),
  b: Array.from({ length: 8 }, (_, i) => turnEvents('b', i + 1)).flat(),
}

const project: Project = {
  id: 'p',
  name: 'project',
  repos: [],
  provider: 'modal',
  size: '',
  settings: {},
  rules: '',
  script: '',
  env: [],
  allow_main: false,
  trusted: false,
  created_at: 0,
}

const makeThread = (id: string): Thread => ({
  id,
  project: 'p',
  title: `Thread ${id}`,
  agent: 'claude',
  cwd: '~',
  settings: {},
  status: 'idle',
  last_seq: 0,
  last_reply_seq: 0,
  seen_seq: 0,
  created_at: 0,
  updated_at: 0,
  nested: false,
})

function take(id: string, ...fresh: StoredEvent[]) {
  events[id].push(...fresh)
  setState(produce((s) => takeEvents(s, id, fresh)))
}

function publish(id: string) {
  const list = events[id]
  setState('views', id, reconcile(buildView(list, false), { key: 'id', merge: true }))
  setState('threads', id, 'last_seq', list.at(-1)?.seq ?? 0)
  setState('earlier', id, null)
}

setState({
  hubLoaded: true,
  conn: 'none',
  projects: { p: project },
  threads: { a: makeThread('a'), b: makeThread('b'), long: { ...makeThread('long'), status: 'running' } },
  views: {},
  earlier: {},
})
for (const id of Object.keys(events)) publish(id)

const initial = () => {
  const match = /^#\/t\/(.+)$/.exec(location.hash)
  return match && events[match[1]] ? match[1] : 'a'
}
const [open, setOpen] = createSignal(initial())

window.threadFixture = {
  open(id) {
    history.replaceState(null, '', `#/t/${id}`)
    setOpen(id)
  },
  addTurn(id, n) {
    events[id].push(...turnEvents(id, n))
    publish(id)
  },
  sendPending(id, text) {
    const pid = ++pendingSerial
    const p = { id: pid, parts: [{ type: 'text' as const, text }], queued: false, client: `sent-${pid}`, at: Date.now() }
    setState('pending', id, (l) => [...(l ?? []), p])
  },
  startPending(id) {
    const { client, parts } = state.pending[id][0]
    take(id, { ...next(), ts: Date.now(), kind: 'turn_started', turn: client, input: parts, settings: {} })
  },
  steerPending(id) {
    const turn = state.views[id].turns.at(-1)!.id
    const { client, parts } = state.pending[id][0]
    take(id, { ...next(), kind: 'item_completed', turn, item: { id: `${client}:input`, type: 'user_message', content: parts } })
  },
  confirmPending(id, text) {
    this.startPending(id)
    const turn = state.views[id].turns.at(-1)!.id
    take(
      id,
      { ...next(), kind: 'item_completed', turn, item: { id: `${turn}-m`, type: 'agent_message', text: `Reply to ${text}` } },
      { ...next(), kind: 'turn_completed', turn, outcome: 'completed' },
    )
  },
  askAccess(id, where) {
    const turn = `writing-${id}`
    take(id, { ...next(), kind: 'turn_started', turn, input: [{ type: 'text', text: 'Deploy it' }], settings: {} })
    const ask = {
      project: 'project',
      things: [{ kind: 'env' as const, key: 'k1', label: 'Cloud token', var: 'CLOUD_API_TOKEN' }],
      why: 'Deploy the shop',
      hours: 2,
      always: true,
    }
    if (where === 'at the end') setState('live', id, { access: [{ request: 'hub-1', ask }] })
    else take(id, { ...next(), kind: 'request', id: 'hub-1', turn, request: { type: 'hub_action', action: 'access.request', input: ask } })
  },
  wrote: 0,
  write(id) {
    this.wrote++
    setState(
      produce((s) => applyDelta(s.views[id], `writing-${id}`, 'words', undefined, { type: 'text', text: ' another word of the reply' })),
    )
    requestAnimationFrame(() => this.write(id))
  },
}

actLikeAnApp({ windows: { onEditMenu: () => () => {} } } as unknown as CorraDesktopApi)

function Fixture() {
  const show = (id: string) => {
    history.replaceState(null, '', `#/t/${id}`)
    setOpen(id)
  }
  return (
    <div class="flex h-[640px] flex-col" style={{ width: '760px' }}>
      <div class="flex shrink-0 gap-2 p-1">
        <button onClick={() => show('a')}>Open a</button>
        <button onClick={() => show('b')}>Open b</button>
      </div>
      <Switch>
        <Match when={open()} keyed>
          {(id) => <ThreadPane id={id} />}
        </Match>
      </Switch>
      <ContextMenuHost />
    </div>
  )
}

render(() => <Fixture />, document.getElementById('root')!)
