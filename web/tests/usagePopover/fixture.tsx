import '../../src/index.css'
import { render } from 'solid-js/web'
import { UsageMeter } from '../../src/ui/UsagePopover'
import { setState } from '../../src/lib/state'
import { blankHarness } from '../../src/lib/harness'
import type { AgentKind } from '../../src/proto/AgentKind'
import type { Thread } from '../../src/proto/Thread'

const harness = (kind: AgentKind, name: string, supports_usage: boolean) => ({ ...blankHarness(kind), name, supports_usage })

const thread: Thread = {
  id: 't1',
  project: 'p',
  title: 'Codex thread',
  agent: 'codex',
  cwd: '~',
  settings: {},
  status: 'idle',
  last_seq: 0,
  last_reply_seq: 0,
  seen_seq: 0,
  created_at: 0,
  updated_at: 0,
  nested: false,
}

const signedOut = new URLSearchParams(location.search).get('chatgpt') === 'signed_out'
const HOUR = 3_600_000
const timed = new URLSearchParams(location.search).has('timed')

setState({
  hubLoaded: true,
  ...(signedOut ? { chatgpt: { state: 'signed_out' as const } } : {}),
  harnesses: [
    { ...harness('codex', 'Codex', true), protocol: 'codex_app_server' },
    harness('antigravity', 'Antigravity', true),
    harness('claude', 'Claude', true),
    harness('opencode', 'OpenCode', false),
  ],
  threads: { t1: thread },
  usage: {
    ...(timed
      ? {
          claude: {
            agent: 'claude' as const,
            updated_at: Date.now(),
            windows: [
              { key: 'five_hour', label: '5-hour', used_pct: 40, resets_at: Date.now() + HOUR, blocked: false },
              { key: 'seven_day', label: 'Weekly', used_pct: 10, resets_at: Date.now() + 84 * HOUR, blocked: false },
            ],
            refreshable: false,
            complete: true,
          },
        }
      : {}),
    antigravity: {
      agent: 'antigravity',
      updated_at: Date.now(),
      windows: [],
      error: 'Antigravity usage check failed',
      refreshable: false,
      complete: false,
    },
    opencode: {
      agent: 'opencode',
      updated_at: Date.now(),
      windows: [],
      error: 'OpenCode usage check failed',
      refreshable: false,
      complete: false,
    },
  },
})

render(() => <UsageMeter />, document.getElementById('root')!)
