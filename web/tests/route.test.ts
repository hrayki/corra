import { test } from 'node:test'
import assert from 'node:assert/strict'
import { href, parse, type Route } from '../src/lib/route.ts'

test('every app link opens the page it was built for', () => {
  const id = '01a25d29-c65a-77a7-b629-abb83031ad2e'
  const routes: Route[] = [
    { kind: 'home' },
    { kind: 'thread', id },
    { kind: 'project', id },
    { kind: 'settings' },
    { kind: 'settings', page: 'machines' },
    { kind: 'settings', page: 'agents', skill: 'code-review', file: 'scripts/check.sh' },
    { kind: 'new' },
    { kind: 'new', project: 'my app/v2 #1' },
    { kind: 'new-project' },
    { kind: 'import' },
    { kind: 'import', machine: id },
    { kind: 'usage' },
    { kind: 'pair', code: 'AB12-CD34' },
  ]
  const plain = (r: Route) => JSON.parse(JSON.stringify(r)) as Route
  for (const r of routes) assert.deepEqual(plain(parse(href(r))), r, href(r))
})

test('a link the app does not know opens the home page', () => {
  assert.deepEqual(parse('#/nowhere'), { kind: 'home' })
  assert.deepEqual(parse(''), { kind: 'home' })
})
