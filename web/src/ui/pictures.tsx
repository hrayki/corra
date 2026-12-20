import { For, Show, createEffect, createSignal } from 'solid-js'
import { Portal } from 'solid-js/web'
import FileIcon from 'lucide-solid/icons/file'
import type { InputPart } from '../proto/InputPart'
import { openFile } from '../lib/panel'
import { bytes } from '../lib/format'
import { escapeCloses } from '../lib/keymap'
import { deviceToken } from '../lib/auth'
import { blobSrc } from '../lib/upload'

const [viewing, setViewing] = createSignal<string | null>(null)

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

export function viewPicture(src: string) {
  setViewing(src)
}

export function Picture(props: { src: string; full?: string; class?: string; alt?: string }) {
  const open = () => setViewing(props.full ?? props.src)
  return (
    <img
      class={`cursor-zoom-in ${props.class ?? ''}`}
      src={props.src}
      alt={props.alt ?? ''}
      role="button"
      tabindex="0"
      aria-label={props.alt ? `View ${props.alt}` : 'View image'}
      onClick={open}
      onKeyDown={(e) => e.key === 'Enter' && open()}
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
              <FileIcon size={13} class="shrink-0 text-mute" />
              <span class="min-w-0 truncate font-medium">{p.name}</span>
              <span class="shrink-0 text-[11.5px] text-faint tabular-nums">{bytes(p.size)}</span>
            </button>
          )}
        </For>
      </div>
    </Show>
  )
}

export function PictureViewer() {
  let closeBtn: HTMLButtonElement | undefined
  let returnTo: HTMLElement | null = null
  const close = () => {
    const prev = returnTo
    returnTo = null
    setViewing(null)
    if (prev?.isConnected) prev.focus()
  }
  escapeCloses(viewing, close, 'dialog')
  createEffect(() => {
    if (!viewing()) return
    returnTo = document.activeElement instanceof HTMLElement ? document.activeElement : null
    queueMicrotask(() => closeBtn?.focus())
  })
  return (
    <Show when={viewing()}>
      <Portal>
        <div
          class="fixed inset-0 z-50 flex cursor-zoom-out items-center justify-center overscroll-contain bg-black/80 p-4 sm:p-10"
          role="dialog"
          aria-label="Image"
          aria-modal="true"
          onClick={close}
          onKeyDown={(e) => {
            if (e.key === 'Tab') {
              e.preventDefault()
              closeBtn?.focus()
            }
          }}
        >
          <img
            class="h-auto max-h-full w-auto min-h-0 max-w-full min-w-0 rounded-lg object-contain shadow-2xl select-none"
            src={viewing()!}
            alt=""
            draggable={false}
          />
          <button
            ref={closeBtn}
            data-ui="button"
            aria-label="Close"
            class="absolute top-4 right-4 flex size-9 items-center justify-center rounded-full bg-white/10 text-[18px] leading-none text-white hover:bg-white/20"
            onClick={close}
          >
            ×
          </button>
        </div>
      </Portal>
    </Show>
  )
}
