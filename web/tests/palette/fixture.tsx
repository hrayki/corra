import '../../src/index.css'
import { Show } from 'solid-js'
import { render } from 'solid-js/web'
import { ThreadPane } from '../../src/ui/ThreadPane'
import { CommandPalette } from '../../src/ui/CommandPalette'
import { paletteOpen, setPaletteOpen } from '../../src/lib/dialogs'
import { route } from '../../src/lib/nav'
import { setState } from '../../src/lib/state'
import { receiveFeed } from '../../src/lib/feed'
import type { Project } from '../../src/proto/Project'
import type { StoredEvent } from '../../src/proto/StoredEvent'
import type { Thread } from '../../src/proto/Thread'

const project: Project = {
  id: 'p',
  name: 'orchard',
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

const thread = (id: string, title: string): Thread => ({
  id,
  project: 'p',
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

const filler = 'Something else that was said in this reply. '.repeat(30)

const events: StoredEvent[] = Array.from({ length: 12 }, (_, i) => {
  const at = { seq: i * 3 + 1, ts: 1_700_000_000_000 + i * 60_000 }
  const text = i === 2 ? `The backup is large. ${filler}\n\nWe **restore** the backup from the bucket.\n\n${filler}` : filler
  return [
    { ...at, kind: 'turn_started', turn: `t${i}`, input: [{ type: 'text', text: `Ask ${i}` }], settings: {} },
    { ...at, seq: at.seq + 1, kind: 'item_completed', turn: `t${i}`, item: { id: `m${i}`, type: 'agent_message', text } },
    { ...at, seq: at.seq + 2, kind: 'turn_completed', turn: `t${i}`, outcome: 'completed' },
  ] satisfies StoredEvent[]
}).flat()

setState({
  hubLoaded: true,
  conn: 'open',
  projects: { p: project },
  threads: { a: thread('a', 'Backup plans'), b: thread('b', 'Nightly work'), c: thread('c', 'Other') },
})

const opened = () => {
  const r = route()
  return r.kind === 'thread' ? r.id : undefined
}

function Fixture() {
  return (
    <div class="flex h-screen">
      <Show when={opened()} keyed>
        {(id) => <ThreadPane id={id} />}
      </Show>
      <Show when={paletteOpen()}>
        <CommandPalette />
      </Show>
    </div>
  )
}

render(() => <Fixture />, document.getElementById('root')!)
receiveFeed({ t: 'window', thread: 'b', events, from_seq: 1, earlier: false })
setPaletteOpen(true)
