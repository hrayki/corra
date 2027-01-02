import '../../src/index.css'
import { Show, createSignal } from 'solid-js'
import { render } from 'solid-js/web'
import { RequestCard } from '../../src/ui/Requests'
import { ContextMenuHost, Menu, contextMenu } from '../../src/ui/menus'
import type { RequestView } from '../../src/lib/timeline'
import type { JsonValue } from '../../src/proto/serde_json/JsonValue'
import type { RequestResponse } from '../../src/proto/RequestResponse'

const COMMAND: RequestView = {
  id: 'r1',
  request: { type: 'tool_approval', tool: 'Bash', input: { command: 'rm -rf build' }, for_session: false },
}

const NEXT: RequestView = {
  id: 'r2',
  request: { type: 'tool_approval', tool: 'Bash', input: { command: 'rm -rf dist' }, for_session: true },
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
  secret: hub('s1', 'secret.request', { name: 'SHOP_KEY', why: 'To deploy the shop' }),
  sign: hub('g1', 'agent.sign_in', { agent: 'Antigravity', url: 'https://sign.test/in' }),
}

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
    showNext: () => void
    push: (px: number) => void
    answered: (response: RequestResponse) => void
  }
}

function Moving() {
  const [request, setRequest] = createSignal(COMMAND)
  const [space, setSpace] = createSignal(300)
  window.showNext = () => setRequest(NEXT)
  window.push = setSpace
  return (
    <main>
      <div data-space style={{ height: `${space()}px` }} />
      <Show when={request()} keyed>
        {(r) => <RequestCard thread="t1" r={r} />}
      </Show>
    </main>
  )
}

function One(props: { r: RequestView }) {
  const [response, setResponse] = createSignal<RequestResponse>()
  window.answered = setResponse
  return <RequestCard thread="t1" r={{ ...props.r, response: response() }} />
}

const one = ONE_BY_ONE[new URLSearchParams(location.search).get('one') ?? '']

const moving = new URLSearchParams(location.search).has('moving')

const questions = new URLSearchParams(location.search).has('questions')

render(
  () => (
    <Show when={moving} fallback={one ? <One r={one} /> : questions ? <RequestCard thread="t1" r={QUESTIONS} /> : <Fixture />}>
      <Moving />
    </Show>
  ),
  document.getElementById('root')!,
)
