import { test } from 'node:test'
import assert from 'node:assert/strict'
import { clampScroll, rangeOf, scrollFor, stackSpans, totalOf } from '../src/lib/virtual.ts'

test('spans stack variable heights and total the list', () => {
  const spans = stackSpans(['a', 'b', 'c'], (key, index) => {
    if (key === 'a') return 40
    if (key === 'b') return 0
    return 85.5 + index
  })
  assert.deepEqual(spans, [
    { key: 'a', top: 0, size: 40 },
    { key: 'b', top: 40, size: 0 },
    { key: 'c', top: 40, size: 87.5 },
  ])
  assert.equal(totalOf(spans), 127.5)
  assert.equal(totalOf([]), 0)
})

test('the visible range includes overscan around the viewport and stops at the ends', () => {
  const spans = stackSpans(['a', 'b', 'c', 'd'], () => 50)
  assert.deepEqual(rangeOf(spans, 0, 100, 25), [0, 3])
  assert.deepEqual(rangeOf(spans, 100, 50, 0), [2, 3])
  assert.deepEqual(rangeOf(spans, 1000, 100, 25), [4, 4])
  assert.deepEqual(rangeOf([], 0, 100, 25), [0, 0])
})

test('scrolling an item into view moves only when it is clipped and keeps tall items at the top', () => {
  const spans = stackSpans(['a', 'b', 'c'], () => 50)
  assert.equal(scrollFor(spans[1], 0, 100), 0)
  assert.equal(scrollFor(spans[2], 0, 100), 50)
  assert.equal(scrollFor(spans[0], 60, 100), 0)
  assert.equal(scrollFor({ key: 'tall', top: 100, size: 300 }, 150, 100), 100)
  assert.equal(scrollFor({ key: 'tall', top: 100, size: 300 }, 0, 100), 100)
  assert.equal(clampScroll(50, 400, 100), 50)
  assert.equal(clampScroll(-10, 400, 100), 0)
  assert.equal(clampScroll(500, 400, 100), 300)
  assert.equal(clampScroll(50, 20, 100), 0)
})
