import { test } from 'node:test'
import assert from 'node:assert/strict'
import { errorText } from '../src/lib/action.ts'

test("an error from Desktop's main process reads as the runner's own words", () => {
  const cases: [unknown, string][] = [
    [
      new Error("Error invoking remote method 'corra:runner:pair': Error: Error: the hub refused that pairing code"),
      'the hub refused that pairing code',
    ],
    [
      new Error("Error invoking remote method 'corra:runner:start': Error: For more information, try '--help'."),
      "For more information, try '--help'.",
    ],
    [new Error('Hub URL must use http:// or https://'), 'Hub URL must use http:// or https://'],
    ['the hub is away', 'the hub is away'],
  ]
  for (const [given, want] of cases) assert.equal(errorText(given), want)
})
