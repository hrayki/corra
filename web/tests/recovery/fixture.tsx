import '../../src/index.css'
import { render } from 'solid-js/web'
import { setState } from '../../src/lib/state'
import { TurnBlock } from '../../src/ui/Timeline'
import type { TurnView } from '../../src/lib/timeline'
import type { Project } from '../../src/proto/Project'
import type { Thread } from '../../src/proto/Thread'

const project: Project = {
  id: 'p1',
  name: 'My Project',
  repos: [],
  provider: 'modal',
  size: '4x8',
  settings: {},
  rules: '',
  tools: [],
  packages: [],
  script: '',
  env: [],
  allow_main: false,
  trusted: false,
  created_at: 1,
}

const thread: Thread = {
  id: 't1',
  project: 'p1',
  title: 'Broken thread',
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
}

setState({ projects: { p1: project }, threads: { t1: thread }, harnesses: [] })

const turn = (id: string, error: string, sessionLost: boolean): TurnView => ({
  id,
  input: [{ type: 'text', text: `message ${id}` }],
  settings: {},
  started: 1000,
  entries: [],
  after: [],
  outcome: 'failed',
  error,
  sessionLost,
  ended: 2000,
})

render(
  () => (
    <div>
      <TurnBlock
        thread="t1"
        turn={turn(
          'broken1',
          "Claude couldn't reopen this conversation (gone). Your saved conversation was kept, so its history isn't lost. Try sending your message again.",
          true,
        )}
        last={false}
      />
      <TurnBlock thread="t1" turn={turn('plain1', 'Something else went wrong', false)} last={true} />
    </div>
  ),
  document.getElementById('root')!,
)
