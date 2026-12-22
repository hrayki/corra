import { test } from 'node:test'
import assert from 'node:assert/strict'
import { appStanding, hubStanding, isNewer, versionName } from '../src/lib/hubversion.ts'
import type { UpdateState } from '../src/lib/bridge.ts'
import type { HubVersion } from '../src/proto/HubVersion.ts'

const hub = (o: Partial<HubVersion>): HubVersion => ({
  version: '2026.11.26-150000-1111111',
  managed: true,
  trial: false,
  previous_too_old: false,
  ...o,
})

test('nothing is called up to date before the release server has answered', () => {
  const checked = { latest: '2026.11.26-150000-1111111', checked_at: Date.now() }
  const app = (status: UpdateState['status']): UpdateState => ({ status, currentVersion: 'v0.17.0' })
  for (const i of [hub({}), hub({ checked_at: Date.now() }), hub({ ...checked, check_error: 'no answer' }), hub({ managed: false })])
    assert.doesNotMatch(hubStanding(i, false).text, /up to date/i)
  assert.doesNotMatch(hubStanding(hub(checked), true).text, /up to date/i)
  assert.equal(hubStanding(hub(checked), false).text, 'Up to date')
  for (const u of [null, app('idle'), app('checking'), app('error')]) assert.doesNotMatch(appStanding(u).text, /up to date/i)
  assert.equal(appStanding(app('up_to_date')).text, 'Up to date')
})

test('an update that failed to start is not offered as a fresh one', () => {
  const update = 'v0.18.0'
  const failed = { version: update, reason: 'it stopped', at: 1, log: [], newer_database: false }
  assert.equal(hubStanding(hub({ update }), false).text, 'v0.18.0 is available')
  assert.equal(hubStanding(hub({ update, failed }), false).text, 'Its last update failed')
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

test('a SemVer version shows as itself and orders after date versions', () => {
  assert.deepEqual(versionName('v0.13.0'), { when: 'v0.13.0' })
  assert.deepEqual(versionName('v0.13.0-rc.1'), { when: 'v0.13.0-rc.1' })
  assert.equal(isNewer('v0.13.0', '2026.12.18-120000-655892c'), true)
  assert.equal(isNewer('2026.12.18-120000-655892c', 'v0.13.0'), false)
  assert.equal(isNewer('v0.10.0', 'v0.9.0'), true)
  assert.equal(isNewer('v0.9.0', 'v0.10.0'), false)
  assert.equal(isNewer('v0.13.0-rc.1', 'v0.13.0'), false)
  assert.equal(isNewer('v0.13.0', 'v0.13.0-rc.1'), true)
  assert.equal(isNewer('v0.13.0+build.2', 'v0.13.0+build.1'), false)
  assert.equal(isNewer('v0.13.0', 'dev'), true)
})
