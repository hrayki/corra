import { For, Show, createSignal } from 'solid-js'
import { Portal } from 'solid-js/web'
import FileIcon from 'lucide-solid/icons/file'
import type { InputPart } from '../proto/InputPart'
import { openFile } from '../lib/panel'
import { bytes } from '../lib/format'
import { escapeCloses } from '../lib/keymap'

const [viewing, setViewing] = createSignal<string | null>(null)

export function viewPicture(src: string) {
  setViewing(src)
}

export function Picture(props: { src: string; class?: string }) {
  return (
    <img
      class={`cursor-zoom-in ${props.class ?? ''}`}
      src={props.src}
      role="button"
      tabindex="0"
      aria-label="View image"
      onClick={() => setViewing(props.src)}
      onKeyDown={(e) => e.key === 'Enter' && setViewing(props.src)}
    />
  )
}

export function Thumbs(props: { parts: InputPart[]; class?: string }) {
  const images = () => props.parts.filter((p) => p.type === 'image')
  const files = () => props.parts.filter((p) => p.type === 'file')
  return (
    <Show when={images().length || files().length}>
      <div class={`flex max-w-[85%] flex-wrap justify-end gap-2 ${props.class ?? ''}`}>
        <For each={images()}>
          {(p) => <Picture class="size-14 rounded-lg border border-line object-cover" src={`data:${p.media_type};base64,${p.data}`} />}
        </For>
        <For each={files()}>
          {(p) => (
            <button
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
  const close = () => setViewing(null)
  escapeCloses(viewing, close, 'dialog')
  return (
    <Show when={viewing()}>
      <Portal>
        <div
          class="fixed inset-0 z-50 flex cursor-zoom-out items-center justify-center bg-black/80 p-4 sm:p-10"
          role="dialog"
          aria-label="Image"
          onClick={close}
        >
          <img class="max-h-full max-w-full rounded-lg object-contain shadow-2xl" src={viewing()!} />
          <button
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
