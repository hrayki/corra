import { test } from 'node:test'
import assert from 'node:assert/strict'
import { splitMarkdownBlocks } from '../src/lib/markdownBlocks.ts'

test('blank lines inside a code block never split it, also while it is still arriving', () => {
  const md = ['First paragraph.', '', '```ts', 'const a = 1', '', 'const b = 2', '```', '', 'Tail paragraph'].join('\n')
  const code = '```ts\nconst a = 1\n\nconst b = 2'
  assert.deepEqual(splitMarkdownBlocks(md), ['First paragraph.', `${code}\n\`\`\``, 'Tail paragraph'])
  assert.deepEqual(splitMarkdownBlocks(`Intro\n\n${code}`), ['Intro', code])
})
