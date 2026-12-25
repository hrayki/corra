import { test } from 'node:test'
import assert from 'node:assert/strict'
import { modelLabel, offered, pickerState } from '../src/lib/choices.ts'
import type { AgentChoices } from '../src/proto/AgentChoices.ts'
import type { Machine } from '../src/proto/Machine.ts'
import type { Choice } from '../src/proto/Choice.ts'
import type { HarnessInfo } from '../src/proto/HarnessInfo.ts'
import { blankHarness } from '../src/lib/harness.ts'

const CLAUDE: HarnessInfo = {
  ...blankHarness('claude'),
  name: 'Claude Code',
  supports_effort: true,
  auto_mode_per_model: true,
  default_model: 'default',
  default_mode: 'default',
  modes: [
    { id: 'default', name: 'Manual', access: 'read' },
    { id: 'acceptEdits', name: 'Accept edits', access: 'edits' },
    { id: 'plan', name: 'Plan', access: 'read' },
    { id: 'auto', name: 'Auto', access: 'reviewed', auto_mode: true },
    { id: 'bypassPermissions', name: 'Bypass Permissions', access: 'full' },
  ],
}
const AGY: HarnessInfo = {
  ...blankHarness('antigravity'),
  name: 'Antigravity',
  supports_effort: true,
  default_mode: 'default',
  modes: [
    { id: 'default', name: 'Default', access: 'read' },
    { id: 'acceptEdits', name: 'Accept edits', access: 'edits' },
    { id: 'plan', name: 'Plan', access: 'read' },
    { id: 'bypassPermissions', name: 'Bypass Permissions', access: 'full' },
  ],
}

const efforts: Choice[] = [
  { id: 'low', name: 'Low' },
  { id: 'medium', name: 'Medium' },
  { id: 'high', name: 'High' },
  { id: 'xhigh', name: 'xHigh' },
  { id: 'max', name: 'Max' },
]
const claude: Choice[] = [
  {
    id: 'default',
    name: 'Default (recommended)',
    hint: 'Sonnet 5.5 · Efficient for routine tasks',
    resolved_model: 'claude-sonnet-5-5',
    supports_auto_mode: true,
    efforts,
  },
  { id: 'sonnet', name: 'Sonnet', resolved_model: 'claude-sonnet-5-5', supports_auto_mode: true, efforts },
  { id: 'opus', name: 'Opus', resolved_model: 'claude-opus-5-5', supports_auto_mode: true, efforts },
  { id: 'haiku', name: 'Haiku', resolved_model: 'claude-haiku-5-5', supports_auto_mode: false, efforts: efforts.slice(0, 3) },
]

test("a thread saved with a full model id shows Claude Code's own name for it", () => {
  const s = pickerState({
    harness: CLAUDE,
    settings: { model: 'claude-opus-5-5', effort: 'xhigh', permission_mode: 'default' },
    models: claude,
  })
  assert.equal(s.model?.id, 'opus')
  assert.equal(s.modelName, 'Opus')
  assert.equal(s.effortName, 'xHigh')
  assert.equal(s.mode.name, 'Manual')
  const sonnet = pickerState({ harness: CLAUDE, settings: { model: 'claude-sonnet-5-5' }, models: claude })
  assert.equal(sonnet.model?.id, 'sonnet')
})

test('before Claude Code has listed its models, a thread shows the id it was saved with', () => {
  const s = pickerState({ harness: CLAUDE, settings: { model: 'claude-opus-5-5', effort: 'high' }, models: [] })
  assert.equal(s.modelName, 'claude-opus-5-5')
  assert.equal(s.effortName, 'High')
  assert.equal(pickerState({ harness: CLAUDE, settings: { model: 'opus', effort: 'xhigh' }, models: [] }).modelName, 'Opus')
  assert.ok(!s.modes.some((m) => m.id === 'auto'))
  assert.equal(pickerState({ harness: CLAUDE, settings: {}, models: [] }).modelName, 'Default')
})

test('a thread on Claude Code’s default shows the model the default runs', () => {
  const s = pickerState({ harness: CLAUDE, settings: {}, models: claude })
  assert.equal(s.model?.id, 'default')
  assert.equal(s.modelName, 'Sonnet')
  assert.equal(pickerState({ harness: CLAUDE, settings: { model: 'default' }, models: claude }).modelName, 'Sonnet')
})

test('auto is offered only with a model that supports it, and settings a model lacks show as what the hub will use', () => {
  const ids = (model: string) => pickerState({ harness: CLAUDE, settings: { model }, models: claude }).modes.map((m) => m.id)
  assert.deepEqual(ids('opus'), ['default', 'acceptEdits', 'plan', 'auto', 'bypassPermissions'])
  assert.deepEqual(ids('haiku'), ['default', 'acceptEdits', 'plan', 'bypassPermissions'])
  const shown = (model: string) => {
    const s = pickerState({ harness: CLAUDE, settings: { model, permission_mode: 'auto', effort: 'max' }, models: claude })
    return [s.mode.name, s.effortName]
  }
  assert.deepEqual(shown('opus'), ['Auto', 'Max'])
  assert.deepEqual(shown('haiku'), ['Accept edits', 'High'])
})

test('a hub that names no default mode still gets a mode to show', () => {
  const older = { ...CLAUDE, default_mode: undefined as unknown as string }
  assert.equal(pickerState({ harness: older, settings: {}, models: [] }).mode.name, 'Manual')
})

test('an Antigravity thread normalizes accept-edits and shows the mode the hub stored, offered or not', () => {
  const modes: Choice[] = [
    { id: 'default', name: 'Default' },
    { id: 'accept-edits', name: 'Accept edits' },
    { id: 'plan', name: 'Plan' },
    { id: 'bypassPermissions', name: 'Bypass permissions' },
  ]
  const accept = pickerState({ harness: AGY, settings: { permission_mode: 'accept-edits' }, models: [], modes, mode: 'plan' })
  assert.equal(accept.mode.id, 'acceptEdits')
  assert.deepEqual(
    accept.modes.map((m) => m.id),
    ['default', 'acceptEdits', 'plan', 'bypassPermissions'],
  )
  const live = pickerState({ harness: AGY, settings: {}, models: [], modes, mode: 'plan' })
  assert.equal(live.mode.id, 'plan')
  const unset = pickerState({ harness: AGY, settings: {}, models: [] })
  assert.equal(unset.mode.name, 'Default')
  const custom = pickerState({ harness: AGY, settings: { permission_mode: 'docs' }, models: [], modes })
  assert.deepEqual(custom.mode, { id: 'docs', name: 'docs' })
})

test("an agent's model id reads as its family and version", () => {
  assert.equal(modelLabel('claude-haiku-5-5'), 'Haiku 5.5')
  assert.equal(modelLabel('claude-opus-5'), 'Opus 5')
  assert.equal(modelLabel('haiku'), 'Haiku')
  assert.equal(modelLabel(undefined), undefined)
})

test('a thread with no effort set shows none instead of guessing one', () => {
  const s = pickerState({ harness: CLAUDE, settings: { model: 'opus' }, models: claude })
  assert.equal(s.effort, undefined)
  assert.equal(s.effortName, '')
})

test('a harness without effort levels shows no effort, and its own modes come first', () => {
  const opencode: HarnessInfo = {
    ...blankHarness('opencode'),
    name: 'OpenCode',
    default_mode: 'build',
    modes: [
      { id: 'build', name: 'Build', access: 'unchecked' },
      { id: 'plan', name: 'Plan', access: 'unchecked' },
      { id: 'bypassPermissions', name: 'Bypass permissions', access: 'full' },
    ],
  }
  const s = pickerState({ harness: opencode, settings: {}, models: [], model: 'opencode/big-pickle' })
  assert.equal(s.effortName, '')
  assert.deepEqual(
    s.modes.map((m) => m.id),
    ['build', 'plan', 'bypassPermissions'],
  )
  assert.equal(s.mode.id, 'build')
  assert.equal(s.modelName, 'opencode/big-pickle')
})

test('a model from a newer agent is offered in every thread, except where the agent can’t be updated', () => {
  const opus = (resolved_model: string) => ({ id: 'opus', name: 'Opus', resolved_model })
  const mine = { id: 'mine', name: 'Mine' }
  const all: AgentChoices[] = [
    { agent: 'claude', version: '2.1.10', models: [opus('claude-opus-5-6')], modes: [] },
    { agent: 'claude', version: '2.1.9', models: [opus('claude-opus-5-5')], modes: [] },
  ]
  const on = (update?: object) => ({ info: { agents: [{ kind: 'claude', version: '2.1.9', update }] } }) as unknown as Machine
  const old = { version: '2.1.9', model: 'claude-opus-5-5', models: [opus('claude-opus-5-5'), mine] }
  assert.deepEqual(offered(all, 'claude', on(), old).models, [opus('claude-opus-5-6'), mine])
  assert.deepEqual(offered(all, 'claude', on()).models, [opus('claude-opus-5-6')])
  const theirs = on({ state: 'outdated', latest: '2.1.10' })
  assert.deepEqual(offered(all, 'claude', theirs, old).models, old.models)
  assert.deepEqual(offered(all, 'claude', theirs).models, [opus('claude-opus-5-5')])
  assert.deepEqual(offered([], 'claude', on(), old).models, old.models)
})

test('a thread calls its model what the newest list calls it, also on a machine that sleeps', () => {
  const opus = (name: string) => ({ id: 'opus', name, resolved_model: 'claude-opus-5' })
  const all: AgentChoices[] = [{ agent: 'claude', version: '2.1.10', models: [opus('Opus 5.6')], modes: [] }]
  const asleep = { status: 'asleep', info: { agents: [{ kind: 'claude', version: '2.1.10' }] } } as unknown as Machine
  const list = offered(all, 'claude', asleep, { model: 'claude-opus-5', models: [opus('Opus 5.5')] })
  for (const model of ['opus', 'claude-opus-5', undefined]) {
    const s = pickerState({
      harness: { ...CLAUDE, default_model: undefined },
      settings: { model },
      models: list.models!,
      model: list.model,
    })
    assert.equal(s.modelName, 'Opus 5.6')
  }
})

test('an effort has one name whatever its agent calls it', () => {
  const models = [
    {
      id: 'gpt',
      name: 'GPT',
      efforts: [
        { id: 'low', name: 'Fast responses' },
        { id: 'persistent', name: 'Keep working' },
      ],
    },
  ]
  const s = pickerState({ harness: CLAUDE, settings: { model: 'gpt', effort: 'persistent' }, models })
  assert.deepEqual(
    s.efforts.map((e) => e.name),
    ['Low', 'Persistent'],
  )
  assert.equal(s.effortName, 'Persistent')
})
