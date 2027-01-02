import {
  For,
  Show,
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  on,
  onCleanup,
  onMount,
  untrack,
  type JSX,
  type Signal,
} from 'solid-js'
import { createStore, produce } from 'solid-js/store'
import ArrowUp from 'lucide-solid/icons/arrow-up'
import Bell from '~glyph/bell'
import Square from 'lucide-solid/icons/square'
import X from 'lucide-solid/icons/x'
import Paperclip from '~glyph/paperclip'
import Pencil from '~glyph/pencil-simple'
import RotateCw from '~glyph/arrow-clockwise'
import ImageIcon from '~glyph/image'
import FileGlyph from '~glyph/file'
import { FileIcon } from './fileicon'
import { deviceToken } from '../lib/auth'
import { addPending, dropPending, settlePending, stopThread, takeRestored } from '../lib/feed'
import { Withdrawn } from '../lib/conn'
import { call, waitsForHub, withdraw } from '../lib/transport'
import { rememberPick } from '../lib/hub'
import { offers } from '../lib/harness'
import { isLocalThread, textOf } from '../lib/model'
import { hubNote, readNote, senderOf } from '../lib/timeline'
import { hubDown, state, threadHarness } from '../lib/state'
import { dropFile, imageType, percent, sendFile, uploadAll, uploadLabel, type Target, type UploadState } from '../lib/upload'
import { UploadCancelled, type Outgoing, type Uploaded } from '../lib/uploaded'
import type { InputPart } from '../proto/InputPart'
import type { Queued } from '../proto/Queued'
import type { Thread } from '../proto/Thread'
import { isPicture, keepPreview, pictureFile, pressedBy, viewPicture } from './pictures'
import { SettingsPickers } from './Pickers'
import { ContextPill } from './ContextPill'
import {
  continueList,
  holdDraftFiles,
  holdSending,
  loadDraft,
  loadDraftImages,
  takeCutOff,
  saveDraftImages,
  saveDraftText,
  type DraftImage,
} from '../lib/drafts'
import { paired } from '../lib/catalog'
import { bytes, clock } from '../lib/format'
import { toastHere } from '../lib/toast'
import { holdsTurn } from '../lib/status'
import { backCloses } from '../lib/nav'
import { escapeCloses, keyLabel, pressed, useKeys } from '../lib/keymap'
import { cancelDictation } from '../lib/dictating'
import { dictating, dictationSays, discarded, setDiscarded, type Page, type Place } from '../lib/talk'
import { DICTATE, DictationStrip, MicButton, useDictation } from './Dictation'
import { errorText } from '../lib/action'
import { filesOver, takesFiles } from '../lib/drop'

export { SettingsPickers }

type Image = DraftImage

export function picked(file: File): Image | null {
  const media_type = imageType(file)
  return media_type ? { file, media_type, url: URL.createObjectURL(file) } : null
}

export function outgoing(images: Image[], files: File[]): Outgoing[] {
  return [
    ...images.map((im) => ({ name: im.file.name || 'image', blob: im.file, media_type: im.media_type })),
    ...files.map((f) => ({ name: f.name, blob: f as Blob })),
  ]
}

export function showSent(images: Image[], saved: Uploaded[]) {
  images.forEach((im, i) => {
    const at = saved[i]?.path
    if (at) keepPreview(at, im.url)
  })
}

const [uploads, setUploads] = createStore<Record<string, UploadState>>({})
const stops = new Map<string, AbortController>()

export const uploadOf = (thread: string): UploadState | undefined => uploads[thread]

export const cancelUpload = (thread: string) => stops.get(thread)?.abort()

function landsAt(thread: string): Target {
  const local = state.connection !== null && state.connection !== 'hub' && isLocalThread(state, thread)
  return { to: `${local ? '/local-upload' : '/upload'}/${encodeURIComponent(thread)}`, machine: state.threads[thread]?.machine }
}

export async function upload(thread: string, items: Outgoing[]): Promise<Uploaded[]> {
  const stop = new AbortController()
  stops.set(thread, stop)
  try {
    return await uploadAll(landsAt(thread), items, deviceToken(), (p) => setUploads(thread, p), stop.signal)
  } finally {
    stops.delete(thread)
    setUploads(produce((u) => void delete u[thread]))
  }
}

export function UploadBar(props: { progress: UploadState; waking?: string | null; onCancel: () => void }) {
  return (
    <div class="mb-2" role="status" aria-live="polite">
      <div class="flex items-center gap-2 text-[12.5px] text-mute">
        <span class="min-w-0 flex-1 truncate tabular-nums">
          {props.waking ? `Waking ${props.waking} to upload…` : uploadLabel(props.progress)}
        </span>
        <button
          data-ui="button"
          type="button"
          class="-my-1 shrink-0 rounded-sm px-1.5 py-1 text-mute hover:text-ink max-md:-my-3 max-md:py-3"
          onClick={() => props.onCancel()}
        >
          Cancel
        </button>
      </div>
      <div class="mt-1.5 h-0.5 overflow-hidden rounded-full bg-line">
        <div class="h-full rounded-full bg-ink transition-[width] duration-150 ease-out" style={{ width: `${percent(props.progress)}%` }} />
      </div>
    </div>
  )
}

type Draft = {
  text: Signal<string>
  images: Signal<Image[]>
  files: Signal<File[]>
  uploaded: Signal<Uploaded[]>
  dictated: Signal<boolean>
  error: Signal<string>
}

const blank = (text = ''): Draft => ({
  text: createSignal(text),
  images: createSignal<Image[]>([]),
  files: createSignal<File[]>([]),
  uploaded: createSignal<Uploaded[]>([]),
  dictated: createSignal(false),
  error: createSignal(''),
})

const drafts = new Map<string, Draft>()

function draftOf(key: string): Draft {
  let d = drafts.get(key)
  if (!d) {
    const fresh = blank(loadDraft(key))
    d = fresh
    drafts.set(key, d)
    void loadDraftImages(key).then((had) => {
      if (!had.length) return
      const all = fresh.images[1]((now) => [...had, ...now])
      if (all.length > had.length) saveDraftImages(key, all)
    })
    void takeCutOff(key, (cut) => {
      const text = cut.flatMap((c) => c.text.trim() || []).join('\n\n')
      giveBack(key, { text, images: cut.flatMap((c) => c.images), files: [], uploaded: [] })
    })
  }
  return d
}

const holdFiles = (key: string, d: Draft) => holdDraftFiles(key, d.files[0]().length + d.uploaded[0]().length)

export type Sent = { text: string; images: Image[]; files: File[]; uploaded: Uploaded[]; dictated?: boolean }

export function giveBack(key: string, sent: Sent, fresh = false) {
  const d = draftOf(key)
  const typed = d.text[0]().trimEnd()
  const text = sent.text.trimEnd()
  const merged = text && typed ? `${text}\n\n${typed}` : text || typed
  d.text[1](merged)
  saveDraftText(key, merged)
  if (sent.dictated) d.dictated[1](true)
  const images = fresh ? sent.images.map((im) => ({ ...im, url: URL.createObjectURL(im.file) })) : sent.images
  d.images[1]([...images, ...d.images[0]()])
  saveDraftImages(key, d.images[0]())
  d.files[1]([...sent.files, ...d.files[0]()])
  d.uploaded[1]([...sent.uploaded, ...d.uploaded[0]()])
  holdFiles(key, d)
}

type Next<T> = T | ((old: T) => T)
const apply = <T,>(next: Next<T>, old: T): T => (typeof next === 'function' ? (next as (old: T) => T)(old) : next)

export function useInput(key?: () => string) {
  const own = key ? undefined : blank()
  const d = () => (key ? draftOf(key()) : own!)
  const [opened, setOpened] = createSignal(0)
  if (key) createEffect(on(key, () => setOpened((n) => n + 1)))
  const text = () => d().text[0]()
  const images = () => d().images[0]()
  const files = () => d().files[0]()
  const uploaded = () => d().uploaded[0]()
  const error = () => d().error[0]()
  const dictated = () => d().dictated[0]()
  const setText = (t: string) => {
    if (!t.trim()) d().dictated[1](false)
    d().text[1](t)
    if (key) saveDraftText(key(), t)
  }
  const setImages = (next: Next<Image[]>) => {
    d().images[1](apply(next, images()))
    if (key) saveDraftImages(key(), images())
  }
  const setFiles = (next: Next<File[]>) => {
    d().files[1](apply(next, files()))
    if (key) holdFiles(key(), d())
  }
  const setUploaded = (next: Next<Uploaded[]>) => {
    d().uploaded[1](apply(next, uploaded()))
    if (key) holdFiles(key(), d())
  }
  const setError = (e: string) => d().error[1](e)
  const addFiles = (added: File[]) => {
    const pictures = added.flatMap((f) => picked(f) ?? [])
    const others = added.filter((f) => !imageType(f))
    if (pictures.length) setImages((xs) => [...xs, ...pictures])
    if (others.length) setFiles((xs) => [...xs, ...others])
  }
  const dropImage = (at: number) => {
    const gone = images()[at]
    if (gone) {
      URL.revokeObjectURL(gone.url)
      dropFile(gone.file)
    }
    setImages((xs) => xs.filter((_, j) => j !== at))
  }
  const onPaste = (e: ClipboardEvent) => {
    const pasted = [...(e.clipboardData?.items ?? [])].flatMap((item) => (item.kind === 'file' ? (item.getAsFile() ?? []) : []))
    if (!pasted.length) return
    e.preventDefault()
    addFiles(pasted)
  }
  const setDictated = (on: boolean) => d().dictated[1](on)
  const page = (at?: number): Page => {
    const [draft, name] = [d(), key?.() ?? '']
    const whole = draft.text[0]()
    return {
      key: name,
      before: whole.slice(0, at),
      after: at === undefined ? '' : whole.slice(at),
      read: () => draft.text[0](),
      write: (t, on) => {
        draft.text[1](t)
        draft.dictated[1]((was) => (was || on) && !!t.trim())
        if (name) saveDraftText(name, t)
      },
      fail: (why) => draft.error[1](why),
    }
  }
  const parts = (extraFiles: Uploaded[] = []): InputPart[] => partsOf(text(), [...uploaded(), ...extraFiles], dictated())
  const freeze = (): Sent => ({ text: text(), images: images(), files: files(), uploaded: uploaded(), dictated: dictated() })
  const hasContent = () => !!(text().trim() || images().length || files().length || uploaded().length)
  const clear = (sent?: { images: Image[]; files: File[]; uploaded?: Uploaded[] }) => {
    setText('')
    setImages(sent ? (xs) => xs.filter((x) => !sent.images.includes(x)) : [])
    setFiles(sent ? (xs) => xs.filter((f) => !sent.files.includes(f)) : [])
    setUploaded(sent?.uploaded ? (xs) => xs.filter((f) => !sent.uploaded!.includes(f)) : [])
  }
  return {
    text,
    setText,
    images,
    setImages,
    dropImage,
    files,
    setFiles,
    uploaded,
    setUploaded,
    onPaste,
    dictated,
    setDictated,
    page,
    key: () => key?.() ?? '',
    parts,
    freeze,
    hasContent,
    clear,
    addFiles,
    opened,
    error,
    setError,
  }
}

export const partsOf = (text: string, files: Uploaded[], dictated = false): InputPart[] => [
  ...files.map((f) => ({ type: 'file' as const, ...f })),
  ...(dictated && text.trim() ? [{ type: 'dictated' as const }] : []),
  ...(text.trim() ? [{ type: 'text' as const, text: text.trimEnd() }] : []),
]

function PendingImage(props: { image: Image }) {
  const [broken, setBroken] = createSignal(false)
  return (
    <Show
      when={!broken()}
      fallback={
        <div
          class="flex size-14 flex-col items-center justify-center gap-0.5 rounded-lg border border-line bg-panel px-1 text-center"
          title={props.image.file.name}
        >
          <ImageIcon size={14} class="shrink-0 text-mute" />
          <span class="w-full truncate text-[10px] text-mute">{props.image.file.name || 'Image'}</span>
        </div>
      }
    >
      <img
        class="size-14 cursor-zoom-in rounded-lg border border-line object-cover"
        src={props.image.url}
        alt={props.image.file.name}
        role="button"
        tabindex="0"
        aria-label={`View ${props.image.file.name || 'image'}`}
        data-picture={props.image.url}
        onClick={(e) => viewPicture(props.image.url, e.currentTarget)}
        onKeyDown={pressedBy((el) => viewPicture(props.image.url, el))}
        onError={() => setBroken(true)}
      />
    </Show>
  )
}

const boxButton =
  'num flex h-7 shrink-0 items-center gap-1.5 rounded-lg px-2 text-[12.5px] text-mute hover:bg-ink/5 hover:text-ink max-md:h-9'

export function InputBox(props: {
  input: ReturnType<typeof useInput>
  placeholder: string
  onSubmit: (now: boolean) => void
  left: JSX.Element
  right: (mic: JSX.Element) => JSX.Element
  place: () => Place
  autofocus?: boolean
  commands?: string[]
}) {
  let ta!: HTMLTextAreaElement
  let box!: HTMLDivElement
  const resize = () => {
    if (!ta) return
    const top = ta.scrollTop
    ta.style.height = 'auto'
    ta.style.height = ta.scrollHeight + 'px'
    ta.scrollTop = document.activeElement === ta && ta.selectionEnd === ta.value.length ? ta.scrollHeight : top
  }
  let next = 0
  let toEnd = false
  const beforeNextFrame = () => {
    next ||= requestAnimationFrame(() => {
      next = 0
      resize()
      if (!ta || !toEnd) return
      toEnd = false
      ta.setSelectionRange(ta.value.length, ta.value.length)
      ta.scrollTop = ta.scrollHeight
    })
  }
  onCleanup(() => cancelAnimationFrame(next))
  createEffect(on([props.input.text, props.input.images], beforeNextFrame))
  createEffect(
    on(props.input.opened, () => {
      toEnd = true
      beforeNextFrame()
    }),
  )
  onMount(() => {
    if (props.autofocus) requestAnimationFrame(() => ta?.focus())
    let width: number | undefined
    const narrows = new ResizeObserver(() => {
      if (box.clientWidth === width) return
      if (width !== undefined) beforeNextFrame()
      width = box.clientWidth
    })
    narrows.observe(box)
    takesFiles(
      () => box.closest('main') ?? box,
      (files) => props.input.addFiles(files),
    )
    onCleanup(() => narrows.disconnect())
  })
  const matches = createMemo(() => {
    const t = props.input.text()
    if (!props.commands?.length || !t.startsWith('/') || /\s/.test(t)) return []
    const q = t.slice(1).toLowerCase()
    return props.commands.filter((c) => c.toLowerCase().startsWith(q)).slice(0, 8)
  })
  const [active, setActive] = createSignal(0)
  const [dismissed, setDismissed] = createSignal<string | null>(null)
  createEffect(on(matches, () => setActive(0)))
  createEffect(on(props.input.text, (t) => t !== dismissed() && setDismissed(null)))
  const menu = () => !dictating(props.input.key()) && matches().length > 0 && props.input.text() !== dismissed()
  backCloses(menu, () => setDismissed(props.input.text()))
  const dictation = useDictation({
    key: props.input.key,
    page: () => props.input.page(ta.selectionStart),
    place: () => props.place(),
    settled: (at) => {
      if (TOUCH) return
      requestAnimationFrame(() => {
        ta?.focus()
        ta?.setSelectionRange(at, at)
      })
    },
  })
  const { talk } = dictation
  createEffect(() => talk() && !TOUCH && ta.focus({ preventScroll: true }))
  useKeys('global', (e) => pressed(e, DICTATE) && dictation.toggle())
  escapeCloses(talk, cancelDictation, 'composer')
  const submit = async (now: boolean) => {
    if (await dictation.finish()) props.onSubmit(now)
  }
  createEffect(on(props.input.text, (t) => t.trim() && setDiscarded(null), { defer: true }))
  const undo = () => (discarded()?.key === props.input.key() ? discarded()!.undo : undefined)
  const listId = createUniqueId()
  const optionId = (i: number) => `${listId}-${i}`
  const pick = (c: string) => {
    const next = `/${c} `
    props.input.setText(next)
    ta.value = next
    ta.focus()
    ta.setSelectionRange(next.length, next.length)
  }
  const menuKey = (e: KeyboardEvent) => {
    if (!menu() || e.isComposing) return false
    const n = matches().length
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      setActive((i) => (i + (e.key === 'ArrowDown' ? 1 : n - 1)) % n)
    } else if (e.key === 'Escape') {
      setDismissed(props.input.text())
      e.stopPropagation()
    } else if ((e.key === 'Tab' && !e.shiftKey) || (e.key === 'Enter' && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey && !TOUCH)) {
      pick(matches()[Math.min(active(), n - 1)])
    } else return false
    e.preventDefault()
    return true
  }
  return (
    <div class="relative">
      <Show when={menu()}>
        <div
          id={listId}
          role="listbox"
          aria-label="Commands"
          data-ui="menu"
          class="absolute right-0 bottom-full left-0 mb-2 overflow-hidden rounded-xl border border-line p-1 shadow-[var(--shadow)]"
        >
          <For each={matches()}>
            {(c, i) => (
              <div
                id={optionId(i())}
                role="option"
                aria-selected={active() === i()}
                class="cursor-pointer rounded-lg px-2.5 py-1.5 font-mono text-[12.5px] max-md:py-3"
                classList={{ 'bg-ink/5': active() === i() }}
                onMouseDown={(e) => e.preventDefault()}
                onMouseMove={() => setActive(i())}
                onClick={() => pick(c)}
              >
                /{c}
              </div>
            )}
          </For>
        </div>
      </Show>
      <Show when={undo()}>
        {(run) => (
          <div
            role="status"
            class="absolute right-0 bottom-full mb-2 flex items-center gap-1 rounded-xl border border-line bg-raised py-1 pr-1 pl-3 text-[13px] shadow-[var(--shadow)]"
          >
            Dictation discarded
            <button
              data-ui="button"
              type="button"
              class="h-7 rounded-lg px-2 font-medium hover:bg-ink/5 max-md:h-9"
              onClick={() => run()()}
            >
              Undo
            </button>
          </div>
        )}
      </Show>
      <div
        data-ui="composer"
        ref={box}
        class="@container grid grid-cols-[minmax(0,auto)_minmax(0,1fr)_auto] items-center rounded-2xl border shadow-[0_1px_2px_rgb(0_0_0/0.04)] transition-colors duration-100"
        classList={{ 'outline-2 outline-offset-2 outline-accent': filesOver() }}
      >
        <Show when={props.input.images().length || props.input.files().length || props.input.uploaded().length}>
          <div class="col-span-3 flex max-h-36 flex-wrap items-center gap-2 overflow-y-auto px-3 pt-3 md:max-h-52">
            <For each={props.input.images()}>
              {(im, i) => (
                <div class="relative shrink-0">
                  <PendingImage image={im} />
                  <button
                    data-ui="button"
                    aria-label={`Remove ${im.file.name || 'image'}`}
                    class="absolute -top-1.5 -right-1.5 flex size-5 items-center tap justify-center rounded-full bg-ink text-bg"
                    onClick={() => props.input.dropImage(i())}
                  >
                    <X size={11} />
                  </button>
                </div>
              )}
            </For>
            <For each={props.input.uploaded()}>
              {(f, i) => (
                <div class="inline-flex max-w-60 items-center gap-1.5 rounded-lg border border-line bg-panel px-2.5 py-1.5 text-[12.5px]">
                  <Show when={f.media_type?.startsWith('image/')} fallback={<FileIcon path={f.name} size={16} />}>
                    <ImageIcon size={13} class="shrink-0 text-mute" />
                  </Show>
                  <span class="min-w-0 truncate font-medium">{f.name}</span>
                  <span class="shrink-0 text-[11.5px] text-faint tabular-nums">{bytes(f.size)}</span>
                  <button
                    data-ui="button"
                    type="button"
                    aria-label={`Remove ${f.name}`}
                    class="relative ml-0.5 flex size-4 shrink-0 items-center tap justify-center rounded-full text-mute hover:bg-ink/10 hover:text-ink"
                    onClick={() => props.input.setUploaded((xs) => xs.filter((_, j) => j !== i()))}
                  >
                    <X size={11} />
                  </button>
                </div>
              )}
            </For>
            <For each={props.input.files()}>
              {(f, i) => (
                <div class="inline-flex max-w-60 items-center gap-1.5 rounded-lg border border-line bg-panel px-2.5 py-1.5 text-[12.5px]">
                  <FileIcon path={f.name} size={16} />
                  <span class="min-w-0 truncate font-medium">{f.name}</span>
                  <span class="shrink-0 text-[11.5px] text-faint tabular-nums">{bytes(f.size)}</span>
                  <button
                    data-ui="button"
                    type="button"
                    aria-label={`Remove ${f.name}`}
                    class="relative ml-0.5 flex size-4 shrink-0 items-center tap justify-center rounded-full text-mute hover:bg-ink/10 hover:text-ink"
                    onClick={() => {
                      dropFile(f)
                      props.input.setFiles((xs) => xs.filter((_, j) => j !== i()))
                    }}
                  >
                    <X size={11} />
                  </button>
                </div>
              )}
            </For>
          </div>
        </Show>
        <textarea
          data-ui="input"
          ref={ta}
          data-composer
          aria-label="Message"
          autofocus={props.autofocus}
          rows={1}
          aria-controls={menu() ? listId : undefined}
          aria-activedescendant={menu() ? optionId(active()) : undefined}
          class="col-span-3 block max-h-[40dvh] w-full resize-none overflow-y-auto bg-transparent px-4 pt-3.5 pb-1 text-[14px] leading-relaxed placeholder:whitespace-nowrap placeholder:text-faint"
          placeholder={talk() ? dictationSays(talk()!) : props.placeholder}
          readOnly={!!talk()}
          value={props.input.text()}
          onInput={(e) => props.input.setText(e.currentTarget.value)}
          onPaste={props.input.onPaste}
          onKeyDown={(e) => {
            if (menuKey(e)) return
            if (e.key !== 'Enter' || e.isComposing) return
            if (e.ctrlKey || e.metaKey) {
              e.preventDefault()
              void submit(true)
              return
            }
            if (!e.shiftKey && !TOUCH) {
              e.preventDefault()
              void submit(false)
              return
            }
            if (talk()) return
            const list = continueList(ta.value, ta.selectionStart, ta.selectionEnd)
            if (!list) return
            e.preventDefault()
            const old = ta.value
            let from = 0
            while (from < old.length && from < list.value.length && old[from] === list.value[from]) from++
            let tail = 0
            while (
              tail < old.length - from &&
              tail < list.value.length - from &&
              old[old.length - 1 - tail] === list.value[list.value.length - 1 - tail]
            )
              tail++
            ta.setSelectionRange(from, old.length - tail)
            if (!document.execCommand('insertText', false, list.value.slice(from, list.value.length - tail))) {
              props.input.setText(list.value)
              ta.value = list.value
            }
            ta.selectionStart = ta.selectionEnd = list.caret
          }}
        />
        <Show
          when={talk()}
          keyed
          fallback={
            <>
              <div class="col-start-1 flex min-w-0 items-center gap-0.5 pb-1.5 pl-2">
                <label
                  class="flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-lg text-mute hover:bg-ink/5 hover:text-ink max-md:size-9"
                  title="Attach files"
                >
                  <Paperclip size={15} />
                  <input
                    data-ui="input"
                    type="file"
                    multiple
                    class="sr-only"
                    aria-label="Attach files"
                    onChange={(e) => {
                      props.input.addFiles([...(e.currentTarget.files ?? [])])
                      e.currentTarget.value = ''
                    }}
                  />
                </label>
                {props.left}
              </div>
              <div class="col-start-3 flex min-w-0 items-center gap-1.5 pt-0.5 pr-2 pb-2">
                {props.right(<MicButton onClick={dictation.toggle} />)}
              </div>
            </>
          }
        >
          {(t) => (
            <DictationStrip
              talk={t}
              onDone={() => void dictation.finish()}
              send={<SendButton disabled={t.phase() !== 'listening'} onClick={() => void submit(false)} />}
            />
          )}
        </Show>
      </div>
    </div>
  )
}

export function InputError(props: { text: string; onClose: () => void }) {
  return (
    <Show when={props.text}>
      <div role="alert" class="mb-2 flex items-start gap-1 text-[12.5px] text-bad">
        <span class="min-w-0 flex-1 py-1 wrap-anywhere">{props.text}</span>
        <button
          data-ui="button"
          type="button"
          aria-label="Dismiss"
          class="flex size-7 shrink-0 items-center justify-center rounded-lg hover:bg-ink/5 max-md:size-9"
          onClick={() => props.onClose()}
        >
          <X size={13} />
        </button>
      </div>
    </Show>
  )
}

export function SendButton(props: { disabled?: boolean; onClick: () => void; label?: string }) {
  return (
    <button
      data-ui="button"
      aria-label={props.label ?? 'Send'}
      title={props.label ?? 'Send'}
      disabled={props.disabled}
      onClick={props.onClick}
      class="relative tap ml-1 flex size-8 shrink-0 items-center justify-center rounded-full bg-ink text-bg transition-opacity duration-100 hover:opacity-90 disabled:opacity-25"
    >
      <ArrowUp size={16} stroke-width={2.4} />
    </button>
  )
}

export const TOUCH = typeof matchMedia !== 'undefined' && matchMedia('(pointer: coarse)').matches

export function focusComposer() {
  requestAnimationFrame(() => {
    const ta = document.querySelector<HTMLTextAreaElement>('[data-composer]')
    ta?.focus()
    ta?.setSelectionRange(ta.value.length, ta.value.length)
  })
}

export type Waiting = { text: string; onShow?: () => void }

export function Composer(props: { thread: Thread; waiting?: Waiting }) {
  const input = useInput(() => props.thread.id)
  const { error, setError } = input
  const uploading = () => !!uploadOf(props.thread.id)
  const awake = () => state.machines[props.thread.machine ?? '']?.status === 'connected'
  createEffect(() => {
    if (!awake() || hubDown()) return
    const target = landsAt(props.thread.id)
    for (const item of outgoing(input.images(), input.files())) sendFile(target, item, deviceToken())
  })
  const busy = () => holdsTurn(props.thread.status)
  const place = () => ({ thread: props.thread.id })
  const away = () => {
    const m = props.thread.machine ? state.machines[props.thread.machine] : undefined
    if (!m || !paired(m.provider) || m.status === 'connected') return null
    return `${m.name} isn't answering. Messages send when it's back.`
  }
  const send = async (now = false) => {
    if (!input.hasContent() || uploading()) return
    setError('')
    const thread = props.thread.id
    const queued = busy() && !now
    const sent = input.freeze()
    const release = holdSending(thread, sent.text, sent.images)
    input.clear(sent)
    await deliver(thread, sent, queued).finally(release)
  }
  const deliver = async (thread: string, sent: Sent, queued: boolean) => {
    const items = outgoing(sent.images, sent.files)
    let saved: Uploaded[] = []
    if (items.length) {
      try {
        saved = await upload(thread, items)
      } catch (e) {
        giveBack(thread, sent)
        if (!(e instanceof UploadCancelled)) setError(errorText(e))
        return
      }
    }
    const parts = partsOf(sent.text, [...sent.uploaded, ...saved], sent.dictated)
    if (!parts.length) return
    showSent(sent.images, saved)
    const client = crypto.randomUUID()
    const pending = addPending(thread, parts, queued, client)
    try {
      const r = await call({
        op: 'send',
        thread,
        input: parts,
        queue: queued,
        client_id: client,
      })
      settlePending(thread, pending, r.queued)
    } catch (e) {
      dropPending(thread, pending)
      if (e instanceof Withdrawn && !e.edit) return
      giveBack(thread, { ...sent, files: [], uploaded: [...sent.uploaded, ...saved.filter((f) => !f.media_type)] }, true)
      if (e instanceof Withdrawn) focusComposer()
      else setError(errorText(e))
    }
  }
  const waking = () => {
    const m = props.thread.machine ? state.machines[props.thread.machine] : undefined
    return m && m.status !== 'connected' ? m.name : null
  }
  const current = () => {
    const view = state.views[props.thread.id]
    return view?.harness && view.harness.kind !== props.thread.agent ? undefined : view
  }
  const pickers = SettingsPickers({
    get settings() {
      return props.thread.settings
    },
    get agent() {
      return props.thread.agent
    },
    get harness() {
      return threadHarness(props.thread.id)
    },
    get machine() {
      return props.thread.machine ? state.machines[props.thread.machine] : undefined
    },
    get session() {
      return current()
    },
    get efforts() {
      return current()?.efforts
    },
    get mode() {
      return current()?.permissionMode
    },
    onChange: (s) => {
      setError('')
      void call({ op: 'update_thread', thread: props.thread.id, settings: s })
        .then(() => rememberPick(props.thread.agent, s))
        .catch((e) => setError(errorText(e)))
    },
    get busy() {
      return holdsTurn(props.thread.status) || !!state.working[props.thread.id]
    },
    get offers() {
      return offers(state.harnesses, props.thread.machine ? state.machines[props.thread.machine] : undefined)
    },
    onSwitch: (agent, s) => {
      setError('')
      void call({ op: 'switch_agent', thread: props.thread.id, agent, settings: s })
        .then(() => rememberPick(agent, s))
        .catch((e) => setError(errorText(e)))
    },
  })
  const edit = (parts: InputPart[]) => {
    const text = parts.flatMap((p) => (p.type === 'text' ? [p.text] : [])).join('\n')
    const now = input.text().trimEnd()
    if (text) input.setText(now ? `${now}\n\n${text}` : text)
    if (parts.some((p) => p.type === 'dictated')) input.setDictated(true)
    const pics = parts.filter(isPicture)
    if (pics.length)
      void Promise.all(pics.map(pictureFile))
        .then((got) => input.setImages((xs) => [...xs, ...got.flatMap((f) => picked(f) ?? [])]))
        .catch((e) => setError(errorText(e)))
    const savedFiles = parts.flatMap((p) =>
      p.type === 'file' ? [{ name: p.name, path: p.path, size: p.size, media_type: p.media_type, hub_copy: p.hub_copy }] : [],
    )
    if (savedFiles.length) input.setUploaded((xs) => [...xs, ...savedFiles])
    focusComposer()
  }
  createEffect(() => {
    if (!state.restore[props.thread.id]?.parts.length) return
    const back = takeRestored(props.thread.id)
    if (!back) return
    untrack(() => {
      if (back.replace) input.setText(back.parts.map((p) => textOf(p)).join('\n\n'))
      for (const p of back.parts) edit(back.replace ? p.filter((x) => x.type !== 'text') : p)
    })
  })
  return (
    <div class="px-4 pt-2 pb-3 max-md:pb-1.5 sm:px-6">
      <div class="mx-auto max-w-3xl">
        <InputError text={error()} onClose={() => setError('')} />
        <Show when={away()}>
          <div class="mb-2 text-[12.5px] text-mute">{away()}</div>
        </Show>
        <Show when={uploadOf(props.thread.id)}>
          {(p) => <UploadBar progress={p()} waking={waking()} onCancel={() => cancelUpload(props.thread.id)} />}
        </Show>
        <RemindersTray thread={props.thread.id} />
        <Show when={props.waiting}>{(w) => <WaitingBar waiting={w()} />}</Show>
        <QueueTray thread={props.thread} onEdit={edit} />
        <InputBox
          input={input}
          placeholder={
            TOUCH
              ? busy()
                ? 'Queue a message'
                : 'Ask anything'
              : busy()
                ? `Enter queues it, ${keyLabel('mod+enter')} sends it now`
                : 'Ask anything, / for commands'
          }
          onSubmit={(now) => void send(now)}
          place={place}
          commands={current()?.slashCommands}
          left={
            <>
              {pickers.mode}
              <ResumeChip thread={props.thread.id} />
            </>
          }
          right={(mic) => (
            <>
              <ContextPill thread={props.thread.id} class={`${boxButton} ${busy() && input.hasContent() ? '@max-md:hidden' : ''}`} />
              {pickers.model}
              {mic}
              <Show when={busy()}>
                <button
                  data-ui="button"
                  aria-label="Stop"
                  title="Stop"
                  class="relative tap ml-1 flex size-8 shrink-0 items-center justify-center rounded-full border border-line text-ink hover:border-bad hover:text-bad"
                  onClick={() => {
                    cancelUpload(props.thread.id)
                    void stopThread(props.thread.id).catch((e) => setError(errorText(e)))
                  }}
                >
                  <Square size={12} fill="currentColor" />
                </button>
              </Show>
              <Show when={!busy() || input.hasContent() || uploading()}>
                <SendButton
                  disabled={!input.hasContent() || uploading()}
                  onClick={() => void send()}
                  label={uploading() ? 'Uploading…' : busy() ? 'Queue' : 'Send'}
                />
              </Show>
            </>
          )}
        />
      </div>
    </div>
  )
}

function WaitingBar(props: { waiting: Waiting }) {
  return (
    <div role="status" class="mb-2 flex min-h-9 items-center gap-2 rounded-xl bg-warn/10 py-1 pr-1 pl-3 text-[13px] max-md:min-h-11">
      <span class="size-2 shrink-0 rounded-full bg-warn" />
      <span class="min-w-0 flex-1">{props.waiting.text}</span>
      <Show when={props.waiting.onShow}>
        {(show) => (
          <button
            data-ui="button"
            class="flex h-7 shrink-0 items-center gap-1 rounded-md px-2 font-medium hover:bg-ink/[0.06] max-md:h-9"
            onClick={() => show()()}
          >
            <ArrowUp size={13} />
            Show it
          </button>
        )}
      </Show>
    </div>
  )
}

const textOfParts = (parts: InputPart[]) =>
  parts
    .flatMap((p) => (p.type === 'text' ? [p.text] : []))
    .join(' ')
    .replace(/\s+/g, ' ')
    .trim()

const trayBtn =
  'flex h-7 shrink-0 items-center justify-center rounded-md text-mute hover:bg-ink/[0.06] hover:text-ink disabled:pointer-events-none disabled:opacity-40 max-md:h-9'

function QueueTray(props: { thread: Thread; onEdit: (parts: InputPart[]) => void }) {
  const items = () => state.queues[props.thread.id] ?? []
  const waiting = () => (state.pending[props.thread.id] ?? []).filter((p) => p.queued)
  const count = () => items().length + waiting().length
  const held = () => props.thread.status === 'error'
  const keptHere = () => state.connection === 'runner-linked' && state.conn === 'open' && hubDown()
  const outOfReach = () => hubDown() && !keptHere()
  const forHub = () => keptHere() || (!items().length && waiting().every((p) => waitsForHub(p.client)))
  const away = () => {
    const id = items().find((q) => q.waits_for)?.waits_for
    return id ? (state.machines[id]?.name ?? 'the computer') : null
  }
  const [busy, setBusy] = createSignal(false)
  const [error, setError] = createSignal('')
  const act = async (q: Queued, send: boolean, then?: () => void) => {
    if (busy()) return
    setBusy(true)
    setError('')
    try {
      await call({ op: 'unqueue', thread: props.thread.id, item: q.id, send })
      then?.()
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  return (
    <Show when={count() > 0}>
      <section aria-label="Queued messages" class="mx-3 rounded-t-xl border border-b-0 border-line bg-panel px-1.5 pt-1.5 pb-1 sm:mx-4">
        <div class="flex items-center gap-2 px-2 pt-0.5 pb-1 text-[11.5px]">
          <span class="font-medium text-mute">
            <span class="num">{count()}</span> queued
          </span>
          <span class="truncate" classList={{ 'text-warn': held() && !away() && !forHub(), 'text-faint': !held() || !!away() || forHub() }}>
            {forHub()
              ? 'Sends when the hub is back'
              : away()
                ? `Sends when ${away()} is back`
                : held()
                  ? 'Held: the last turn failed'
                  : 'Sends when the agent is done'}
          </span>
        </div>
        <ul class="max-h-[30dvh] overflow-y-auto">
          <For each={items()}>
            {(q) => {
              const text = () => {
                const told = hubNote(q.input)
                if (told === null) return textOfParts(q.input)
                const { title, what } = readNote(told)
                return [title, what].filter(Boolean).join(' ')
              }
              const isImageFile = (p: InputPart) => p.type === 'file' && !!p.media_type?.startsWith('image/')
              const pics = () => q.input.filter((p) => isPicture(p) || isImageFile(p)).length
              const attached = () => q.input.filter((p): p is Extract<InputPart, { type: 'file' }> => p.type === 'file' && !isImageFile(p))
              return (
                <li class="flex min-w-0 items-center gap-1 rounded-lg py-0.5 pr-0.5 pl-2 hover:bg-ink/[0.035]">
                  <Show when={pics()}>
                    <span
                      class="inline-flex shrink-0 items-center gap-0.5 text-[11.5px] text-faint"
                      title={`${pics()} image${pics() === 1 ? '' : 's'}`}
                    >
                      <ImageIcon size={13} />
                      <Show when={pics() > 1}>
                        <span class="num">{pics()}</span>
                      </Show>
                    </span>
                  </Show>
                  <Show when={attached().length}>
                    <span
                      class="inline-flex shrink-0 items-center gap-0.5 text-[11.5px] text-faint"
                      title={attached()
                        .map((f) => f.name)
                        .join(', ')}
                    >
                      <FileGlyph size={13} />
                      <Show when={attached().length > 1}>
                        <span class="num">{attached().length}</span>
                      </Show>
                    </span>
                  </Show>
                  <span class="min-w-0 flex-1 truncate text-[13px] text-ink/85" title={text() || undefined}>
                    <Show when={senderOf(q.input)}>
                      {(from) => <span class="font-medium">{state.threads[from().thread]?.title ?? from().title}: </span>}
                    </Show>
                    {text() || attached()[0]?.name || 'Image'}
                  </span>
                  <Show when={!q.waits_for && !keptHere()}>
                    <button
                      data-ui="button"
                      class={`${trayBtn} px-2 text-[12px] font-medium`}
                      disabled={busy() || outOfReach()}
                      onClick={() => void act(q, true)}
                    >
                      Send now
                    </button>
                  </Show>
                  <Show when={hubNote(q.input) === null && !senderOf(q.input)}>
                    <button
                      data-ui="button"
                      class={`${trayBtn} w-7 max-md:w-9`}
                      aria-label="Edit"
                      title="Edit"
                      disabled={busy() || outOfReach()}
                      onClick={() => void act(q, false, () => props.onEdit(q.input))}
                    >
                      <Pencil size={13} />
                    </button>
                  </Show>
                  <button
                    data-ui="button"
                    class={`${trayBtn} w-7 max-md:w-9`}
                    aria-label="Remove"
                    title="Remove"
                    disabled={busy() || outOfReach()}
                    onClick={() => void act(q, false)}
                  >
                    <X size={14} />
                  </button>
                </li>
              )
            }}
          </For>
          <For each={waiting()}>
            {(p) => (
              <li class="flex min-w-0 items-center gap-1 py-0.5 pr-0.5 pl-2">
                <span class="min-w-0 flex-1 truncate py-1 text-[13px] text-mute">{textOfParts(p.parts) || 'Image'}</span>
                <Show when={waitsForHub(p.client)} fallback={<span class="shrink-0 px-1.5 text-[12px] text-faint">Queuing</span>}>
                  <button
                    data-ui="button"
                    class={`${trayBtn} w-7 max-md:w-9`}
                    aria-label="Edit"
                    title="Edit"
                    onClick={() => withdraw(p.client, true)}
                  >
                    <Pencil size={13} />
                  </button>
                  <button
                    data-ui="button"
                    class={`${trayBtn} w-7 max-md:w-9`}
                    aria-label="Remove"
                    title="Remove"
                    onClick={() => withdraw(p.client, false)}
                  >
                    <X size={14} />
                  </button>
                </Show>
              </li>
            )}
          </For>
        </ul>
        <Show when={error()}>
          <p class="px-2 pt-0.5 pb-1 text-[12px] text-bad">{error()}</p>
        </Show>
      </section>
    </Show>
  )
}

function RemindersTray(props: { thread: string }) {
  const items = () => state.live[props.thread]?.reminders ?? []
  const [cancelling, setCancelling] = createSignal<string | null>(null)
  const cancel = async (id: string) => {
    if (cancelling()) return
    setCancelling(id)
    const tell = toastHere()
    try {
      await call({ op: 'cancel_reminder', thread: props.thread, reminder: id })
    } catch (e) {
      tell(errorText(e))
    } finally {
      setCancelling(null)
    }
  }
  return (
    <Show when={items().length > 0}>
      <section aria-label="Reminders" class="mb-2 space-y-1">
        <For each={items()}>
          {(r) => (
            <div class="flex min-w-0 items-center gap-2 rounded-xl border border-line bg-panel px-3 py-1.5 text-[12.5px]">
              <Bell size={13} class="shrink-0 text-accent" />
              <Show when={!r.ci}>
                <span class="num shrink-0 font-medium text-ink">{clock(r.at)}</span>
              </Show>
              <span class="min-w-0 flex-1 truncate text-mute" title={r.message}>
                {r.message}
              </span>
              <button
                data-ui="button"
                type="button"
                aria-label={r.ci ? 'Stop waiting' : 'Cancel reminder'}
                title={r.ci ? 'Stop waiting' : 'Cancel reminder'}
                disabled={cancelling() === r.id}
                onClick={() => void cancel(r.id)}
                class={`${trayBtn} w-6 max-md:w-8`}
              >
                <X size={13} />
              </button>
            </div>
          )}
        </For>
      </section>
    </Show>
  )
}

function ResumeChip(props: { thread: string }) {
  const at = () => state.live[props.thread]?.continue_at ?? 0
  const off = () => !!state.live[props.thread]?.continue_off
  const [now, setNow] = createSignal(Date.now())
  const tick = window.setInterval(() => setNow(Date.now()), 20_000)
  onCleanup(() => clearInterval(tick))
  const [saving, setSaving] = createSignal(false)
  const toggle = async () => {
    setSaving(true)
    const tell = toastHere()
    try {
      await call({ op: 'set_resume', thread: props.thread, on: off() })
    } catch (e) {
      tell(errorText(e))
    } finally {
      setSaving(false)
    }
  }
  return (
    <Show when={at() > now() && state.settings?.auto_resume !== false}>
      <button
        data-ui="button"
        type="button"
        aria-pressed={!off()}
        disabled={saving()}
        title={
          off()
            ? `Corra won't continue this thread on its own. Tap to have it continue at ${clock(at())}.`
            : `Corra continues this thread at ${clock(at())}, once the usage limit has reset. Tap to turn that off.`
        }
        class="inline-flex h-7 shrink-0 items-center gap-1 rounded-lg px-2 text-[12.5px] whitespace-nowrap max-md:h-9"
        classList={{
          'font-medium text-accent hover:bg-accent/10': !off(),
          'text-mute hover:bg-ink/5 hover:text-ink': off(),
        }}
        onClick={() => void toggle()}
      >
        <RotateCw size={12} class="shrink-0" />
        <span class="max-md:hidden">Resume at {clock(at())}</span>
        <span class="md:hidden">{clock(at())}</span>
      </button>
    </Show>
  )
}
