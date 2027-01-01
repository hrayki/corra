import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import path from 'node:path'
import { linesChanged } from '../src/lib/steps.ts'

const cases: { says: string; input: Record<string, never>; added: number | null; removed: number | null }[] = JSON.parse(
  readFileSync(path.join(import.meta.dirname, '../../crates/corra-core/testdata/changed.json'), 'utf8'),
)

test('an edit counts its changed lines, whichever agent made it', () => {
  for (const c of cases) {
    const n = linesChanged(c.input)
    assert.deepEqual([n?.added ?? null, n?.removed ?? null], [c.added, c.removed], c.says)
  }
})
