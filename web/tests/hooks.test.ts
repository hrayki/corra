import { test } from 'node:test'
import assert from 'node:assert/strict'
import path from 'node:path'
import { readdirSync, readFileSync, statSync } from 'node:fs'

const src = path.resolve(import.meta.dirname, '..', 'src')

const EXPECTED = [
  'agent-message',
  'art',
  'button',
  'changes-panel',
  'chat',
  'code-block',
  'command-palette',
  'composer',
  'content',
  'dialog',
  'facts',
  'files-panel',
  'header',
  'input',
  'menu',
  'project-card',
  'project-icon',
  'scene',
  'side-panel',
  'sidebar',
  'terminal-panel',
  'thread-card',
  'thread-row',
  'timeline',
  'tool-call',
  'user-message',
]

function files(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const p = path.join(dir, name)
    return statSync(p).isDirectory() ? files(p) : /\.(tsx?|css)$/.test(name) ? [p] : []
  })
}

function hooksInSource(): Set<string> {
  const source = files(src)
    .map((p) => readFileSync(p, 'utf8'))
    .join('\n')
  const found = new Set<string>()
  for (const m of source.matchAll(/data-ui="([a-z0-9-]+)"/g)) found.add(m[1])
  for (const m of source.matchAll(/dataset\.ui\s*=\s*'([a-z0-9-]+)'/g)) found.add(m[1])
  return found
}

test('every theme hook is in the app and listed here', () => {
  assert.deepEqual([...hooksInSource()].sort(), [...EXPECTED].sort())
})

test('thread rows expose selected and hover states', () => {
  const sidebar = readFileSync(path.join(src, 'ui', 'Sidebar.tsx'), 'utf8')
  assert.match(sidebar, /data-ui="thread-row"[\s\S]*?data-selected=/)
  const css = readFileSync(path.join(src, 'index.css'), 'utf8')
  assert.match(css, /\[data-ui='thread-row'\][^{]*:hover/)
})
