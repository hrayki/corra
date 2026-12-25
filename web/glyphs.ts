import { readFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import type { Plugin } from 'vite'

const PREFIX = '~glyph/'
const drawing = createRequire(import.meta.url)

export function glyphs(): Plugin {
  return {
    name: 'corra-glyphs',
    resolveId: (id) => (id.startsWith(PREFIX) ? `\0${id}` : undefined),
    load(id) {
      if (!id.startsWith(`\0${PREFIX}`)) return
      const name = id.slice(PREFIX.length + 1)
      const paths = [
        ...readFileSync(drawing.resolve(`@phosphor-icons/core/duotone/${name}-duotone.svg`), 'utf8').matchAll(
          /<path [^>]*?d="([^"]+)"([^>]*)>/g,
        ),
      ]
      const drawn = paths.map(([whole, d]) => `<path${/opacity=/.test(whole) ? ' class="tone"' : ''} d="${d}"/>`).join('')
      return `import { glyph } from '/src/ui/glyph.tsx'\nexport default glyph(${JSON.stringify(name)}, ${JSON.stringify(drawn)})`
    },
  }
}
