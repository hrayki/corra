import { Show, createSignal } from 'solid-js'
import { render } from 'solid-js/web'
import { RequestCard, RequestsOutOfView } from '../../src/ui/Requests'
import { AccessMark } from '../../src/ui/AccessMark'
import { ContextMenuHost, Menu, contextMenu } from '../../src/ui/menus'
import { setState } from '../../src/lib/state'
import type { RequestView } from '../../src/lib/timeline'
import type { AccessAsk } from '../../src/proto/AccessAsk'

const COMMAND: RequestView = { id: 'r1', request: { type: 'tool_approval', tool: 'Bash', input: { command: 'rm -rf build' } } }

const ASK: AccessAsk = {
  project: 'acme-shop',
  things: [{ kind: 'env', key: 'k1', label: 'Cloud token', var: 'CLOUD_API_TOKEN' }],
  why: 'Deploy the shop to staging',
  hours: 2,
  always: true,
}

const access = (id: string): RequestView => ({ id, request: { type: 'hub_action', action: 'access.request', input: structuredClone(ASK) } })

function Fixture() {
  return (
    <main>
      <a href="#/t/1">Thread 1</a>
      <div data-pane="sidebar" style={{ height: '160px', 'overflow-y': 'auto' }}>
        <Menu label="Thread actions" items={[{ label: 'Rename', onSelect: () => {} }]}>
          Actions
        </Menu>
        <p {...contextMenu(() => [{ label: 'Copy', onSelect: () => {} }])}>A reply in the thread</p>
        <div style={{ height: '400px' }} />
      </div>
      <div data-pane="timeline" style={{ height: '160px', 'overflow-y': 'auto' }}>
        <div style={{ height: '600px' }}>Timeline</div>
      </div>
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

const asks = new URLSearchParams(location.search).has('access')

render(
  () => (
    <Show when={asks} fallback={<Fixture />}>
      <Access />
    </Show>
  ),
  document.getElementById('root')!,
)
