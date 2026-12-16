import { test } from 'node:test'
import assert from 'node:assert/strict'
import { agentInfo } from '../src/lib/agents.ts'
import type { ItemView } from '../src/lib/timeline.ts'

const call = (input: Record<string, unknown>, status: string, output?: string, at = 1000, ended?: number): ItemView =>
  ({
    id: 'toolu_1',
    body: {
      type: 'tool_call',
      name: 'Agent',
      input,
      subagent: {
        description: input.description ?? 'Agent',
        prompt: input.prompt ?? '',
        kind: input.subagent_type,
        model: input.model,
        effort: input.effort,
        background: input.run_in_background === true,
      },
      status,
      output: output === undefined ? null : { text: output, is_error: false, images: [] },
    },
    done: status !== 'running',
    at,
    ended,
  }) as unknown as ItemView
const said = (id: string, text: string, at: number): ItemView =>
  ({ id, parent: 'toolu_1', body: { type: 'agent_message', text }, done: true, at }) as unknown as ItemView

test('a background agent runs until Claude Code reports how it ended, and that ending is what the row says', () => {
  const launched = call({ description: 'Watch logs', run_in_background: true }, 'completed', 'Async agent launched successfully.')
  const step = said('m1', 'Reading the logs', 2000)
  assert.equal(agentInfo(launched, [step], ['toolu_1'], 60_000).state, 'running')
  const stopped = agentInfo(launched, [step, said('task:a', 'Background agent stopped: Watch logs', 9000)], [], 60_000)
  assert.equal(stopped.state, 'stopped')
  assert.equal(stopped.ended, 9000)
  const done = agentInfo(launched, [step, said('task:a', 'Background agent completed: No errors in the last hour.', 9000)], [], 60_000)
  assert.deepEqual([done.state, done.result], ['done', 'No errors in the last hour.'])
})

test('a background agent resumed after it finished shows as working, not with its old result', () => {
  const launched = call({ description: 'Build harness', run_in_background: true }, 'completed', 'Async agent launched successfully.')
  const first = said('task:a', 'Background agent completed: The harness is built.', 9000)
  assert.equal(agentInfo(launched, [first], [], 60_000).state, 'done')
  const resumed = agentInfo(launched, [first, said('m2', 'Reading the recording', 70_000)], ['toolu_1'], 80_000)
  assert.deepEqual([resumed.state, resumed.result, resumed.ended], ['running', undefined, undefined])
})

test('structured task_result sets background agent state and summary without regex scraping', () => {
  const launched = call({ description: 'Run suite', run_in_background: true }, 'completed')
  const structured = {
    id: 'task:b',
    parent: 'toolu_1',
    body: { type: 'task_result', status: 'failed', summary: '2 tests failed', text: 'Background agent failed: 2 tests failed' },
    done: true,
    at: 8000,
  } as unknown as ItemView
  const info = agentInfo(launched, [structured], [], 60_000)
  assert.deepEqual([info.state, info.result, info.ended], ['failed', '2 tests failed', 8000])
})

test('a background agent whose session went away no longer shows as working', () => {
  const launched = call({ description: 'Watch logs', run_in_background: true }, 'completed', 'Async agent launched successfully.')
  assert.equal(agentInfo(launched, [], [], 60_000).state, 'stopped')
  assert.equal(agentInfo(launched, [], [], 3_000).state, 'running', 'a just-launched agent flickered to stopped')
})

test("a finished agent's result leaves out Claude Code's note on how to message it", () => {
  const a = agentInfo(
    call(
      { description: 'Explore', subagent_type: 'Explore' },
      'completed',
      "Found it.\n\nagentId: a42 (use SendMessage with to: 'a42' to continue this agent)\n<usage>total_tokens: 4</usage>",
      1000,
      5000,
    ),
    [],
    undefined,
    9000,
  )
  assert.deepEqual([a.state, a.result, a.kind, a.ended], ['done', 'Found it.', 'Explore', 5000])
})

test('an agent Claude Code ran in the background without being asked is not done when its launch returns', () => {
  const receipt = 'Async agent launched successfully. (This tool result is internal metadata — never quote it.)\nagentId: a1'
  const launched = call({ description: 'Research titles' }, 'completed', receipt)
  const running = agentInfo(launched, [], ['toolu_1'], 60_000)
  assert.deepEqual([running.state, running.background, running.result], ['running', true, undefined])
  const done = agentInfo(launched, [said('task:a', 'Background agent completed: Titles researched.', 9000)], [], 60_000)
  assert.deepEqual([done.state, done.result], ['done', 'Titles researched.'])
})

test("an agent's details come from what Claude Code reported, over what the call asked for", () => {
  const launched = call({ description: 'Check logs', model: 'haiku', effort: 'high' }, 'completed', 'Started.')
  const meta = {
    id: 'agent:toolu_1',
    parent: 'toolu_1',
    body: { type: 'agent_info', background: true, model: 'claude-haiku-5-5', kind: 'Explore', tokens: 48000, tool_uses: 12 },
    done: true,
    at: 1500,
  } as unknown as ItemView
  const info = agentInfo(launched, [meta, said('m1', 'Reading', 2000)], ['toolu_1'], 60_000)
  assert.deepEqual(
    [info.state, info.background, info.model, info.kind, info.effort, info.tokens, info.tools, info.latest?.id],
    ['running', true, 'claude-haiku-5-5', 'Explore', 'high', 48000, 12, 'm1'],
  )
})
