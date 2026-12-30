import { initDesktopBridge } from '../../src/lib/desktop'
import '../../src/index.css'
import { lazy } from 'solid-js'
import { render } from 'solid-js/web'
import { LazyPane } from '../../src/ui/controls'
import { blankHarness } from '../../src/lib/harness'
import { setState, state } from '../../src/lib/state'
import type { Machine } from '../../src/proto/Machine'
import type { Project } from '../../src/proto/Project'
import type { Thread } from '../../src/proto/Thread'
import { initialSettings, providers } from './transport'

const Settings = lazy(() => import('../../src/ui/Settings').then((m) => ({ default: m.Settings })))

const params = new URLSearchParams(location.search)

const machine = (m: Partial<Machine> & Pick<Machine, 'id' | 'name' | 'provider' | 'status'>): Machine => ({
  size: '4x8',
  created_at: 0,
  update_pending: false,
  sleeping: false,
  ephemeral: false,
  use_hub_logins: false,
  apply_setup: false,
  ...m,
})

const project = (p: Partial<Project> & Pick<Project, 'id' | 'name' | 'provider'>): Project => ({
  repos: [],
  size: '4x8',
  settings: {},
  rules: '',
  script: '',
  env: [],
  allow_main: false,
  trusted: false,
  created_at: 0,
  ...p,
})

const thread = (id: string, projectId: string): Thread => ({
  id,
  project: projectId,
  title: `Work on ${id}`,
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
})

const projects = [
  project({ id: 'p-alpha', name: 'alpha', provider: 'modal' }),
  project({ id: 'p-beta', name: 'beta', provider: 'modal' }),
  project({ id: 'p-laptop', name: 'laptop', provider: 'existing', size: 'existing', default_machine: 'm-laptop', computer: 'm-laptop' }),
]

const machines = [
  machine({
    id: 'm-alpha',
    name: 'corra-alpha-1',
    provider: 'modal',
    kind: 'vm',
    status: 'asleep',
    project: 'p-alpha',
    update_pending: true,
    created_at: 3,
    info: {
      hostname: 'alpha',
      os: 'Linux',
      cpus: 4,
      memory_mb: 8192,
      runner_version: '0.1.0',
      home: '/root',
      agents: [],
      disk_used_mb: 1536,
    },
  }),
  machine({
    id: 'm-beta',
    name: 'corra-beta-2',
    provider: 'modal',
    kind: 'vm',
    status: 'connected',
    project: 'p-beta',
    created_at: 2,
    info: {
      hostname: 'beta',
      os: 'Linux',
      cpus: 4,
      memory_mb: 8192,
      runner_version: '0.1.0',
      home: '/root',
      agents: [],
      disk_used_mb: 2048,
    },
  }),
  machine({
    id: 'm-laptop',
    name: 'my-laptop',
    provider: 'existing',
    status: 'connected',
    size: 'existing',
    update_pending: true,
    created_at: 1,
  }),
  machine({
    id: 'm-orphan',
    name: 'orphan-vm',
    provider: 'modal',
    kind: 'vm',
    status: 'offline',
    created_at: 0,
    last_seen: Date.now() - 3 * 60_000,
  }),
  machine({
    id: 'm-tmp',
    name: 'corra-alpha-tmp',
    provider: 'modal',
    kind: 'vm',
    status: 'connected',
    project: 'p-alpha',
    created_at: 4,
    ephemeral: true,
    expires_at: Date.now() + 3600_000,
  }),
  machine({ id: 'm-phone', name: 'corra-phone-1', provider: 'agent37', kind: 'android', status: 'asleep', created_at: 0 }),
]

declare global {
  interface Window {
    settingsFixture: {
      setConn: (open: boolean) => void
      setRules: (rules: string) => void
      connected: (provider: string) => boolean
      machine: (id: string) => Machine
    }
  }
}

const offline = params.has('offline')
initDesktopBridge()

setState({
  hubLoaded: !offline,
  hubFailed: offline,
  offline,
  conn: offline ? 'closed' : 'open',
  settings: initialSettings(),
  harnesses: [
    { ...blankHarness('claude'), name: 'Claude Code' },
    { ...blankHarness('codex'), name: 'Codex' },
    { ...blankHarness('opencode'), name: 'OpenCode' },
    { ...blankHarness('antigravity'), name: 'Antigravity' },
  ],
  phone: { enabled: false, user: false, provider: 'agent37', sizes: ['4x8', '4x16'] },
  local: {
    connected: offline,
    hubConnected: !offline,
    unsynced: 0,
    hubUrl: offline ? 'https://hub.test' : '',
    machine: null,
    project: null,
    recentFolders: [],
  },
  providers: providers(),
  projects: Object.fromEntries(projects.map((p) => [p.id, p])),
  machines: Object.fromEntries(machines.map((m) => [m.id, m])),
  threads: { 't-alpha': thread('t-alpha', 'p-alpha'), 't-trashed': { ...thread('t-trashed', 'p-alpha'), hidden_at: 1 } },
})

window.settingsFixture = {
  setConn(open) {
    setState('conn', open ? 'open' : 'closed')
  },
  setRules(rules) {
    setState('settings', 'agents', 'rules', rules)
  },
  machine: (id) => state.machines[id]!,
  connected: (provider) => !!state.providers.find((p) => p.name === provider)?.connected,
}

render(
  () => (
    <main class="flex h-screen flex-col">
      <LazyPane what="Settings">
        <Settings />
      </LazyPane>
    </main>
  ),
  document.getElementById('root')!,
)
