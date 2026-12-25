import '../../src/index.css'
import { createSignal } from 'solid-js'
import { produce } from 'solid-js/store'
import { render } from 'solid-js/web'
import { setState } from '../../src/lib/state'
import { blankHarness } from '../../src/lib/harness'
import { NewThread } from '../../src/ui/NewThread'
import type { AgentKind } from '../../src/proto/AgentKind'
import type { Machine } from '../../src/proto/Machine'
import type { Project } from '../../src/proto/Project'
import type { ProviderInfo } from '../../src/proto/ProviderInfo'
import type { Thread } from '../../src/proto/Thread'

type ShortProject = { id: string; name: string; path?: string }
type ShortThread = { id: string; project: string; updated_at?: number }

declare global {
  interface Window {
    newThreadFixture: {
      load: (projects: ShortProject[], threads?: ShortThread[]) => void
      addThread: (thread: ShortThread) => void
      removeProject: (id: string) => void
      open: (project?: string) => void
      setMachineAgents: (project: string, agents: AgentKind[]) => void
    }
  }
}

const provider = (p: Pick<ProviderInfo, 'name' | 'label' | 'creates_machines'>): ProviderInfo => ({
  ...p,
  about: '',
  credentials: [],
  kinds: [],
  connected: true,
  billed: '',
  changes: '',
  kinds_share_disk: false,
})

const project = (p: ShortProject): Project => ({
  id: p.id,
  name: p.name,
  repos: [],
  provider: 'modal',
  size: '4x8',
  settings: {},
  path: p.path,
  rules: '',
  tools: [],
  packages: [],
  script: '',
  env: [],
  allow_main: false,
  trusted: false,
  created_at: 1,
})

const thread = (t: ShortThread): Thread => ({
  id: t.id,
  project: t.project,
  title: t.id,
  agent: 'claude',
  cwd: '~',
  settings: {},
  status: 'idle',
  last_seq: 0,
  last_reply_seq: 0,
  seen_seq: 0,
  created_at: t.updated_at ?? 1,
  updated_at: t.updated_at ?? 1,
  nested: false,
})

setState({
  hubLoaded: false,
  conn: 'closed',
  providers: [provider({ name: 'modal', label: 'Modal', creates_machines: true })],
  projects: {},
  machines: {},
  threads: {},
})

const [projectProp, setProjectProp] = createSignal<string | undefined>()

const AGENT_KINDS: AgentKind[] = ['claude', 'antigravity', 'codex', 'opencode']
const AGENT_NAMES: Record<AgentKind, string> = {
  claude: 'Claude Code',
  antigravity: 'Antigravity',
  codex: 'Codex',
  opencode: 'OpenCode',
}

const machine = (project: string, agents: AgentKind[]): Machine => ({
  id: 'm-test',
  name: 'test-machine',
  provider: 'modal',
  status: 'connected',
  project,
  size: '4x8',
  info: {
    hostname: 'test-machine',
    os: 'Linux',
    cpus: 2,
    memory_mb: 4096,
    runner_version: '0.1.0',
    home: '/root',
    agents: agents.map((kind) => ({ kind })),
    disk_used_mb: 0,
  },
  created_at: 1,
  update_pending: false,
  sleeping: false,
  ephemeral: false,
  use_hub_logins: false,
  apply_setup: false,
})

window.newThreadFixture = {
  load(projects, threads = []) {
    setState({
      hubLoaded: true,
      projects: Object.fromEntries(projects.map((p) => [p.id, project(p)])),
      threads: Object.fromEntries(threads.map((t) => [t.id, thread(t)])),
    })
  },
  setMachineAgents(projectId, agents) {
    setState({
      harnesses: AGENT_KINDS.map((kind) => ({
        ...blankHarness(kind),
        name: AGENT_NAMES[kind],
        modes: [{ id: 'default', name: 'Default' }],
        default_mode: 'default',
      })),
      machines: { 'm-test': machine(projectId, agents) },
    })
  },
  addThread(t) {
    setState('threads', t.id, thread(t))
  },
  removeProject(id) {
    setState(
      produce((s) => {
        delete s.projects[id]
      }),
    )
  },
  open(name) {
    setProjectProp(name)
  },
}

render(() => <NewThread project={projectProp()} />, document.getElementById('root')!)
