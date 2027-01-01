import { Index, Show, createEffect, createMemo, createSignal, on, onCleanup } from 'solid-js'
import { highlightIn, keptMarkdown, renderMarkdown } from '../lib/markdown'
import { splitMarkdownBlocks } from '../lib/markdownBlocks'
import { fileInCode, fileInHref, joinPath, leadsNowhere, type FileRef } from '../lib/filelinks'
import { openFile } from '../lib/panel'
import { hubOrigin } from '../lib/auth'
import { href, parse } from '../lib/route'
import { copyText } from '../lib/clipboard'
import { fileIconSrc } from './fileicon'
import { viewPicture } from './pictures'
import { copies } from './rightclick'

function copyButton(text: () => string) {
  const b = document.createElement('button')
  b.className = 'copy'
  b.type = 'button'
  b.textContent = 'Copy'
  b.onclick = () =>
    void copyText(text()).then((copied) => {
      if (!copied) return
      b.textContent = 'Copied'
      setTimeout(() => (b.textContent = 'Copy'), 1200)
    })
  return b
}

function decorate(el: HTMLElement, base?: string, skipHighlight = false) {
  if (!skipHighlight) void highlightIn(el)
  markFiles(el, base)
  markImages(el)
  for (const ol of el.querySelectorAll('ol')) {
    const first = Number(ol.getAttribute('start') ?? 1)
    const start = Number.isFinite(first) ? first : 1
    const last = start + ol.querySelectorAll(':scope > li').length - 1
    ol.style.setProperty('--digits', String(Math.max(String(start).length, String(last).length)))
  }
  for (const pre of el.querySelectorAll('pre')) {
    pre.dataset.ui = 'code-block'
    if (pre.parentElement?.classList.contains('codewrap')) continue
    const wrap = document.createElement('div')
    wrap.className = 'codewrap'
    pre.replaceWith(wrap)
    const text = () => pre.innerText
    copies(wrap, 'Copy code', text)
    wrap.append(pre, copyButton(text))
  }
}

function hasUnclosedFence(text: string): boolean {
  let openChar = ''
  let openLen = 0
  for (const line of text.split('\n')) {
    const m = line.match(/^\s{0,3}(`{3,}|~{3,})/)
    if (!openChar) {
      if (m) {
        openChar = m[1][0]
        openLen = m[1].length
      }
    } else if (line.match(new RegExp(`^\\s{0,3}${openChar}{${openLen},}\\s*$`))) {
      openChar = ''
      openLen = 0
    }
  }
  return openChar !== ''
}

function MarkdownBlock(props: { text: string; base?: string; thread?: string; streaming?: boolean }) {
  let el!: HTMLDivElement
  const html = createMemo(() => (props.streaming ? renderMarkdown : keptMarkdown)(props.text, { thread: props.thread, base: props.base }))
  createEffect(
    on(
      () => [html(), !!props.streaming] as const,
      ([, streaming]) => {
        const skip = streaming && hasUnclosedFence(props.text)
        queueMicrotask(() => {
          if (!el) return
          decorate(el, props.base, skip)
        })
      },
    ),
  )
  return <div ref={el} innerHTML={html()} />
}

export function Markdown(props: { text: string; base?: string; thread?: string; find?: string; streaming?: boolean }) {
  const [shown, setShown] = createSignal(props.text)
  let raf = 0
  createEffect(() => {
    const next = props.text
    if (!props.streaming) {
      if (raf) {
        cancelAnimationFrame(raf)
        raf = 0
      }
      setShown(next)
      return
    }
    if (!raf) {
      raf = requestAnimationFrame(() => {
        raf = 0
        setShown(props.text)
      })
    }
  })
  onCleanup(() => {
    if (raf) cancelAnimationFrame(raf)
  })

  const blocks = createMemo(() => {
    const t = shown()
    if (!props.streaming) return t ? [t] : []
    return splitMarkdownBlocks(t)
  })

  return (
    <div
      data-find={props.find}
      class="md text-[14px] leading-[1.65]"
      onMouseDown={pressCode}
      onDblClick={selectCode}
      onClick={clickFile}
      onKeyDown={clickFile}
    >
      <Show when={blocks().length}>
        <Index each={blocks()}>
          {(block, i) => (
            <MarkdownBlock
              text={block()}
              base={props.base}
              thread={props.thread}
              streaming={props.streaming && i === blocks().length - 1}
            />
          )}
        </Index>
      </Show>
    </div>
  )
}

function threadLink(to: string): string | undefined {
  if (!to.startsWith('#') && !URL.canParse(to)) return undefined
  const { origin, pathname, hash } = new URL(to, location.href)
  if (pathname !== '/' || (origin !== location.origin && origin !== hubOrigin())) return undefined
  const at = parse(hash)
  return at.kind === 'thread' ? href(at) : undefined
}

function markFiles(root: HTMLElement, base?: string) {
  const at = (ref: FileRef | null) => (ref && base !== undefined ? { ...ref, path: joinPath(base, ref.path) } : ref)
  for (const a of root.querySelectorAll<HTMLAnchorElement>('a[href]')) {
    if (leadsNowhere(a.getAttribute('href')!)) {
      a.replaceWith(...a.childNodes)
      continue
    }
    const thread = threadLink(a.getAttribute('href')!)
    const ref = at(fileInHref(a.getAttribute('href')!))
    if (thread) a.setAttribute('href', thread)
    else if (ref) {
      a.dataset.file = ref.path
      if (ref.line) a.dataset.line = String(ref.line)
      a.title = `Open ${ref.path}`
    } else {
      a.target = '_blank'
      a.rel = 'noopener noreferrer'
    }
  }
  for (const code of root.querySelectorAll<HTMLElement>('code')) {
    if (code.closest('pre, a')) continue
    const ref = at(fileInCode(code.textContent ?? ''))
    if (!ref) continue
    code.dataset.file = ref.path
    if (ref.line) code.dataset.line = String(ref.line)
    code.classList.add('filelink')
    code.role = 'link'
    code.tabIndex = 0
    code.title = `Open ${ref.path}`
    code.style.setProperty('--icon', `url(${JSON.stringify(fileIconSrc(ref.path))})`)
  }
}

function markImages(root: HTMLElement) {
  for (const img of root.querySelectorAll<HTMLImageElement>('img[data-media-path]')) {
    if (img.dataset.bound) continue
    img.dataset.bound = '1'
    img.role = 'button'
    img.tabIndex = 0
    img.dataset.picture = img.src
    const path = img.dataset.mediaPath!
    const fallback = () => {
      const chip = document.createElement('button')
      chip.type = 'button'
      chip.className = 'md-img-fallback'
      chip.dataset.file = path
      chip.title = `Open ${path}`
      chip.textContent = img.alt ? `${img.alt} (${path})` : path
      img.replaceWith(chip)
    }
    if (img.complete && img.naturalWidth === 0) {
      fallback()
      continue
    }
    img.onerror = fallback
  }
}

function codeUnder(e: MouseEvent) {
  const code = (e.target as HTMLElement).closest('code')
  return e.button === 0 && code && !code.closest('pre, a, [data-file]') ? code : undefined
}

function pressCode(e: MouseEvent) {
  const code = e.detail === 2 ? codeUnder(e) : undefined
  if (!code) return
  code.classList.add('select-all')
  window.addEventListener('mouseup', () => code.classList.remove('select-all'), { once: true })
}

function selectCode(e: MouseEvent) {
  const code = codeUnder(e)
  if (code) window.getSelection()?.selectAllChildren(code)
}

function clickFile(e: MouseEvent | KeyboardEvent) {
  if (e instanceof KeyboardEvent && e.key !== 'Enter') return
  if (e instanceof MouseEvent && e.button !== 0) return
  const target = e.target as HTMLElement
  const img = target.closest<HTMLImageElement>('img[data-media-path]')
  if (img) {
    e.preventDefault()
    viewPicture(img.src, img)
    return
  }
  const t = target.closest<HTMLElement>('[data-file]')
  if (!t) return
  e.preventDefault()
  const sel = window.getSelection()
  if (sel && !sel.isCollapsed && sel.containsNode(t, true)) return
  openFile({ path: t.dataset.file!, line: t.dataset.line ? Number(t.dataset.line) : undefined })
}
