import { test } from 'node:test'
import assert from 'node:assert/strict'
import { agentChanges, newerAgent, wantsYou } from '../src/lib/agentupdates.ts'
import type { Machine } from '../src/proto/Machine.ts'
import type { AgentAvailability } from '../src/proto/AgentAvailability.ts'

const names = [
  { kind: 'claude' as const, name: 'Claude Code' },
  { kind: 'codex' as const, name: 'Codex' },
]

const machine = (id: string, status: Machine['status'], ...agents: AgentAvailability[]) =>
  ({ id, name: id, status, info: { agents } }) as unknown as Machine

const claude = (version: string, rest: Partial<AgentAvailability> = {}): AgentAvailability => ({ kind: 'claude', version, ...rest })

test('one machine learning of a release shows every machine that is behind it', () => {
  const found = agentChanges(
    [
      machine('fresh', 'connected', claude('2.1.10', { latest: '2.1.10' })),
      machine('behind', 'connected', claude('2.1.9', { latest: '2.1.9' })),
      machine('asleep', 'asleep', claude('2.1.8')),
      machine('gone', 'destroyed', claude('2.1.8')),
      machine('laptop', 'connected', claude('2.1.7', { update: { state: 'outdated', latest: '2.1.9' }, latest: '2.1.9' })),
    ],
    names,
  )
  assert.deepEqual(
    found.map((c) => [c.on, c.state, c.to, wantsYou(c)]),
    [
      ['behind', 'ready', '2.1.10', false],
      ['asleep', 'away', '2.1.10', false],
      ['laptop', 'ready', '2.1.10', true],
    ],
  )
})

test('a failed update stays until the machine has that version', () => {
  const failed = { state: 'failed' as const, to: '2.1.10', error: 'no space left' }
  const at = (version: string) => agentChanges([machine('m', 'connected', claude(version, { update: failed, latest: '2.1.10' }))], names)
  assert.deepEqual(
    at('2.1.9').map((c) => [c.state, c.error, wantsYou(c)]),
    [['failed', 'no space left', true]],
  )
  assert.deepEqual(at('2.1.10'), [])
})

test('versions compare by number, and an unreadable one counts as old', () => {
  assert.equal(newerAgent('2.1.10', '2.1.9'), true)
  assert.equal(newerAgent('2.1.9', '2.1.10'), false)
  assert.equal(newerAgent('2.1', '2.1.0'), false)
  assert.equal(newerAgent('2.1.1', 'nightly'), true)
  assert.equal(newerAgent('nightly', '2.1.1'), false)
})
