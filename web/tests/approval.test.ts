import { test } from 'node:test'
import assert from 'node:assert/strict'
import { approvalBody, approvalHeading } from '../src/lib/approval.ts'

test('an approval always shows what the agent asked for', () => {
  const url = 'http://127.0.0.1:18767/#/t/1'
  const cases: [string, Record<string, string>][] = [
    ['acp:other', { title: 'Open local app in browser' }],
    ['acp:other', { title: 'A'.repeat(90) }],
    ['Navigate browser', { title: 'Navigate browser', url, toolSummary: 'Open thread' }],
  ]
  for (const [tool, input] of cases) {
    const heading = approvalHeading(tool, input)
    const shown = `${heading}\n${approvalBody(input, { verb: tool, detail: '' }, heading)}`
    for (const value of Object.values(input)) assert.ok(shown.includes(value), `${value} is missing from ${shown}`)
  }
})
