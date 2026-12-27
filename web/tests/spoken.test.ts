import { test } from 'node:test'
import assert from 'node:assert/strict'
import { PIECE, Spoken, continued, joined } from '../src/lib/spoken.ts'

const said = (start: number, settled: string, settled_to: number, rest = '') => ({ dictation: 'd', start, settled, settled_to, rest })
const sound = (from: number, n: number) => Int16Array.from({ length: n }, (_, i) => (from + i) % 30_000)

function hear(s: Spoken, from: number, pieces: number) {
  for (let i = 0; i < pieces; i++) s.hear(sound(from + i * PIECE, PIECE))
}

function sent(s: Spoken) {
  const out = []
  for (let p = s.next(); p; p = s.next()) {
    assert.deepEqual([...p.pcm], [...sound(p.from, p.pcm.length)])
    out.push([p.from / PIECE, p.pcm.length / PIECE, p.last])
  }
  return out
}

test('after a dropped connection the sound goes again from the last words the hub settled', () => {
  const s = new Spoken()
  hear(s, 0, 2)
  assert.deepEqual(sent(s), [[0, 2, false]])
  s.take(said(0, 'One two.', PIECE * 1.5, ' three'))
  hear(s, PIECE * 2, 1)
  s.again()
  assert.deepEqual(sent(s), [[1.5, 1.5, false]])
  s.take(said(0, 'One two.', PIECE * 1.5, ' three four'))
  assert.equal(s.text(), 'One two. three four')
})

test('a hub that restarted carries on from what was settled, without losing or repeating words', () => {
  const s = new Spoken()
  hear(s, 0, 4)
  sent(s)
  s.take(said(0, 'One two.', PIECE * 2, ' three'))
  s.again()
  assert.deepEqual(sent(s), [[2, 2, false]])
  s.take(said(PIECE * 2, '', PIECE * 2, ''))
  assert.equal(s.text(), 'One two.')
  s.take(said(PIECE * 2, 'Three four.', PIECE * 4))
  s.finish()
  assert.deepEqual(sent(s), [[4, 0, true]])
  assert.equal(s.text(), 'One two. Three four.')
})

test('dictated words join what is typed the way it reads', () => {
  assert.equal(joined('Please', 'open it.'), 'Please open it.')
  assert.equal(joined('Done.\n', 'Next.'), 'Done.\nNext.')
  assert.equal(joined('\u4f60\u597d\u3002', '\u4e16\u754c'), '\u4f60\u597d\u3002\u4e16\u754c')
  assert.equal(continued('Please', 'Rename it.'), 'rename it.')
  assert.equal(continued('Please ', "I'd like OrbitCache."), "I'd like OrbitCache.")
  assert.equal(continued('Please ', 'OrbitCache is wrong.'), 'OrbitCache is wrong.')
  assert.equal(continued('Done.', 'Rename it.'), 'Rename it.')
})
