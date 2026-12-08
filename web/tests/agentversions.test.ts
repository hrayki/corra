import { test } from 'node:test'
import assert from 'node:assert/strict'
import { agentVersions } from '../src/lib/agentversions.ts'
import type { Machine } from '../src/proto/Machine.ts'
import type { AgentAvailability } from '../src/proto/AgentAvailability.ts'

const machine = (status: Machine['status'], agents: AgentAvailability[]) => ({ status, info: { agents } }) as unknown as Machine
const versions = (m: Machine) => agentVersions(m, known)
const known = [
  { kind: 'claude' as const, name: 'Claude Code' },
  { kind: 'antigravity' as const, name: 'Antigravity' },
]

test('each agent shows its version, and what its update is doing while the machine is awake', () => {
  const agents: AgentAvailability[] = [
    { kind: 'claude', version: '2.1.330', update: { state: 'updating', to: '2.1.332' } },
    { kind: 'antigravity', version: '1.5.18', update: { state: 'failed', to: '1.5.20', error: 'No space left on device' } },
  ]
  assert.deepEqual(versions(machine('connected', agents)), [
    { name: 'Claude Code 2.1.330', note: 'updating to 2.1.332' },
    { name: 'Antigravity 1.5.18', note: 'update failed', failed: true, title: 'No space left on device' },
  ])
  assert.deepEqual(
    versions(machine('asleep', agents)).map((v) => v.note),
    [undefined, 'update failed'],
  )
})

test('an agent that is not installed is left out, and one the user installed only says a newer one is out', () => {
  const agents: AgentAvailability[] = [
    { kind: 'claude', version: '2.1.300', update: { state: 'outdated', latest: '2.1.332' } },
    { kind: 'antigravity' },
  ]
  const shown = versions(machine('connected', agents))
  assert.equal(shown.length, 1)
  assert.equal(shown[0].note, '2.1.332 is out')
})
