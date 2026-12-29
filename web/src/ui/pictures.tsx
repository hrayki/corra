import { For, Show, Suspense, createSignal, lazy, onCleanup, onMount } from 'solid-js'
import { FileIcon } from './fileicon'
import type { InputPart } from '../proto/InputPart'
import { openFile } from '../lib/panel'
import { bytes } from '../lib/format'
import { closes } from '../lib/nav'
import { deviceToken } from '../lib/auth'
import { desktop } from '../lib/bridge'
import { copyPicture } from '../lib/clipboard'
import { blobSrc } from '../lib/upload'
import { openMenuAt } from './menus'
const Viewer = lazy(() => import('./PictureViewer').then((m) => ({ default: m.PictureViewer })))

const [viewing, setViewing] = createSignal<{ pictures: string[]; start: number } | null>(null)

let returnTo: HTMLElement | null = null

export type Pictured = Extract<InputPart, { type: 'stored_image' }>

export const isPicture = (p: InputPart): p is Pictured => p.type === 'stored_image'

export function pictureSrc(p: Pictured): string {
  return blobSrc(p.sha256, p.media_type)
}

export function thumbSrc(p: Pictured): string {
  return p.thumb ? blobSrc(p.thumb.sha256, p.thumb.media_type) : pictureSrc(p)
}

const previews = new Map<string, string>()

export function keepPreview(path: string, url: string) {
  previews.set(path, url)
  setTimeout(() => {
    previews.delete(path)
    URL.revokeObjectURL(url)
  }, 600_000)
}

const EXT: Record<string, string> = { 'image/jpeg': 'jpg', 'image/svg+xml': 'svg' }

export async function pictureFile(p: Pictured): Promise<File> {
  const token = deviceToken()
  const r = await fetch(pictureSrc(p), { credentials: 'include', headers: token ? { authorization: `Bearer ${token}` } : {} })
  if (!r.ok) throw new Error(`The hub answered ${r.status} for an image`)
  const ext = EXT[p.media_type] ?? p.media_type.split('/')[1] ?? 'img'
  const stem = (p.name ?? 'image').replace(/\.[^.]*$/, '')
  return new File([await r.blob()], `${stem}.${ext}`, { type: p.media_type })
}

const PLACES = '[data-ui="timeline"], [data-ui="composer"], [data-ui="side-panel"]'

export function viewPicture(src: string, from: Element) {
  returnTo = document.activeElement instanceof HTMLElement ? document.activeElement : null
  const all = [...(from.closest(PLACES)?.querySelectorAll<HTMLImageElement>('img[data-picture]') ?? [])]
  const start = all.findIndex((el) => el === from)
  setViewing(start < 0 ? { pictures: [src], start: 0 } : { pictures: all.map((el) => el.dataset.picture!), start })
}

export const pressedBy = (act: (el: HTMLElement) => void) => (e: KeyboardEvent & { currentTarget: HTMLElement }) => {
  if (e.key !== 'Enter' && e.key !== ' ') return
  e.preventDefault()
  act(e.currentTarget)
}

export function Picture(props: { src: string; full?: string; class?: string; alt?: string }) {
  let img!: HTMLImageElement
  const full = () => props.full ?? props.src
  const open = () => viewPicture(full(), img)
  return (
    <img
      ref={img}
      data-picture={full()}
      class={`cursor-zoom-in ${props.class ?? ''}`}
      src={props.src}
      alt={props.alt ?? ''}
      role="button"
      tabindex="0"
      aria-label={props.alt ? `View ${props.alt}` : 'View image'}
      onClick={open}
      onKeyDown={pressedBy(open)}
    />
  )
}

export function Thumbs(props: { parts: InputPart[]; class?: string }) {
  const images = () => props.parts.filter(isPicture)
  const previewed = () => props.parts.flatMap((p) => (p.type === 'file' && previews.has(p.path) ? [previews.get(p.path)!] : []))
  const files = () => props.parts.filter((p): p is Extract<InputPart, { type: 'file' }> => p.type === 'file' && !previews.has(p.path))
  return (
    <Show when={images().length || previewed().length || files().length}>
      <div class={`flex max-w-[85%] flex-wrap justify-end gap-2 ${props.class ?? ''}`}>
        <For each={images()}>
          {(p) => (
            <Picture class="size-14 rounded-lg border border-line object-cover" src={thumbSrc(p)} full={pictureSrc(p)} alt={p.name} />
          )}
        </For>
        <For each={previewed()}>{(url) => <Picture class="size-14 rounded-lg border border-line object-cover" src={url} />}</For>
        <For each={files()}>
          {(p) => (
            <button
              data-ui="button"
              type="button"
              title={p.path}
              onClick={() => openFile({ path: p.path })}
              class="inline-flex max-w-64 items-center gap-1.5 rounded-lg border border-line bg-raised px-2.5 py-1.5 text-left text-[12.5px] hover:border-faint"
            >
              <FileIcon path={p.name} size={16} />
              <span class="min-w-0 truncate font-medium">{p.name}</span>
              <span class="shrink-0 text-[11.5px] text-faint tabular-nums">{bytes(p.size)}</span>
            </button>
          )}
        </For>
      </div>
    </Show>
  )
}

function pictureMenu(e: MouseEvent) {
  const img = e.target instanceof Element && e.target.closest<HTMLImageElement>('img:is([data-picture], [data-media-path], [data-copies])')
  if (!img) return
  e.preventDefault()
  const src = img.dataset.picture ?? img.src
  openMenuAt(e, [{ label: 'Copy image', onSelect: () => void copyPicture(src) }])
}

export function PictureViewer() {
  onMount(() => {
    if (!desktop()) return
    document.addEventListener('contextmenu', pictureMenu)
    onCleanup(() => document.removeEventListener('contextmenu', pictureMenu))
  })
  const close = () => {
    const prev = returnTo
    returnTo = null
    setViewing(null)
    if (prev?.isConnected) prev.focus()
  }
  closes(viewing, close, 'dialog')
  return (
    <Show when={viewing()} keyed>
      {(v) => (
        <Suspense>
          <Viewer pictures={v.pictures} start={v.start} onClose={close} />
        </Suspense>
      )}
    </Show>
  )
}
