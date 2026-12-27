import { Marked } from 'marked'
import DOMPurify from 'dompurify'
import { localImageMediaUrl } from './filelinks'
import { Keep } from './keep'

const marked = new Marked({ gfm: true, breaks: false })

const ALLOWED_URI = /^(?:(?:(?:f|ht)tps?|file|mailto|tel|callto|sms|cid|xmpp|matrix):|[^a-z]|[a-z+.-]+(?:[^a-z+.\-:]|$))/i

function escapeAttr(s: string): string {
  return s.replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
}

export function renderMarkdown(src: string, opts?: { thread?: string; base?: string }): string {
  const html = opts?.thread
    ? (new Marked({
        gfm: true,
        breaks: false,
        renderer: {
          image({ href, title, text }) {
            const media = localImageMediaUrl(href, opts.thread, opts.base)
            if (!media) return false
            const alt = escapeAttr(text)
            const titleAttr = ` title="${escapeAttr(title || media.path)}"`
            return `<img src="${escapeAttr(media.url)}" alt="${alt}"${titleAttr} data-media-path="${escapeAttr(media.path)}" loading="lazy" decoding="async">`
          },
        },
      }).parse(src, { async: false }) as string)
    : (marked.parse(src, { async: false }) as string)
  const body = DOMPurify.sanitize(html, {
    ALLOWED_URI_REGEXP: ALLOWED_URI,
    ADD_ATTR: ['data-media-path', 'loading', 'decoding'],
    FORBID_TAGS: ['style', 'audio', 'video', 'source', 'track', 'svg', 'math'],
    FORBID_ATTR: ['style', 'srcset', 'background', 'poster'],
    RETURN_DOM: true,
  }) as HTMLElement
  for (const img of body.querySelectorAll('img')) {
    const at = img.getAttribute('src') ?? ''
    if (shownHere(at, opts?.thread)) continue
    const link = body.ownerDocument.createElement('a')
    if (at) link.setAttribute('href', at)
    const title = img.getAttribute('title')
    if (title) link.setAttribute('title', title)
    link.textContent = img.getAttribute('alt') || at
    img.replaceWith(link)
  }
  for (const el of body.querySelectorAll('[src]:not(img)')) el.removeAttribute('src')
  return body.innerHTML
}

const pages = new Keep<string>(4_000_000)

export function keptMarkdown(src: string, opts: { thread?: string; base?: string }): string {
  const key = `${opts.thread ?? ''}\n${opts.base ?? ''}\n${src}`
  const had = pages.get(key)
  if (had !== undefined) return had
  const html = renderMarkdown(src, opts)
  pages.set(key, html, key.length + html.length)
  return html
}

function shownHere(src: string, thread?: string): boolean {
  return /^(data|blob):/i.test(src) || (!!thread && src.startsWith(`/media/${encodeURIComponent(thread)}?`))
}

const LANGS: Record<string, () => Promise<unknown>> = {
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
const ALIAS: Record<string, string> = {
  ts: 'typescript',
  js: 'javascript',
  mjs: 'javascript',
  cjs: 'javascript',
  rs: 'rust',
  py: 'python',
  sh: 'bash',
  shell: 'bash',
  zsh: 'bash',
  yml: 'yaml',
  md: 'markdown',
  kt: 'kotlin',
  kts: 'kotlin',
  h: 'c',
  hpp: 'cpp',
  cc: 'cpp',
  'c++': 'cpp',
  htm: 'html',
  svelte: 'html',
  vue: 'html',
  jsonc: 'json',
  docker: 'dockerfile',
  patch: 'diff',
}

export function langOf(nameOrExt: string): string | undefined {
  const k = nameOrExt.toLowerCase()
  const l = ALIAS[k] ?? k
  return LANGS[l] ? l : undefined
}

export function langOfPath(path: string): string | undefined {
  const base = path.split('/').pop() ?? ''
  if (/^dockerfile/i.test(base)) return 'dockerfile'
  const ext = base.includes('.') ? base.split('.').pop()! : ''
  return langOf(ext)
}

type Highlighter = {
  codeToHtml: (code: string, o: object) => string
  loadLanguage: (l: unknown) => Promise<void>
  getLoadedLanguages: () => string[]
}
let hl: Promise<Highlighter> | undefined

async function highlighter(): Promise<Highlighter> {
  hl ??= (async () => {
    const [{ createHighlighterCore }, { createJavaScriptRegexEngine }, light, dark] = await Promise.all([
      import('shiki/core'),
      import('shiki/engine/javascript'),
      import('@shikijs/themes/github-light-default'),
      import('@shikijs/themes/github-dark-dimmed'),
    ])
    return (await createHighlighterCore({
      themes: [light.default, dark.default],
      langs: [],
      engine: createJavaScriptRegexEngine(),
    })) as unknown as Highlighter
  })()
  return hl
}

const coloured = new Keep<string>(4_000_000)
const OPTIONS = { themes: { light: 'github-light-default', dark: 'github-dark-dimmed' }, defaultColor: false }

export async function highlightCode(code: string, lang: string): Promise<string | undefined> {
  const l = langOf(lang)
  if (!l || code.length > 200_000) return undefined
  const key = `${l}\n${code}`
  const had = coloured.get(key)
  if (had) return had
  const h = await highlighter()
  if (!h.getLoadedLanguages().includes(l)) await h.loadLanguage(((await LANGS[l]()) as { default: unknown }).default)
  const html = h.codeToHtml(code, { lang: l, ...OPTIONS })
  coloured.set(key, html, key.length + html.length)
  return html
}

function colour(code: HTMLElement, html: string) {
  const tmp = document.createElement('div')
  tmp.innerHTML = html
  const inner = tmp.querySelector('code')
  if (!inner) return
  code.innerHTML = inner.innerHTML
  code.classList.add('shiki')
}

export async function highlightIn(root: HTMLElement) {
  const blocks = root.querySelectorAll<HTMLElement>('pre > code[class*="language-"]:not([data-hl])')
  const later: [HTMLElement, string, string][] = []
  for (const code of blocks) {
    code.dataset.hl = '1'
    const lang = [...code.classList].find((c) => c.startsWith('language-'))?.slice(9) ?? ''
    const text = code.textContent ?? ''
    const had = coloured.get(`${langOf(lang)}\n${text}`)
    if (had) colour(code, had)
    else later.push([code, text, lang])
  }
  for (const [code, text, lang] of later) {
    const html = await highlightCode(text, lang).catch(() => undefined)
    if (html && code.isConnected) colour(code, html)
  }
}
