import { test } from 'node:test'
import assert from 'node:assert/strict'
import { MAIN, seatIn, seatsOf } from '../src/lib/accounts.ts'
import type { AgentAccount } from '../src/proto/AgentAccount.ts'
import type { HarnessInfo } from '../src/proto/HarnessInfo.ts'

const harness = (kind: 'claude' | 'codex', name: string) => ({ kind, name }) as HarnessInfo
const account = (id: string, agent: 'claude' | 'codex', ready = true): AgentAccount => ({ id, agent, name: id, key: 'k', ready })

test('every agent comes with its accounts, and a removed one says so', () => {
  const seats = seatsOf(
    [harness('claude', 'Claude Code'), harness('codex', 'Codex')],
    [account('Work', 'codex'), account('Home', 'claude', false)],
  )
  assert.deepEqual(
    seats.map((s) => [s.label, s.ready]),
    [
      ['Claude Code', true],
      ['Claude Code · Home', false],
      ['Codex', true],
      ['Codex · Work', true],
    ],
  )
  assert.equal(seatIn(seats, 'claude', {}).account, MAIN)
  assert.equal(seatIn(seats, 'codex', { account: 'Work' }).label, 'Codex · Work')
  assert.equal(seatIn(seats, 'claude', { account: 'Work' }).name, 'Removed account')
})
