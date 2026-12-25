import { test } from 'node:test'
import assert from 'node:assert/strict'
import { occurrences } from '../src/lib/find.ts'

const found = (text: string, query: string) => occurrences(text, query).map(([a, b]) => text.slice(a, b))

test('find ignores case beyond ASCII and maps each match back to the text as written', () => {
  assert.deepEqual(found("L'ÉCOLE est fermée, école, École", 'école'), ['ÉCOLE', 'école', 'École'])
  assert.deepEqual(found('İstanbul, istanbul', 'stanbul'), ['stanbul', 'stanbul'])
  assert.deepEqual(found('İ', 'i'), ['İ'], 'a match inside a letter that lowercases to two should cover the letter')
  assert.deepEqual(found('ΣΊΣΥΦΟΣ', 'σίσυφοσ'), ['ΣΊΣΥΦΟΣ'], 'should fold letter by letter, as the hub does')
  assert.equal(found('aaaa', 'aa').length, 2, 'matches should not overlap, as the hub counts them')
})
