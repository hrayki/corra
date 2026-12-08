import { test } from 'node:test'
import assert from 'node:assert/strict'
import { fitPick, modelLabel, pickerState } from '../src/lib/choices.ts'
import type { Choice } from '../src/proto/Choice.ts'
import type { AgentSettings } from '../src/proto/AgentSettings.ts'
import type { HarnessInfo } from '../src/proto/HarnessInfo.ts'
import { blankHarness } from '../src/lib/harness.ts'

const CLAUDE: HarnessInfo = {
  ...blankHarness('claude'),
  name: 'Claude Code',
  supports_effort: true,
  auto_mode_per_model: true,
  default_model: 'default',
  modes: [
    { id: 'default', name: 'Manual' },
    { id: 'acceptEdits', name: 'Accept edits' },
    { id: 'plan', name: 'Plan' },
    { id: 'auto', name: 'Auto' },
    { id: 'bypassPermissions', name: 'Bypass Permissions' },
  ],
}
const AGY: HarnessInfo = {
  ...blankHarness('antigravity'),
  name: 'Antigravity',
  supports_effort: true,
  modes: [
    { id: 'default', name: 'Default' },
    { id: 'acceptEdits', name: 'Accept edits' },
    { id: 'plan', name: 'Plan' },
    { id: 'bypassPermissions', name: 'Bypass Permissions' },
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

test('auto is offered only with a model that supports it, and a thread in auto still says so', () => {
  const ids = (model: string) => pickerState({ harness: CLAUDE, settings: { model }, models: claude }).modes.map((m) => m.id)
  assert.deepEqual(ids('opus'), ['default', 'acceptEdits', 'plan', 'auto', 'bypassPermissions'])
  assert.deepEqual(ids('haiku'), ['default', 'acceptEdits', 'plan', 'bypassPermissions'])
  const s = pickerState({ harness: CLAUDE, settings: { model: 'haiku', permission_mode: 'auto' }, models: claude })
  assert.equal(s.mode.name, 'Auto')
})

test('an Antigravity thread normalizes accept-edits, offers bypassPermissions, and falls back for unsupported modes', () => {
  const modes: Choice[] = [
    { id: 'default', name: 'Default' },
    { id: 'accept-edits', name: 'Accept edits' },
    { id: 'plan', name: 'Plan' },
  ]
  const accept = pickerState({ harness: AGY, settings: { permission_mode: 'accept-edits' }, models: [], modes, mode: 'plan' })
  assert.equal(accept.mode.id, 'acceptEdits')
  assert.deepEqual(
    accept.modes.map((m) => m.id),
    ['default', 'acceptEdits', 'plan', 'bypassPermissions'],
  )

  const bypass = pickerState({ harness: AGY, settings: { permission_mode: 'bypassPermissions' }, models: [], modes, mode: 'plan' })
  assert.equal(bypass.mode.id, 'bypassPermissions')

  const unsupported = pickerState({ harness: AGY, settings: { permission_mode: 'auto' }, models: [], modes, mode: 'plan' })
  assert.equal(unsupported.mode.id, 'plan')
})

test("an agent's model id reads as its family and version", () => {
  assert.equal(modelLabel('claude-haiku-5-5'), 'Haiku 5.5')
  assert.equal(modelLabel('claude-opus-5'), 'Opus 5')
  assert.equal(modelLabel('haiku'), 'Haiku')
  assert.equal(modelLabel(undefined), undefined)
})

test('a pick fits what the agent offers where the thread starts', () => {
  const cases: { name: string; settings: AgentSettings; models: Choice[]; want: AgentSettings }[] = [
    {
      name: 'a model and mode on offer stay',
      settings: { model: 'opus', effort: 'max', permission_mode: 'auto' },
      models: claude,
      want: { model: 'opus', effort: 'max', permission_mode: 'auto' },
    },
    {
      name: "a model that isn't offered falls back to the agent's default",
      settings: { model: 'claude-opus-4-1', effort: 'high', permission_mode: 'plan' },
      models: claude,
      want: { effort: 'high', permission_mode: 'plan' },
    },
    {
      name: "Auto on a model without it falls back to the agent's default mode, and the effort to the nearest below",
      settings: { model: 'haiku', effort: 'max', permission_mode: 'auto' },
      models: claude,
      want: { model: 'haiku', effort: 'high' },
    },
    {
      name: 'with nothing known about the agent yet the pick stays as it is',
      settings: { model: 'opus', effort: 'max', permission_mode: 'auto' },
      models: [],
      want: { model: 'opus', effort: 'max', permission_mode: 'auto' },
    },
    {
      name: 'the old name of Accept edits still counts as on offer',
      settings: { permission_mode: 'accept-edits' },
      models: claude,
      want: { permission_mode: 'accept-edits' },
    },
  ]
  for (const c of cases) assert.deepEqual(fitPick({ harness: CLAUDE, settings: c.settings, models: c.models }), c.want, c.name)
})

test('a harness without effort levels shows no effort, and its own modes come first', () => {
  const opencode: HarnessInfo = {
    ...blankHarness('opencode'),
    name: 'OpenCode',
    modes: [
      { id: 'build', name: 'Build' },
      { id: 'plan', name: 'Plan' },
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
