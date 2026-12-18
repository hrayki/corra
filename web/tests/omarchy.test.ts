import { test } from 'node:test'
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import path from 'node:path'
import { contrast, omarchyTokens, type OmarchyTheme } from '../src/lib/omarchy.ts'

const here = import.meta.dirname
const palettes: Record<string, OmarchyTheme> = JSON.parse(readFileSync(path.join(here, 'omarchy', 'palettes.json'), 'utf8'))
const css = readFileSync(path.join(here, '..', 'src', 'index.css'), 'utf8')

const declared = (selector: string) => {
  const start = css.indexOf(selector + ' {')
  assert.ok(start >= 0, `index.css has no ${selector} block`)
  const block = css.slice(start, css.indexOf('}', start))
  return [...block.matchAll(/(--[a-z0-9-]+|color-scheme):/g)].map((m) => m[1])
}

test("every stock Omarchy theme sets each of Corra's colours, with text, statuses and selected text still readable", () => {
  const tokens = [...new Set([...declared(":where(:root, [data-theme='light'])"), ...declared(":where([data-theme='dark'])")])]
  const statuses = ['--accent', '--ok', '--warn', '--bad', '--done']
  for (const [name, palette] of Object.entries(palettes)) {
    const t = omarchyTokens({ ...palette, rounding: 0 })
    for (const k of tokens) assert.ok(t[k], `${name} leaves ${k} at Corra's own value`)
    for (const k of ['--bg', '--ink', '--mute', '--faint', '--line', '--selection', ...statuses])
      assert.match(t[k], /^#[0-9a-f]{6}$/, `${name} ${k} is ${t[k]}`)
    for (const surface of ['--bg', '--panel', '--raised']) {
      assert.ok(contrast(t['--ink'], t[surface]) >= 7, `${name} text is hard to read on ${surface}`)
      assert.ok(contrast(t['--mute'], t[surface]) >= 4.5, `${name} secondary text is hard to read on ${surface}`)
      assert.ok(contrast(t['--faint'], t[surface]) >= 3, `${name} faint text is hard to read on ${surface}`)
      for (const status of statuses) assert.ok(contrast(t[status], t[surface]) >= 3, `${name} ${status} is hard to see on ${surface}`)
    }
    assert.ok(contrast(t['--ink'], t['--selection']) >= 3, `${name} selected text is hard to read`)
  }
})
