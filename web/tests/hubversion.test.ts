import { test } from 'node:test'
import assert from 'node:assert/strict'
import { runningLine, versionName } from '../src/lib/hubversion.ts'
import type { HubVersion } from '../src/proto/HubVersion.ts'

const hub = (o: Partial<HubVersion>): HubVersion => ({
  version: '2026.11.26-150000-1111111',
  managed: true,
  trial: false,
  previous_too_old: false,
  ...o,
})

test('a hub that has never heard back from the release server is not called up to date', () => {
  assert.doesNotMatch(runningLine(hub({})).text, /up to date/)
  assert.doesNotMatch(runningLine(hub({ checked_at: Date.now() })).text, /up to date/)
  const failed = runningLine(
    hub({ checked_at: Date.now(), check_error: 'http://x/latest/download/VERSION didn’t answer within 8 seconds' }),
  )
  assert.equal(failed.bad, true)
  assert.match(failed.text, /Couldn't check/)
  assert.match(runningLine(hub({ latest: '2026.11.26-150000-1111111', checked_at: Date.now() })).text, /up to date, checked just now/)
})

test('a release name reads as the moment it was built, with its commit', () => {
  const jan2027 = Date.UTC(2027, 0, 5)
  const nov2026 = Date.UTC(2026, 11, 1)
  const v = versionName('2026.11.30-090130-649b136', nov2026, 'UTC', 'en-US')
  assert.equal(v.id, '649b136')
  assert.match(v.when!, /30/)
  assert.match(v.when!, /Nov/)
  assert.match(v.when!, /9:01|09:01/)
  assert.doesNotMatch(v.when!, /2026/)
  assert.match(versionName('2026.11.30-090130-649b136', jan2027, 'UTC', 'en-US').when!, /2026/)
  assert.deepEqual(versionName('dev'), {})
  assert.deepEqual(versionName('2026.11.30-0901-649b136'), {})
})
