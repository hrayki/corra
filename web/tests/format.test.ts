import { test } from 'node:test'
import assert from 'node:assert/strict'
import { dayKey, dayLabel, waited } from '../src/lib/format.ts'

test('dayLabel names today, yesterday, and earlier dates cleanly', () => {
  const now = new Date(2026, 10, 28, 14, 0, 0).getTime()
  const todayMorning = new Date(2026, 10, 28, 8, 15, 0).getTime()
  const yesterdayEvening = new Date(2026, 10, 27, 23, 55, 0).getTime()
  const lastMonth = new Date(2026, 9, 15, 12, 0, 0).getTime()
  const lastYear = new Date(2025, 4, 3, 12, 0, 0).getTime()

  assert.equal(dayLabel(todayMorning, now), 'Today')
  assert.equal(dayLabel(yesterdayEvening, now), 'Yesterday')
  assert.notEqual(dayKey(todayMorning), dayKey(yesterdayEvening))
  assert.equal(dayLabel(lastMonth, now, 'en-US'), 'Oct 15')
  assert.equal(dayLabel(lastYear, now, 'en-US'), 'May 3, 2025')
})

test('waited shows one whole unit, rounded down', () => {
  const s = 1000
  assert.equal(waited(0), '0s')
  assert.equal(waited(59 * s), '59s')
  assert.equal(waited((3 * 60 + 51) * s), '3m')
  assert.equal(waited((2 * 3600 + 59 * 60) * s), '2h')
  assert.equal(waited(47 * 3600 * s), '1d')
})
