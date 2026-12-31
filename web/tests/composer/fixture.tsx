import '../../src/index.css'
import { Match, Switch, createSignal } from 'solid-js'
import { render } from 'solid-js/web'
import { Composer } from '../../src/ui/Composer'
import { blankHarness } from '../../src/lib/harness'
import { setState, state } from '../../src/lib/state'
import { ToastHost } from '../../src/ui/Overlays'
import { receiveDictated } from '../../src/lib/dictating'
import { draftsSaved, loadDraftImages } from '../../src/lib/drafts'
import type { Dictated } from '../../src/proto/Dictated'
import type { Thread } from '../../src/proto/Thread'

const thread = (id: string): Thread => ({
  id,
  project: 'p',
  title: `thread ${id}`,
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

setState({
  hubLoaded: true,
  speech: { ready: 'nano', models: [] },
  harnesses: [
    {
      ...blankHarness('claude'),
      name: 'Claude Code',
      default_mode: 'default',
      modes: [
        { id: 'default', name: 'Manual', access: 'read' },
        { id: 'bypassEverything', name: 'Bypass everything', access: 'full' },
      ],
    },
    { ...blankHarness('codex'), name: 'Codex' },
  ],
  choices: [
    {
      agent: 'claude',
      version: '2.1.0',
      models: [
        { id: 'opus', name: 'Opus' },
        { id: 'haiku', name: 'Haiku' },
      ],
      modes: [],
    },
    { agent: 'codex', version: '1.0.0', models: [{ id: 'gpt', name: 'GPT' }], modes: [] },
  ],
  live: { d: { context: { used_tokens: 888_000, window_tokens: 1_000_000 } } },
  threads: {
    d: { ...thread('d'), status: 'running', settings: { permission_mode: 'bypassEverything', model: 'opus' } },
    a: thread('a'),
    b: thread('b'),
    c: { ...thread('c'), status: 'running' },
  },
})

const dictated = async (d: Dictated) => {
  receiveDictated(d)
  await import('../../src/lib/dictation')
}

const draftImages = async (key: string) => (await loadDraftImages(key)).length

declare global {
  interface Window {
    draftsSaved: typeof draftsSaved
    pictureSaves: number[]
    draftImages: typeof draftImages
    dictated: typeof dictated
    connect: () => void
  }
}

Object.assign(window, { dictated, draftsSaved, draftImages, connect: () => setState('conn', 'open') })

function Fixture() {
  const [open, setOpen] = createSignal('a')
  return (
    <main>
      <button onClick={() => setOpen('a')}>Open a</button>
      <button onClick={() => setOpen('b')}>Open b</button>
      <button onClick={() => setOpen('c')}>Open c</button>
      <button onClick={() => setOpen('d')}>Open d</button>
      <Switch>
        <Match when={open()} keyed>
          {(id) => <Composer thread={state.threads[id]!} />}
        </Match>
      </Switch>
      <ToastHost />
    </main>
  )
}

render(() => <Fixture />, document.getElementById('root')!)
