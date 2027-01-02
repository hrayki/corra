import { For, Match, Show, Switch, createResource, onCleanup } from 'solid-js'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import Download from '~glyph/download-simple'
import LinkGlyph from '~glyph/link-simple'
import { errorText } from '../lib/action'
import { bytes } from '../lib/format'
import { blobOf } from '../lib/shown'
import { blobSrc } from '../lib/upload'
import type { ImageRef } from '../proto/ImageRef'
import type { ToolPart } from '../proto/ToolPart'
import { FileIcon } from './fileicon'
import { Pre } from './pre'

const card = 'group flex items-center gap-3 rounded-xl border border-line bg-raised px-3.5 py-2.5 hover:border-faint'
const tile = 'flex size-8 shrink-0 items-center justify-center rounded-lg bg-ink/[0.05] text-mute'

const nameOf = (file: ImageRef, uri: string) => {
  const last = uri.split(/[?#]/)[0].split('/').filter(Boolean).at(-1)
  return file.name || last || 'file'
}

export function Parts(props: { parts: ToolPart[]; said: boolean }) {
  return (
    <For each={props.parts}>
      {(p) => (
        <Switch>
          <Match when={p.type === 'sound' && p.file}>{(file) => <Sound file={file()} />}</Match>
          <Match when={p.type === 'file' && p}>
            {(f) => (
              <a href={blobSrc(f().file.sha256, f().file.media_type)} download={nameOf(f().file, f().uri)} class={card}>
                <span class={tile}>
                  <FileIcon path={nameOf(f().file, f().uri)} size={20} />
                </span>
                <span class="min-w-0 flex-1 leading-snug">
                  <span class="block text-[13px] font-medium wrap-anywhere text-ink">{nameOf(f().file, f().uri)}</span>
                  <span class="num block text-[12px] text-mute">{bytes(f().file.size)}</span>
                </span>
                <Download size={15} class="shrink-0 text-faint group-hover:text-ink" />
              </a>
            )}
          </Match>
          <Match when={p.type === 'link' && p}>{(l) => <LinkPart link={l()} />}</Match>
          <Match when={p.type === 'structured' && !props.said && p}>{(s) => <Pre text={JSON.stringify(s().value, null, 2)} />}</Match>
        </Switch>
      )}
    </For>
  )
}

function LinkPart(props: { link: Extract<ToolPart, { type: 'link' }> }) {
  const words = () => (
    <>
      <span class={tile}>
        <LinkGlyph size={18} />
      </span>
      <span class="min-w-0 flex-1 leading-snug">
        <span class="block text-[13px] font-medium wrap-anywhere text-ink">{props.link.name}</span>
        <Show when={props.link.description}>
          <span class="line-clamp-2 text-[12px] text-mute">{props.link.description}</span>
        </Show>
        <span class="block truncate text-[12px] text-mute" title={props.link.uri}>
          {props.link.uri.replace(/^https:\/\//, '')}
        </span>
      </span>
    </>
  )
  return (
    <Show when={/^https?:\/\//i.test(props.link.uri)} fallback={<div class={card}>{words()}</div>}>
      <a href={props.link.uri} target="_blank" rel="noopener noreferrer" class={card}>
        {words()}
        <ArrowUpRight size={15} class="shrink-0 text-faint group-hover:text-ink" />
      </a>
    </Show>
  )
}

function Sound(props: { file: ImageRef }) {
  const [src] = createResource(
    () => props.file,
    async (file) => {
      const url = URL.createObjectURL(new Blob([await blobOf(file)], { type: file.media_type }))
      onLeave.push(url)
      return url
    },
  )
  const onLeave: string[] = []
  onCleanup(() => onLeave.forEach((url) => URL.revokeObjectURL(url)))
  return (
    <Show when={!src.error} fallback={<p class="text-[12.5px] text-bad">{errorText(src.error)}</p>}>
      <audio controls src={src()} class="h-10 w-full max-w-md" />
    </Show>
  )
}
