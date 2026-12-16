import { test } from 'node:test'
import assert from 'node:assert/strict'
import { groupSkills, type PickedFile } from '../src/lib/skills.ts'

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
