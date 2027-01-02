import '../../src/index.css'
import { Match, Switch } from 'solid-js'
import { render } from 'solid-js/web'
import { blankHarness } from '../../src/lib/harness'
import { openMove } from '../../src/lib/dialogs'
import { receiveMcp } from '../../src/lib/mcp'
import { route } from '../../src/lib/nav'
import { setState, state } from '../../src/lib/state'
import type { Machine } from '../../src/proto/Machine'
import type { Project } from '../../src/proto/Project'
import type { ProviderInfo } from '../../src/proto/ProviderInfo'
import type { Thread } from '../../src/proto/Thread'
import { ManagerPage } from '../../src/ui/ManagerPage'
import { MoveDialog } from '../../src/ui/MoveDialog'
import { NewManager } from '../../src/ui/NewManager'
import { NewThread } from '../../src/ui/NewThread'
import { Sidebar } from '../../src/ui/Sidebar'
import { TurnBlock } from '../../src/ui/Timeline'
import type { TurnView } from '../../src/lib/timeline'

declare global {
  interface Window {
    openMove: (thread: string) => void
    noServers: () => void
  }
}

const provider = (name: string, label: string, creates_machines: boolean): ProviderInfo => ({
  name,
  label,
  creates_machines,
  about: '',
  credentials: [],
  kinds: [],
  connected: true,
  billed: '',
  changes: '',
  kinds_share_disk: false,
})

const project = (id: string, name: string, more: Partial<Project> = {}): Project => ({
  id,
  name,
  repos: [],
  provider: 'modal',
  size: '4x8',
  settings: {},
  rules: '',
  script: '',
  env: [],
  trusted: false,
  created_at: 1,
  ...more,
})

const machine = (id: string, more: Partial<Machine>): Machine => ({
  id,
  name: id,
  provider: 'modal',
  status: 'connected',
  size: '4x8',
  created_at: 1,
  update_pending: false,
  sleeping: false,
  ephemeral: false,
  use_hub_logins: false,
  apply_setup: false,
  ...more,
})

const thread = (id: string, project: string, title: string, more: Partial<Thread> = {}): Thread => ({
  id,
  project,
  title,
  agent: 'claude',
  cwd: '~',
  settings: {},
  status: 'idle',
  last_seq: 0,
  last_reply_seq: 0,
  seen_seq: 0,
  created_at: 1,
  updated_at: 1,
  nested: false,
  ...more,
})

const byId = <T extends { id: string }>(all: T[]) => Object.fromEntries(all.map((x) => [x.id, x]))

setState({
  hubLoaded: true,
  conn: 'open',
  harnesses: [{ ...blankHarness('claude'), name: 'Claude Code' }],
  providers: [provider('modal', 'Modal', true), provider('fly', 'Fly', true), provider('existing', 'Paired computer', false)],
  projects: byId([
    project('p-site', 'site'),
    project('p-api', 'api'),
    project('h-pair', 'home-of-two', { trusted: true, env: ['env:notes'], script: 'mise install' }),
    project('h-lone', 'home-of-one', { trusted: true }),
  ]),
  machines: byId([
    machine('m-site', { project: 'p-site' }),
    machine('m-pair', { project: 'h-pair' }),
    machine('m-lone', { project: 'h-lone' }),
    machine('m-desk', { name: 'desk', provider: 'existing' }),
  ]),
  threads: byId([
    thread('c1', 'p-site', 'Fix the header', { machine: 'm-site' }),
    thread('c2', 'h-pair', 'Lead', { machine: 'm-pair', updated_at: 90 }),
    thread('c3', 'h-pair', 'Mail', { machine: 'm-pair', pinned_at: 5, settled_at: 6 }),
    thread('c4', 'h-lone', 'Lone', { machine: 'm-lone', rules: 'Be brief.' }),
  ]),
})

const fromLead: TurnView = {
  id: 'turn',
  input: [
    { type: 'sender', thread: 'c2', title: 'Lead last week', project: 'home-of-two' },
    { type: 'text', text: 'Bump the version' },
  ],
  settings: {},
  started: 1000,
  entries: [],
  after: [],
  outcome: 'completed',
  ended: 2000,
}

window.noServers = () => receiveMcp([])
window.openMove = (id) => openMove(state.threads[id])

const id = () => (route() as { id: string }).id

render(
  () => (
    <div class="flex h-screen">
      <aside class="flex h-full w-72 shrink-0 flex-col">
        <Sidebar />
      </aside>
      <main class="flex min-w-0 flex-1 flex-col">
        <Switch>
          <Match when={route().kind === 'new'}>
            <NewThread />
          </Match>
          <Match when={route().kind === 'new-manager'}>
            <NewManager from={(route() as { from?: string }).from} />
          </Match>
          <Match when={route().kind === 'manager' && id()} keyed>
            {(id) => <ManagerPage id={id} />}
          </Match>
          <Match when={route().kind === 'thread'}>
            <TurnBlock thread={id()} turn={fromLead} last />
          </Match>
        </Switch>
      </main>
      <MoveDialog />
    </div>
  ),
  document.getElementById('root')!,
)
