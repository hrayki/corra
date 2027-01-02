import '../../src/index.css'
import { Match, Switch } from 'solid-js'
import { render } from 'solid-js/web'
import { receiveMcp } from '../../src/lib/mcp'
import { route } from '../../src/lib/nav'
import { setState } from '../../src/lib/state'
import type { TurnView } from '../../src/lib/timeline'
import type { AskedForm } from '../../src/proto/AskedForm'
import type { McpServerInfo } from '../../src/proto/McpServerInfo'
import type { Project } from '../../src/proto/Project'
import type { Thread } from '../../src/proto/Thread'
import { ManagerPage } from '../../src/ui/ManagerPage'
import { RequestCard } from '../../src/ui/Requests'
import { Settings } from '../../src/ui/Settings'
import { TurnBlock } from '../../src/ui/Timeline'
import { servers } from './servers'

declare global {
  interface Window {
    nowIs: (id: string, change: Partial<McpServerInfo>) => void
    signedIn: () => void
  }
}

window.nowIs = (id, change) => receiveMcp(servers().map((s) => (s.id === id ? { ...s, ...change } : s)))
window.signedIn = () => receiveMcp(servers().map((s) => ({ ...s, state: { kind: 'fine' } })))

const project = (id: string, name: string, trusted = false): Project => ({
  id,
  name,
  repos: [],
  provider: 'modal',
  size: '4x8',
  settings: {},
  rules: '',
  script: '',
  env: [],
  trusted,
  created_at: 1,
})

const thread = (id: string, title: string, at: string): Thread =>
  ({
    id,
    title,
    project: at,
    agent: 'claude',
    settings: {},
    status: 'idle',
    created_at: 1,
    updated_at: 1,
    last_seq: 1,
  }) as unknown as Thread

setState({
  conn: 'open',
  hubLoaded: true,
  hubSynced: true,
  projects: { p1: project('p1', 'website'), 'h-1': project('h-1', 'home-of-lead', true) },
  threads: { c1: thread('c1', 'Lead', 'h-1'), c2: thread('c2', 'Invoices', 'p1') },
})

const turn: TurnView = {
  id: 'u1',
  input: [{ type: 'text', text: 'Send the invoices.' }],
  entries: [],
  started: 10,
  ended: 20,
  outcome: 'completed',
} as unknown as TurnView

const FORM: AskedForm = {
  server: 'tideboard',
  message: 'Add this note',
  fields: [
    { label: 'Title', kind: 'text', required: true, default: ['Survey'] },
    { label: 'Board', kind: 'one', required: true, options: [{ label: 'Ideas' }, { label: 'Archive' }] },
    { label: 'People', kind: 'whole_number', required: false, min: 1, max: 12 },
    { label: 'Gear', kind: 'many', required: false, options: [{ label: 'Drone' }, { label: 'Camera' }], default: ['Drone'] },
    { label: 'When', kind: 'date_time', required: false },
    { label: 'Tell everyone', kind: 'yes_no', required: false },
  ],
}

const LINK: AskedForm = { server: 'tideboard', message: 'Pay for the berth', url: 'https://pay.test/berth?order=1', fields: [] }

const asked = (id: string, form: AskedForm) => ({ id, request: { type: 'question' as const, questions: [], form } })

render(
  () => (
    <div class="flex h-dvh flex-col">
      <Switch
        fallback={
          <div class="overflow-y-auto">
            <RequestCard thread="c2" r={asked('hub-1', FORM)} />
            <RequestCard thread="c2" r={asked('hub-2', LINK)} />
            <TurnBlock thread="c2" turn={turn} last />
          </div>
        }
      >
        <Match when={route().kind === 'settings'}>
          <Settings />
        </Match>
        <Match when={route().kind === 'manager'}>
          <ManagerPage id="c1" />
        </Match>
      </Switch>
    </div>
  ),
  document.getElementById('root')!,
)
