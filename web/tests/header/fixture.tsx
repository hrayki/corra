import '../../src/index.css'
import { Show } from 'solid-js'
import { render } from 'solid-js/web'
import { Sidebar } from '../../src/ui/Sidebar'
import { ThreadPane } from '../../src/ui/ThreadPane'
import { ContextMenuHost } from '../../src/ui/menus'
import { ToastHost } from '../../src/ui/Overlays'
import { setState } from '../../src/lib/state'
import { buildView } from '../../src/lib/timeline'
import { blankHarness } from '../../src/lib/harness'
import { poppedOut, sidebarCollapsed } from '../../src/lib/layout'
import { moving } from '../../src/lib/dialogs'
import { MoveDialog } from '../../src/ui/MoveDialog'
import type { Machine } from '../../src/proto/Machine'
import type { Project } from '../../src/proto/Project'
import type { ProviderInfo } from '../../src/proto/ProviderInfo'
import type { StoredEvent } from '../../src/proto/StoredEvent'
import type { Thread } from '../../src/proto/Thread'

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

const thread: Thread = {
  id: 'a',
  project: 'p',
  title: 'Thread a',
  agent: 'claude',
  session_id: 'session-a',
  cwd: '~',
  settings: {},
  status: 'idle',
  last_seq: 3,
  last_reply_seq: 3,
  seen_seq: 3,
  created_at: 0,
  updated_at: 0,
  nested: false,
}

const other: Thread = { ...thread, id: 'b', title: 'Thread b', agent: 'opencode', session_id: 'session-b' }

const computer: ProviderInfo = {
  name: 'existing',
  label: 'Paired machine',
  about: '',
  creates_machines: false,
  credentials: [],
  kinds: [],
  connected: true,
  billed: '',
  changes: '',
  kinds_share_disk: false,
}

const awake: Machine = {
  id: 'awake',
  name: 'awake',
  provider: 'existing',
  status: 'connected',
  size: 'existing',
  created_at: 0,
  update_pending: false,
  sleeping: false,
  ephemeral: false,
  use_hub_logins: false,
  apply_setup: false,
}

const full: Thread = {
  ...thread,
  id: 'c',
  machine: 'awake',
  title: 'Show river levels on the map, warn about floods early, and keep the last reading when a station goes quiet',
}

const ran: Thread = { ...thread, id: 'd', title: 'Thread d' }

const events: StoredEvent[] = [
  { seq: 1, ts: 1_700_000_001_000, kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'Ask a' }], settings: {} },
  {
    seq: 2,
    ts: 1_700_000_002_000,
    kind: 'item_completed',
    turn: 't1',
    item: { id: 'a-m', type: 'agent_message', text: 'Reply a' },
  },
  { seq: 3, ts: 1_700_000_003_000, kind: 'turn_completed', turn: 't1', outcome: 'completed' },
]

const steps: StoredEvent[] = [
  { seq: 1, ts: 1_700_000_001_000, kind: 'turn_started', turn: 't1', input: [{ type: 'text', text: 'Build it' }], settings: {} },
  {
    seq: 2,
    ts: 1_700_000_002_000,
    kind: 'item_completed',
    turn: 't1',
    item: {
      id: 'd-build',
      type: 'tool_call',
      name: 'Bash',
      input: { command: 'make all' },
      output: { text: '', is_error: false, deferred: true },
      status: 'completed',
    },
  },
]

setState({
  hubLoaded: true,
  conn: 'open',
  projects: { p: project, q: { ...project, id: 'q', name: 'library' } },
  providers: [computer],
  machines: { awake },
  threads: { a: thread, b: other, c: full, d: ran },
  views: {
    ...Object.fromEntries(['a', 'b', 'c'].map((id) => [id, buildView(events, false)])),
    d: buildView(steps, false),
  },
  earlier: { a: null, b: null, c: null, d: null },
  live: { c: { context: { used_tokens: 403_112, window_tokens: 1_000_000 } } },
  harnesses: [
    {
      ...blankHarness('claude'),
      name: 'Claude Code',
      supports_fork: true,
      supports_fork_at_turn: true,
      supports_rewind: true,
      supports_stop_task: true,
      supports_usage: true,
    },
    { ...blankHarness('opencode'), name: 'OpenCode' },
  ],
})

const shown = location.hash.split('/t/')[1] ?? 'a'

function Fixture() {
  return (
    <div class="flex h-screen w-full">
      <Show when={!poppedOut() && !sidebarCollapsed()}>
        <div class="h-full w-64 shrink-0 max-md:hidden">
          <Sidebar />
        </div>
      </Show>
      <main class="flex min-w-0 flex-1 flex-col">
        <ThreadPane id={shown} />
      </main>
      <Show when={moving()}>
        <MoveDialog />
      </Show>
      <ContextMenuHost />
      <ToastHost />
    </div>
  )
}

render(() => <Fixture />, document.getElementById('root')!)
