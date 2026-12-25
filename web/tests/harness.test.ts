import { test } from 'node:test'
import assert from 'node:assert/strict'
import { blankHarness, byHarnessOrder, canFork, defaultAgent, offers, pickHarness } from '../src/lib/harness.ts'
import { mcpParts } from '../src/lib/toolnames.ts'
import { approvalHeading } from '../src/lib/approval.ts'
import { agentInfo, isAgentCall, runningWork, startedThreads, subagentOf } from '../src/lib/agents.ts'
import type { HarnessInfo } from '../src/proto/HarnessInfo.ts'
import type { Machine } from '../src/proto/Machine.ts'
import type { ItemView } from '../src/lib/timeline.ts'

const claude: HarnessInfo = { ...blankHarness('claude'), name: 'Claude Code', supports_fork: true, supports_fork_at_turn: true }
const agy: HarnessInfo = { ...blankHarness('antigravity'), name: 'Antigravity', supports_fork: true, installs_itself: true }
const codex: HarnessInfo = { ...blankHarness('codex'), name: 'Codex' }
const machine = (agents: object[]) => ({ info: { agents } }) as unknown as Machine

test('an MCP tool reads as its tool from its server', () => {
  assert.deepEqual(mcpParts('github.create_issue'), { server: 'github', tool: 'create_issue' })
  assert.equal(mcpParts('Bash'), undefined)
  assert.equal(approvalHeading('corra.files_download', {}), 'Use files download from corra?')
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

test('an Antigravity subagent reads like a Claude Code background agent', () => {
  const agyCall = {
    id: 'call_sub',
    body: {
      type: 'tool_call',
      name: 'Agent',
      input: { description: 'File Counter', prompt: 'Count files.' },
      status: 'completed',
      subagent: { description: 'File Counter', prompt: 'Count files.', kind: 'self', background: true },
    },
    done: true,
    at: 1000,
  } as unknown as ItemView
  const claudeCall = {
    id: 'toolu_1',
    body: {
      type: 'tool_call',
      name: 'Agent',
      input: { description: 'File Counter', prompt: 'Count files.', subagent_type: 'self', run_in_background: true },
      subagent: { description: 'File Counter', prompt: 'Count files.', kind: 'self', background: true },
      status: 'completed',
    },
    done: true,
    at: 1000,
  } as unknown as ItemView
  assert.deepEqual(subagentOf(agyCall), { description: 'File Counter', prompt: 'Count files.', kind: 'self', background: true })
  assert.ok(isAgentCall(agyCall) && isAgentCall(claudeCall))
  const result = (parent: string) =>
    ({
      id: `task:${parent}`,
      parent,
      body: { type: 'task_result', status: 'completed', text: '0 files.' },
      done: true,
      at: 9000,
    }) as unknown as ItemView
  const a = agentInfo(agyCall, [result('call_sub')], [], 60_000)
  const c = agentInfo(claudeCall, [result('toolu_1')], [], 60_000)
  const shape = (x: typeof a) => [x.description, x.kind, x.prompt, x.background, x.state, x.result]
  assert.deepEqual(shape(a), shape(c))
  assert.deepEqual(shape(a), ['File Counter', 'self', 'Count files.', true, 'done', '0 files.'])
  assert.equal(agentInfo(agyCall, [], ['call_sub'], 60_000).state, 'running')
  const tool = { id: 'b', body: { type: 'tool_call', name: 'invoke_subagent', input: {}, status: 'completed' } } as unknown as ItemView
  assert.equal(isAgentCall(tool), false)
})

test('background work falls back to the ids an older runner reports', () => {
  assert.deepEqual(runningWork({ agents: ['a'] }), [{ id: 'a', kind: 'agent' }])
  assert.deepEqual(runningWork({ agents: ['a'], work: [{ id: 'a', kind: 'command' }] }), [{ id: 'a', kind: 'command' }])
  assert.equal(runningWork(undefined), undefined)
})

test('a session changes only what its harness reports at runtime, and the hub knows better than an older runner', () => {
  const refined = { ...agy, supports_fork: false }
  assert.equal(pickHarness('antigravity', [agy], { session: refined }).supports_fork, false)
  const forkable: HarnessInfo = { ...codex, protocol: 'codex_app_server', supports_fork: true }
  const stale = { ...forkable, supports_fork: false }
  assert.equal(pickHarness('codex', [forkable], { session: stale }).supports_fork, true)
  const older = machine([{ kind: 'antigravity', harness: refined }])
  assert.equal(pickHarness('antigravity', [agy], { machine: older }).supports_fork, true)
  assert.equal(offers([agy], older)[0].harness.supports_fork, true)
  assert.equal(pickHarness('antigravity', [], { machine: older }).supports_fork, false)
  assert.equal(pickHarness('antigravity', [agy]).supports_fork, true)
  assert.equal(pickHarness('opencode', []).supports_fork, false)
})

test('a machine offers the harnesses it has, and ones corra installs on first use', () => {
  const list = offers([claude, agy, codex], machine([{ kind: 'claude', version: '2.1' }]))
  assert.deepEqual(
    list.map((o) => [o.harness.kind, o.ready]),
    [
      ['claude', true],
      ['antigravity', true],
      ['codex', false],
    ],
  )
  assert.ok(offers([codex]).every((o) => o.ready))
})

test('fork shows on the last turn wherever the harness forks, and on an earlier one only with a point to fork from', () => {
  assert.equal(canFork(claude, false, true), true)
  assert.equal(canFork(claude, false, false), false)
  assert.equal(canFork(claude, true, false), true)
  assert.equal(canFork(agy, false, true), false)
  assert.equal(canFork(agy, true, false), true)
  assert.equal(canFork(codex, true, true), false)
})

test('the new thread agent defaults to an explicit choice first', () => {
  const opencode = { ...blankHarness('opencode'), name: 'OpenCode' }
  assert.equal(defaultAgent('opencode', 'claude', [claude, agy, codex, opencode], machine([{ kind: 'codex' }])), 'opencode')
})

test('a remembered agent is kept only when it is installed on the target machine', () => {
  const opencode = { ...blankHarness('opencode'), name: 'OpenCode' }
  const all = [claude, agy, codex, opencode]
  assert.equal(defaultAgent(undefined, 'codex', all, machine([{ kind: 'codex' }])), 'codex')
  assert.equal(defaultAgent(undefined, 'claude', all, machine([{ kind: 'codex' }])), 'codex')
  assert.equal(defaultAgent(undefined, 'opencode', all, machine([{ kind: 'opencode' }])), 'opencode')
})

test('a remembered agent Corra installs itself is kept on a machine that lacks it, and is no one else’s first choice', () => {
  const all = [agy, codex]
  assert.equal(defaultAgent(undefined, 'antigravity', all, machine([{ kind: 'codex' }])), 'antigravity')
  assert.equal(defaultAgent(undefined, undefined, all, machine([{ kind: 'codex' }])), 'codex')
})

test('a codex-only machine picks codex and an opencode-only machine picks opencode', () => {
  const opencode = { ...blankHarness('opencode'), name: 'OpenCode' }
  const all = [claude, agy, codex, opencode]
  assert.equal(defaultAgent(undefined, undefined, all, machine([{ kind: 'codex' }])), 'codex')
  assert.equal(defaultAgent(undefined, undefined, all, machine([{ kind: 'opencode' }])), 'opencode')
})

test('the first agent is one with a login on the hub, then one that needs none', () => {
  const opencode = { ...blankHarness('opencode'), name: 'OpenCode', installs_itself: true, works_without_login: true }
  const all = [agy, claude, codex, opencode]
  assert.equal(defaultAgent(undefined, undefined, all, undefined, ['claude']), 'claude')
  assert.equal(defaultAgent(undefined, undefined, all, undefined, []), 'opencode')
  assert.equal(defaultAgent(undefined, 'antigravity', all, undefined, ['claude']), 'antigravity')
  assert.equal(defaultAgent(undefined, undefined, all, machine([]), []), 'opencode')
  assert.equal(defaultAgent(undefined, undefined, all, machine([{ kind: 'codex' }]), []), 'codex')
  assert.equal(defaultAgent(undefined, undefined, all, machine([{ kind: 'antigravity' }, { kind: 'opencode' }]), []), 'opencode')
  assert.equal(defaultAgent(undefined, undefined, all, machine([{ kind: 'antigravity', version: '1.6.3' }]), []), 'antigravity')
})

test('an unknown machine falls back to the canonical harness order', () => {
  const opencode = { ...blankHarness('opencode'), name: 'OpenCode' }
  assert.equal(defaultAgent(undefined, undefined, [opencode, codex]), 'opencode')
  assert.equal(defaultAgent(undefined, 'codex', [claude, codex], undefined), 'codex')
  assert.equal(defaultAgent(undefined, undefined, [], undefined), 'claude')
})

test('agents sort in the harness order the hub reports', () => {
  assert.deepEqual([codex, claude, agy].map((h) => h.kind).sort(byHarnessOrder([agy, codex, claude])), ['antigravity', 'codex', 'claude'])
})
