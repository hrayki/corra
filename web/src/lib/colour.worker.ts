import { createHighlighterCore } from 'shiki/core'
import { createJavaScriptRegexEngine } from 'shiki/engine/javascript'
import light from '@shikijs/themes/github-light-default'
import dark from '@shikijs/themes/github-dark-dimmed'
import type { LanguageInput } from 'shiki/core'
import type { Lang } from './langs'

export type ToColour = { id: number; code: string; lang: Lang }
export type Coloured = { id: number; html?: string }

const GRAMMARS: Record<Lang, () => Promise<{ default: LanguageInput }>> = {
  typescript: () => import('@shikijs/langs/typescript'),
  tsx: () => import('@shikijs/langs/tsx'),
  javascript: () => import('@shikijs/langs/javascript'),
  jsx: () => import('@shikijs/langs/jsx'),
  json: () => import('@shikijs/langs/json'),
  rust: () => import('@shikijs/langs/rust'),
  python: () => import('@shikijs/langs/python'),
  bash: () => import('@shikijs/langs/bash'),
  go: () => import('@shikijs/langs/go'),
  html: () => import('@shikijs/langs/html'),
  css: () => import('@shikijs/langs/css'),
  toml: () => import('@shikijs/langs/toml'),
  yaml: () => import('@shikijs/langs/yaml'),
  markdown: () => import('@shikijs/langs/markdown'),
  sql: () => import('@shikijs/langs/sql'),
  diff: () => import('@shikijs/langs/diff'),
  kotlin: () => import('@shikijs/langs/kotlin'),
  java: () => import('@shikijs/langs/java'),
  swift: () => import('@shikijs/langs/swift'),
  c: () => import('@shikijs/langs/c'),
  cpp: () => import('@shikijs/langs/cpp'),
  dockerfile: () => import('@shikijs/langs/dockerfile'),
}

const highlighter = createHighlighterCore({ themes: [light, dark], langs: [], engine: createJavaScriptRegexEngine() })

async function coloured(code: string, lang: Lang): Promise<string> {
  const h = await highlighter
  if (!h.getLoadedLanguages().includes(lang)) await h.loadLanguage((await GRAMMARS[lang]()).default)
  return h.codeToHtml(code, { lang, themes: { light: 'github-light-default', dark: 'github-dark-dimmed' }, defaultColor: false })
}

const answer = (to: Coloured) => self.postMessage(to)

self.onmessage = ({ data: { id, code, lang } }: MessageEvent<ToColour>) => {
  coloured(code, lang).then(
    (html) => answer({ id, html }),
    (e) => {
      console.warn("couldn't colour code", e)
      answer({ id })
    },
  )
}
