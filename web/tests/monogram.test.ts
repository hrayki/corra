import { test } from 'node:test'
import assert from 'node:assert/strict'
import { monograms } from '../src/lib/monogram.ts'

test('no two projects share their letters, whatever they are called', () => {
  const names = ['ab', 'abcd', 'corra', 'corra-site', 'two-words', 'x', 'X', '日本語', '🚀', '...', 'aa', 'aaa', 'aaaa', 'aaaaa']
  const marks = monograms(names)
  assert.equal(new Set(marks.values()).size, names.length)
  assert.deepEqual(
    ['ab', 'abcd', 'corra', 'corra-site', 'two-words', 'x', '日本語'].map((n) => marks.get(n)),
    ['Ab', 'Ac', 'Co', 'Cs', 'Tw', 'X', '日本'],
  )
})

test('a project keeps its letters when the list comes in another order', () => {
  const names = ['abcd', 'ab', 'north', 'nile']
  assert.deepEqual([...monograms(names)].sort(), [...monograms([...names].reverse())].sort())
})
