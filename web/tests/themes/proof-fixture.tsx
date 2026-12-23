import '../../src/index.css'
import '../../src/lib/tooltip'
import { Show } from 'solid-js'
import { render } from 'solid-js/web'
import { Sidebar } from '../../src/ui/Sidebar'
import { ThreadPane } from '../../src/ui/ThreadPane'
import { RenameDialog, ToastHost } from '../../src/ui/Overlays'
import { CommandPalette } from '../../src/ui/CommandPalette'
import { ContextMenuHost, Menu } from '../../src/ui/menus'
import { setState } from '../../src/lib/state'
import { buildView } from '../../src/lib/timeline'
import { openRename, setPaletteOpen } from '../../src/lib/dialogs'
import { setPanel } from '../../src/lib/panel'
import { pushToast } from '../../src/lib/toast'
import { theme, themeReady } from '../../src/lib/theme'
import Scene from '../../src/ui/Scene'
import type { Project } from '../../src/proto/Project'
import type { StoredEvent } from '../../src/proto/StoredEvent'
import type { Thread } from '../../src/proto/Thread'

const threadA = 'aa000000-0000-4000-8000-000000000001'
const threadB = 'aa000000-0000-4000-8000-000000000002'

declare global {
  interface Window {
    proofFixture: {
      openRename(): void
      openPalette(): void
      openPanel(): void
      toast(): void
    }
  }
}

const project: Project = {
  id: 'pp000000-0000-4000-8000-000000000001',
  name: 'proof-project',
  repos: [],
  provider: 'modal',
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

const makeThread = (id: string, title: string): Thread => ({
  id,
  project: project.id,
  title,
  agent: 'claude',
  cwd: '~',
  settings: {},
  status: 'idle',
  last_seq: 0,
  last_reply_seq: 0,
  seen_seq: 0,
  created_at: 0,
  updated_at: 0,
  nested: false,
})

let serial = 0
const next = () => ({ seq: ++serial, ts: 1_700_000_000_000 + serial * 1000 })
const events: StoredEvent[] = []
for (let n = 1; n <= 6; n++) {
  events.push(
    {
      ...next(),
      kind: 'turn_started',
      turn: `t${n}`,
      input: [{ type: 'text', text: `Earlier question ${n}` }],
      settings: {},
    },
    {
      ...next(),
      kind: 'item_completed',
      turn: `t${n}`,
      item: { id: `m${n}`, type: 'agent_message', text: `Earlier reply ${n}\n\n${'A line of context.\n'.repeat(12)}` },
    },
    { ...next(), kind: 'turn_completed', turn: `t${n}`, outcome: 'completed' },
  )
}
events.push(
  {
    ...next(),
    kind: 'turn_started',
    turn: 't7',
    input: [{ type: 'text', text: 'Show me the proof' }],
    settings: {},
  },
  {
    ...next(),
    kind: 'request',
    id: 'proof-request',
    turn: 't7',
    request: { type: 'tool_approval', tool: 'Bash', input: { command: 'rm -r build' } },
  },
  {
    ...next(),
    kind: 'item_completed',
    turn: 't7',
    item: {
      id: 'proof-message',
      type: 'agent_message',
      text: 'Here is the code block:\n\n```ts\nconst proof = true\n```',
    },
  },
  {
    ...next(),
    kind: 'item_completed',
    turn: 't7',
    item: {
      id: 'proof-tool',
      type: 'tool_call',
      name: 'Bash',
      input: { command: 'echo proof' },
      status: 'completed',
    },
  },
)

const threadAValue = makeThread(threadA, 'Proof thread')
const threadBValue = makeThread(threadB, 'Another thread')
const failed: Thread = { ...makeThread('aa000000-0000-4000-8000-000000000003', 'A failed thread'), status: 'error', last_reply_seq: 2 }
const waiting: Thread = { ...makeThread('aa000000-0000-4000-8000-000000000004', 'A thread with a question'), status: 'waiting' }
const started = ['Check the tide table', 'Draw the harbour map', 'Read the old log'].map((title, i): Thread => ({
  ...makeThread(`aa000000-0000-4000-8000-0000000000${10 + i}`, title),
  started_by: threadA,
  nested: true,
}))
const working: Thread = { ...makeThread('aa000000-0000-4000-8000-000000000005', 'A working thread'), status: 'running' }

setState({
  hubLoaded: true,
  conn: 'none',
  projects: { [project.id]: project },
  threads: Object.fromEntries([threadAValue, threadBValue, failed, waiting, working, ...started].map((t) => [t.id, t])),
  views: { [threadA]: buildView(events, false) },
  earlier: { [threadA]: null },
})

const pane = new URLSearchParams(location.search).get('pane')

window.proofFixture = {
  openRename: () => openRename(threadAValue),
  openPalette: () => setPaletteOpen(true),
  openPanel: () => setPanel({ kind: 'threads' }),
  toast: () => pushToast('Saved'),
}
if (pane === 'panel') window.proofFixture.openPanel()

function Fixture() {
  return (
    <div class="isolate flex h-screen w-full">
      <div data-ui="art" aria-hidden="true" />
      <Scene />
      <div class="h-full w-[268px] shrink-0" classList={{ hidden: pane === 'thread', 'max-md:w-full': pane === 'sidebar' }}>
        <Sidebar />
      </div>
      <main class="flex min-w-0 flex-1 flex-col" classList={{ hidden: pane === 'sidebar' }}>
        <ThreadPane id={threadA} />
      </main>
      <Show when={theme().id === 'proof'}>
        <div class="fixed top-2 right-2 z-40 flex items-center gap-2">
          <Menu label="Proof menu" items={[{ label: 'An item', onSelect: () => {} }]}>
            Proof menu
          </Menu>
        </div>
      </Show>
      <RenameDialog />
      <ToastHost />
      <CommandPalette />
      <ContextMenuHost />
    </div>
  )
}

void themeReady.then(() => render(() => <Fixture />, document.getElementById('root')!))
