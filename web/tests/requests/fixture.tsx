import '../../src/index.css'
import { Show, createSignal } from 'solid-js'
import { render } from 'solid-js/web'
import { AllAgents } from '../../src/ui/AllAgents'
import { RequestCard, RequestsOutOfView } from '../../src/ui/Requests'
import { AccessMark } from '../../src/ui/AccessMark'
import { ContextMenuHost, Menu, contextMenu } from '../../src/ui/menus'
import { setState } from '../../src/lib/state'
import { buildView, type RequestView } from '../../src/lib/timeline'
import type { Thread } from '../../src/proto/Thread'
import type { AccessAsk } from '../../src/proto/AccessAsk'

const COMMAND: RequestView = { id: 'r1', request: { type: 'tool_approval', tool: 'Bash', input: { command: 'rm -rf build' } } }

const ASK: AccessAsk = {
  project: 'acme-shop',
  things: [{ kind: 'env', key: 'k1', label: 'Cloud token', var: 'CLOUD_API_TOKEN' }],
  why: 'Deploy the shop to staging',
  hours: 2,
  always: true,
}

const LONG: AccessAsk = {
  ...ASK,
  things: ['Production key', 'Cloud token', 'Billing token', 'Mail password', 'Search key'].map((label, i) => ({
    kind: 'env',
    key: `k${i}`,
    label,
    var: `SECRET_${i}`,
  })),
  why: 'Read what the last deploy left behind and compare it with the notes of the release before that. '.repeat(3).trim(),
  hours: 24,
}

const access = (id: string): RequestView => ({ id, request: { type: 'hub_action', action: 'access.request', input: structuredClone(ASK) } })

function Fixture() {
  return (
    <main>
      <a href="#/t/1">Thread 1</a>
      <Menu label="Thread actions" items={[{ label: 'Rename', onSelect: () => {} }]}>
        Actions
      </Menu>
      <p {...contextMenu(() => [{ label: 'Copy', onSelect: () => {} }])}>A reply in the thread</p>
      <RequestCard thread="t1" r={COMMAND} />
      <ContextMenuHost />
    </main>
  )
}

declare global {
  interface Window {
    showAccess: () => void
    push: (px: number) => void
    flood: () => void
    told: number
  }
}

function Access() {
  const [requests, setRequests] = createSignal([COMMAND])
  const [space, setSpace] = createSignal(300)
  window.showAccess = () => setRequests([access('hub-1')])
  window.push = setSpace
  window.told = 0
  window.flood = () => {
    window.told++
    requestAnimationFrame(window.flood)
    setState('live', 't1', { access: [{ request: 'hub-9', ask: structuredClone(ASK), until: Date.now() + 3_600_000 }] })
    setRequests((r) => structuredClone(r))
  }
  return (
    <main>
      <AccessMark thread="t1" class="size-8" />
      <div data-space style={{ height: `${space()}px` }} />
      <RequestsOutOfView thread="t1" requests={requests()} />
    </main>
  )
}

function Long() {
  return (
    <div data-scroller style={{ height: '440px', 'overflow-y': 'auto' }}>
      <div style={{ height: '900px' }} />
      <RequestCard thread="t1" r={{ id: 'hub-2', request: { type: 'hub_action', action: 'access.request', input: LONG } }} />
      <div style={{ height: '20px' }} />
    </div>
  )
}

function Agents() {
  const threads = ['a', 'b'].map((id, i): Thread => ({
    id,
    project: 'p',
    title: `Thread ${id}`,
    agent: 'claude',
    cwd: '~',
    settings: {},
    status: 'waiting',
    last_seq: 1,
    last_reply_seq: 0,
    seen_seq: 0,
    created_at: i,
    updated_at: i,
    nested: false,
  }))
  const asked = (id: string) =>
    buildView(
      [
        { seq: 1, ts: 1, kind: 'turn_started', turn: 't', input: [], settings: {} },
        {
          seq: 2,
          ts: 2,
          kind: 'request',
          turn: 't',
          id: `ask-${id}`,
          request: { type: 'tool_approval', tool: 'Bash', input: { command: `deploy ${id}` } },
        },
      ],
      false,
    )
  setState({ threads: Object.fromEntries(threads.map((t) => [t.id, t])), views: { a: asked('a'), b: asked('b') } })
  return <AllAgents />
}

const agents = new URLSearchParams(location.search).has('agents')

const asks = new URLSearchParams(location.search).has('access')

const long = new URLSearchParams(location.search).has('long')

render(
  () => (
    <Show when={!long && !agents} fallback={agents ? <Agents /> : <Long />}>
      <Show when={asks} fallback={<Fixture />}>
        <Access />
      </Show>
    </Show>
  ),
  document.getElementById('root')!,
)
