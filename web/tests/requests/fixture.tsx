import '../../src/index.css'
import { Show, createSignal } from 'solid-js'
import { render } from 'solid-js/web'
import { RequestCard, RequestsOutOfView } from '../../src/ui/Requests'
import { AccessMark } from '../../src/ui/AccessMark'
import { ContextMenuHost, Menu, contextMenu } from '../../src/ui/menus'
import { setState } from '../../src/lib/state'
import type { RequestView } from '../../src/lib/timeline'
import type { AccessAsk } from '../../src/proto/AccessAsk'
import type { JsonValue } from '../../src/proto/serde_json/JsonValue'
import type { RequestResponse } from '../../src/proto/RequestResponse'

const COMMAND: RequestView = {
  id: 'r1',
  request: { type: 'tool_approval', tool: 'Bash', input: { command: 'rm -rf build' }, for_session: false },
}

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

const QUESTIONS: RequestView = {
  id: 'q1',
  request: {
    type: 'question',
    questions: [
      { question: 'Which layout?', options: [{ label: 'Tabs' }], multi_select: false },
      { question: 'Which checks?', options: [{ label: 'Lint' }, { label: 'Build' }], multi_select: true },
    ],
  },
}

const hub = (id: string, action: string, input: JsonValue): RequestView => ({ id, request: { type: 'hub_action', action, input } })

const ONE_BY_ONE: Record<string, RequestView> = {
  command: { id: 'r1', request: { type: 'tool_approval', tool: 'Bash', input: { command: 'rm -rf build' }, for_session: true } },
  plan: { id: 'p1', request: { type: 'plan_approval', plan: 'Sort the shelves, then label them.' } },
  merge: hub('m1', 'github.pr.merge', { repo: 'acme/shop', number: 12, title: 'Sort the shelves', head: 'sort', base: 'main' }),
  secret: hub('s1', 'secret.request', { name: 'SHOP_KEY', why: 'To deploy the shop' }),
  sign: hub('g1', 'agent.sign_in', { agent: 'Antigravity', url: 'https://sign.test/in' }),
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
    answered: (response: RequestResponse) => void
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

function One(props: { r: RequestView }) {
  const [response, setResponse] = createSignal<RequestResponse>()
  window.answered = setResponse
  return <RequestCard thread="t1" r={{ ...props.r, response: response() }} />
}

const one = ONE_BY_ONE[new URLSearchParams(location.search).get('one') ?? '']

const asks = new URLSearchParams(location.search).has('access')

const long = new URLSearchParams(location.search).has('long')

const questions = new URLSearchParams(location.search).has('questions')

render(
  () => (
    <Show when={!long} fallback={<Long />}>
      <Show when={asks} fallback={one ? <One r={one} /> : questions ? <RequestCard thread="t1" r={QUESTIONS} /> : <Fixture />}>
        <Access />
      </Show>
    </Show>
  ),
  document.getElementById('root')!,
)
