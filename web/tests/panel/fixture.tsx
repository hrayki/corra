import '../../src/index.css'
import { Show } from 'solid-js'
import { produce } from 'solid-js/store'
import { render } from 'solid-js/web'
import { SidePanel } from '../../src/ui/Panel'
import { panel, setPanel } from '../../src/lib/panel'
import { setState } from '../../src/lib/state'
import type { Machine } from '../../src/proto/Machine'
import type { Project } from '../../src/proto/Project'
import type { Thread } from '../../src/proto/Thread'
import type { StoredEvent } from '../../src/proto/StoredEvent'
import { buildView } from '../../src/lib/timeline'

const machine: Machine = {
  id: 'm1',
  name: 'laptop',
  provider: 'existing',
  status: 'connected',
  size: '',
  created_at: 0,
  update_pending: false,
  sleeping: false,
  ephemeral: false,
  use_hub_logins: false,
  apply_setup: false,
}

const project: Project = {
  id: 'p1',
  name: 'project',
  repos: [],
  provider: 'existing',
  size: '',
  settings: {},
  rules: '',
  tools: [],
  packages: [],
  script: '',
  env: [],
  allow_main: false,
  trusted: false,
  created_at: 0,
}

const thread = (id: string, title: string, extra: Partial<Thread> = {}): Thread => ({
  id,
  project: project.id,
  title,
  agent: 'claude',
  machine: machine.id,
  cwd: '/work/app',
  settings: {},
  status: 'idle',
  last_seq: 0,
  last_reply_seq: 0,
  seen_seq: 0,
  created_at: 1,
  updated_at: 1,
  nested: false,
  ...extra,
})

const root = thread('t1', 'Root')
const child = thread('t2', 'Started from root', { started_by: root.id, nested: true })

setState({
  hubLoaded: true,
  conn: 'open',
  projects: { [project.id]: project },
  machines: { [machine.id]: machine },
  threads: { [root.id]: root, [child.id]: child },
})
setPanel({ kind: 'threads' })

declare global {
  interface Window {
    machineIs: (status: Machine['status']) => void
    snapshotAgain: () => void
  }
}
window.machineIs = (status) => setState('machines', machine.id, 'status', status)
window.snapshotAgain = () => setState(produce((s) => void (s.machines = { [machine.id]: { ...machine } })))

const failedAgent = new URLSearchParams(location.search).get('agent')
if (failedAgent) {
  const agent = { type: 'tool_call', name: 'Agent', input: { description: 'Review the change' }, output: null }
  const subagent = { description: 'Review the change', prompt: 'Review the change', kind: 'spawnAgent', background: true }
  const events = [
    { seq: 1, ts: 1_000, kind: 'turn_started', turn: 'u1', input: [{ type: 'text', text: 'Review it' }], settings: {} },
    { seq: 2, ts: 1_000, kind: 'item_started', turn: 'u1', item: { id: failedAgent, ...agent, status: 'running', subagent } },
    { seq: 3, ts: 1_005, kind: 'item_completed', turn: 'u1', item: { id: failedAgent, ...agent, status: 'completed', subagent } },
    {
      seq: 4,
      ts: 2_000,
      kind: 'item_completed',
      turn: 'u1',
      item: { id: 'kid:m1', parent: failedAgent, type: 'agent_message', text: 'Looking at the diff' },
    },
    {
      seq: 5,
      ts: 4_000,
      kind: 'item_completed',
      turn: 'u1',
      item: { id: 'task:kid:k1', parent: failedAgent, type: 'task_result', status: 'failed', text: 'Child boom' },
    },
    { seq: 6, ts: 4_100, kind: 'turn_completed', turn: 'u1', outcome: 'completed' },
  ] as StoredEvent[]
  setState('views', root.id, buildView(events, false))
  setState('live', root.id, { agents: [], work: [] })
  setPanel({ kind: 'agent', tool: failedAgent })
}

render(
  () => (
    <Show when={panel()}>
      <div class="flex h-screen w-full">
        <SidePanel thread={root.id} />
      </div>
    </Show>
  ),
  document.getElementById('root')!,
)
