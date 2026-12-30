import { test } from 'node:test'
import assert from 'node:assert/strict'
import { editText, encodeBytes, groupSkills, readSkills, textFile, viewFile, type PickedFile } from '../src/lib/skills.ts'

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
  const names = (files: PickedFile[]) => groupSkills(files).map((s) => s.name)
  assert.deepEqual(names([file('code-review/SKILL.md', 'x'), file('code-review/checklist.md', 'y')]), ['code-review'])
  assert.deepEqual(names([file('SKILL.md', '---\nname: "deploy"\n---\n'), file('steps.md', '1.')]), ['deploy'])
  for (const nameless of [file('SKILL.md', 'no frontmatter'), file('docs/readme.md', 'x')]) assert.throws(() => groupSkills([nameless]))
})

test('skill files tell text from binary and turn edited text back into bytes', () => {
  const text = textFile('SKILL.md', '---\nname: review\n---\nCheck it.')
  assert.equal(text.text, '---\nname: review\n---\nCheck it.')
  const bytes = new Uint8Array([0, 159, 146, 150])
  const binary = viewFile({ path: 'image.bin', executable: false, data: encodeBytes(bytes) })
  assert.equal(binary.text, null)
  assert.equal(binary.size, 4)
  const edited = editText(text, 'Changed.')
  assert.equal(edited.text, 'Changed.')
  assert.equal(decoded(edited.data), 'Changed.')
})

test('what a skill never takes is not read, however much of it is in the folder', async () => {
  const picked = (path: string, text: string) => Object.assign(new File([text], path.split('/').at(-1)!), { webkitRelativePath: path })
  const junk = Object.assign(picked('ui/node_modules/x/index.js', 'junk'), { arrayBuffer: () => Promise.reject(new Error('read')) })
  const [skill] = await readSkills([picked('ui/SKILL.md', 'Look at it.'), junk])
  assert.deepEqual(
    skill!.files.map((f) => f.path),
    ['SKILL.md'],
  )
})
