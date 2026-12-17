import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  MAX_BYTES,
  MAX_TOTAL_BYTES,
  checkSkillSize,
  checkTotalSize,
  editText,
  encodeBytes,
  filePath,
  groupSkills,
  textFile,
  viewFile,
  viewFiles,
  type PickedFile,
} from '../src/lib/skills.ts'

const file = (path: string, text: string): PickedFile => ({ path, bytes: new TextEncoder().encode(text) })
const decoded = (data: string) => new TextDecoder().decode(Uint8Array.from(atob(data), (c) => c.charCodeAt(0)))

test('a picked folder of skills becomes one skill per folder with a SKILL.md', () => {
  const skills = groupSkills([
    file('skills/ui/SKILL.md', '---\nname: ui\n---\nLook at it.'),
    file('skills/ui/references/critique.md', 'Squint.'),
    file('skills/ui/scripts/run', '#!/bin/sh\nexec node shots.mjs\n'),
    file('skills/ui/node_modules/x/index.js', 'junk'),
    file('skills/.DS_Store', 'junk'),
    file('skills/review/SKILL.md', 'Review it.'),
    file('skills/notes/todo.md', 'not a skill'),
  ])
  assert.deepEqual(
    skills.map((s) => [s.name, s.files.map((f) => f.path)]),
    [
      ['ui', ['SKILL.md', 'references/critique.md', 'scripts/run']],
      ['review', ['SKILL.md']],
    ],
  )
  const ui = skills[0].files
  assert.deepEqual(
    ui.map((f) => f.executable),
    [false, false, true],
  )
  assert.equal(decoded(ui[1].data), 'Squint.')
})

test('one picked skill folder keeps its own name', () => {
  const [s] = groupSkills([file('code-review/SKILL.md', 'x'), file('code-review/checklist.md', 'y')])
  assert.equal(s.name, 'code-review')
  assert.deepEqual(
    s.files.map((f) => f.path),
    ['SKILL.md', 'checklist.md'],
  )
})

test('loose files take their name from SKILL.md, or are refused without one', () => {
  const [s] = groupSkills([file('SKILL.md', '---\nname: "deploy"\ndescription: Ship it\n---\n'), file('steps.md', '1.')])
  assert.equal(s.name, 'deploy')
  assert.throws(() => groupSkills([file('SKILL.md', 'no frontmatter')]), /Pick the folder/)
  assert.throws(() => groupSkills([file('docs/readme.md', 'x')]), /No SKILL.md/)
})

test('skill files tell text from binary and turn edited text back into bytes', () => {
  const text = textFile('SKILL.md', '---\nname: review\n---\nCheck it.')
  assert.equal(text.size, 30)
  assert.equal(text.text, '---\nname: review\n---\nCheck it.')
  const bytes = new Uint8Array([0, 159, 146, 150])
  const binary = viewFile({ path: 'image.bin', executable: false, data: encodeBytes(bytes) })
  assert.equal(binary.text, null)
  assert.equal(binary.size, 4)
  const edited = editText(text, 'Changed.')
  assert.equal(edited.text, 'Changed.')
  assert.equal(decoded(edited.data), 'Changed.')
})

test('skill size and path rules refuse oversized files and clashes', () => {
  assert.throws(() => checkSkillSize('big', MAX_BYTES + 1), /big is over 5 MB/)
  assert.throws(() => checkTotalSize(MAX_TOTAL_BYTES + 1), /50 MB together/)
  assert.equal(checkSkillSize('ok', MAX_BYTES), undefined)
  assert.equal(checkTotalSize(MAX_TOTAL_BYTES), undefined)
  const files = viewFiles([
    { path: 'SKILL.md', executable: false, data: encodeBytes(new TextEncoder().encode('x')) },
    { path: 'notes/a.md', executable: false, data: encodeBytes(new TextEncoder().encode('y')) },
  ])
  assert.equal(filePath(' docs/readme.md ', files), 'docs/readme.md')
  assert.throws(() => filePath('../x', files), /Use a path inside/)
  assert.throws(() => filePath('notes', files), /A file at notes is already/)
  assert.throws(() => filePath('notes/a.md', files), /A file at notes\/a\.md is already/)
  assert.equal(filePath('notes/a.md', files, 'notes/a.md'), 'notes/a.md')
})
