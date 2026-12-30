import { Marked } from 'marked'
import DOMPurify from 'dompurify'
import { localImageMediaUrl } from './filelinks'
import { Keep } from './keep'
import { langOf, type Lang } from './langs'
import type { Coloured, ToColour } from './colour.worker'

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

const coloured = new Keep<string>(4_000_000)
const waiting = new Map<number, (html: string | undefined) => void>()
let worker: Worker | undefined
let asked = 0

function drop(why: unknown) {
  console.warn("couldn't colour code", why)
  worker?.terminate()
  worker = undefined
  for (const done of waiting.values()) done(undefined)
  waiting.clear()
}

function colourAway(code: string, lang: Lang): Promise<string | undefined> {
  if (!worker) {
    worker = new Worker(new URL('./colour.worker.ts', import.meta.url), { type: 'module' })
    worker.onmessage = (e: MessageEvent<Coloured>) => {
      waiting.get(e.data.id)?.(e.data.html)
      waiting.delete(e.data.id)
    }
    worker.onerror = (e) => drop(e.message)
  }
  const id = ++asked
  worker.postMessage({ id, code, lang } satisfies ToColour)
  return new Promise((done) => waiting.set(id, done))
}

export async function highlightCode(code: string, lang: string): Promise<string | undefined> {
  const l = langOf(lang)
  if (!l || code.length > 200_000) return undefined
  const key = `${l}\n${code}`
  const had = coloured.get(key)
  if (had) return had
  const html = await colourAway(code, l)
  if (html) coloured.set(key, html, key.length + html.length)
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
    const html = await highlightCode(text, lang)
    if (html && code.isConnected) colour(code, html)
  }
}
