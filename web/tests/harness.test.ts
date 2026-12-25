import { test } from 'node:test'
import assert from 'node:assert/strict'
import { blankHarness, defaultAgent } from '../src/lib/harness.ts'
import { runningWork, startedThreads } from '../src/lib/agents.ts'
import type { AgentKind } from '../src/proto/AgentKind.ts'
import type { HarnessInfo } from '../src/proto/HarnessInfo.ts'
import type { Machine } from '../src/proto/Machine.ts'
import type { ItemView } from '../src/lib/timeline.ts'

const claude: HarnessInfo = { ...blankHarness('claude'), name: 'Claude Code' }
const agy: HarnessInfo = { ...blankHarness('antigravity'), name: 'Antigravity', installs_itself: true }
const codex: HarnessInfo = { ...blankHarness('codex'), name: 'Codex' }
const opencode: HarnessInfo = { ...blankHarness('opencode'), name: 'OpenCode', installs_itself: true, works_without_login: true }
const has = (...kinds: AgentKind[]) => ({ info: { agents: kinds.map((kind) => ({ kind })) } }) as unknown as Machine

test('background work falls back to the ids an older runner reports', () => {
  assert.deepEqual(runningWork({ agents: ['a'] }), [{ id: 'a', kind: 'agent' }])
  assert.deepEqual(runningWork({ agents: ['a'], work: [{ id: 'a', kind: 'command' }] }), [{ id: 'a', kind: 'command' }])
})

test('a new thread starts with an agent that can run there', () => {
  const all = [agy, claude, codex, opencode]
  const cases: [AgentKind | undefined, AgentKind | undefined, Machine | undefined, AgentKind[] | undefined, AgentKind][] = [
    ['opencode', 'claude', has('codex'), undefined, 'opencode'],
    [undefined, 'codex', has('codex'), undefined, 'codex'],
    [undefined, 'claude', has('codex'), undefined, 'codex'],
    [undefined, 'antigravity', has('codex'), undefined, 'antigravity'],
    [undefined, undefined, has('codex'), undefined, 'codex'],
    [undefined, undefined, undefined, ['claude'], 'claude'],
    [undefined, undefined, undefined, [], 'opencode'],
  ]
  for (const [i, [chosen, remembered, machine, logins, want]] of cases.entries())
    assert.equal(defaultAgent(chosen, remembered, all, machine, logins), want, `case ${i}`)
})

test('every thread one call started is linked, and one that failed is not', () => {
  const started = (name: string) =>
    ({
      id: 'c',
      body: {
        type: 'tool_call',
        name,
        input: { threads: [{ prompt: 'one' }, { prompt: 'two' }, { prompt: 'three' }] },
        status: 'completed',
        output: { text: '{"threads":[{"thread":"t1"},{"error":"no such model"},{"thread":"t3"}],"wake":"all"}', is_error: false },
      },
    }) as unknown as ItemView
  assert.deepEqual(startedThreads(started('corra.threads_start')), [
    { thread: 't1', asked: 'one' },
    { thread: 't3', asked: 'three' },
  ])
  assert.deepEqual(startedThreads(started('corra.threads_list')), [])
})
