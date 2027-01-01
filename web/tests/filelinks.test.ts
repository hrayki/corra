import { test } from 'node:test'
import assert from 'node:assert/strict'
import { fileInCode, fileInHref, leadsNowhere } from '../src/lib/filelinks.ts'

test('files an agent names in code spans and links open at their line', () => {
  for (const [code, path, line] of [
    ['crates/corra-hub/src/ws.rs:1220', 'crates/corra-hub/src/ws.rs', 1220],
    ['web/src/ui/Panel.tsx:40-52', 'web/src/ui/Panel.tsx', 40],
    ['src/main.rs:12:5', 'src/main.rs', 12],
    ['/srv/app/Cargo.toml', '/srv/app/Cargo.toml', undefined],
    ['~/.claude/settings.json', '~/.claude/settings.json', undefined],
    ['Dockerfile', 'Dockerfile', undefined],
    ['.gitignore', '.gitignore', undefined],
  ] as const)
    assert.deepEqual(fileInCode(code), { path, line }, code)
  for (const [href, path, line] of [
    ['web/src/ui/Panel.tsx#L360', 'web/src/ui/Panel.tsx', 360],
    ['src/a%20b.ts:7', 'src/a b.ts', 7],
    ['file:///etc/hosts', '/etc/hosts', undefined],
  ] as const)
    assert.deepEqual(fileInHref(href), { path, line }, href)
})

test('code and links that only look a little like a path are left alone', () => {
  for (const c of ['console.log', 'owner/repo', 'Hub::new', '0.88em', 'v1.2.3', 'git status -s', 'https://example.com/a.js', 'web/src/ui/'])
    assert.equal(fileInCode(c), null, c)
  for (const h of ['https://code.claude.com/docs', 'mailto:a@b.c', '#section', '//cdn.example.com/x.js'])
    assert.equal(fileInHref(h), null, h)
})

test("a link to a subagent's id is plain text, and links to files and threads stay", () => {
  assert.ok(leadsNowhere('ac46f375-4faa-4fa1-b3ed-729936ea3b19'))
  for (const h of ['#/t/ac46f375-4faa-4fa1-b3ed-729936ea3b19', 'ac46f375-4faa-4fa1-b3ed-729936ea3b19/notes.md', 'src/main.rs'])
    assert.ok(!leadsNowhere(h), h)
})
