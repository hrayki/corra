import { Match, Show, Switch, createResource, onCleanup, onMount } from 'solid-js'
import Check from 'lucide-solid/icons/check'
import Download from '~glyph/download-simple'
import { FileIcon } from './fileicon'
import Folder from '~glyph/folder'
import {
  cancelDownload,
  cardShown,
  download,
  downloadOf,
  downloadStarting,
  onThisComputer,
  openFile,
  opensHere,
  progressLine,
  showFile,
  startingLabel,
} from '../lib/download'
import { bytes, shortPath } from '../lib/format'
import type { ItemBody } from '../proto/ItemBody'
import { Btn } from './controls'

export function DownloadCard(props: { thread?: string; item: Extract<ItemBody, { type: 'download' }>; cwd?: string }) {
  const filename = () => (props.item.dir ? `${props.item.name}.zip` : props.item.name)
  const title = () => props.item.label || filename()
  const thread = () => props.thread ?? ''
  const path = () => props.item.path
  onMount(() => onCleanup(cardShown(thread(), path())))
  const starting = () => downloadStarting(thread(), path())
  const saved = () => downloadOf(thread(), path())
  const running = () => (saved()?.status === 'running' ? saved() : undefined)
  const done = () => (saved()?.status === 'done' ? saved() : undefined)
  const here = () => onThisComputer(thread())
  const [opens] = createResource(
    () => here() && !props.item.dir && path(),
    (p) => opensHere(p),
  )
  const about = () => {
    const parts: string[] = []
    if (props.item.label) parts.push(here() && props.item.dir ? props.item.name : filename())
    if (props.item.dir) parts.push(here() ? 'Folder' : 'Folder archive')
    else if (props.item.size !== undefined) parts.push(bytes(props.item.size))
    const p = shortPath(path(), props.cwd)
    if (p && p !== title() && p !== filename()) parts.push(p)
    return parts.join(' · ')
  }
  const line = () => {
    const [now, was] = [running(), done()]
    if (starting()) return startingLabel(thread())
    if (now) return progressLine(now)
    if (was) return `In Downloads, ${bytes(was.size || was.got)}`
    return saved()?.status === 'failed' ? 'The download stopped' : about()
  }
  const finder = () => (
    <Btn small kind="ghost" onClick={() => void showFile(thread(), path())}>
      Show in folder
    </Btn>
  )
  const opener = () => (
    <Btn small onClick={() => void openFile(thread(), path())}>
      Open
    </Btn>
  )
  return (
    <div
      class="relative my-2 flex items-center gap-3 overflow-hidden rounded-xl border border-line bg-raised px-3.5 py-2.5"
      title={props.item.path}
    >
      <Show when={running()}>
        {(d) => (
          <span
            role="progressbar"
            aria-label={`Downloading ${title()}`}
            aria-valuenow={d().size ? Math.round((d().got / d().size) * 100) : undefined}
            class="absolute inset-y-0 left-0 bg-ink/[0.06]"
            classList={{ 'w-full pulse': !d().size }}
            style={{ width: d().size ? `${(d().got / d().size) * 100}%` : undefined }}
          />
        )}
      </Show>
      <span class="relative flex size-8 shrink-0 items-center justify-center rounded-lg bg-ink/[0.05] text-mute">
        <Show when={!done()} fallback={<Check size={16} class="text-ok" />}>
          {props.item.dir ? <Folder size={18} /> : <FileIcon path={props.item.name} size={20} />}
        </Show>
      </span>
      <div class="relative min-w-0 flex-1 leading-snug">
        <div class="truncate text-[13px] font-medium text-ink">{title()}</div>
        <Show when={line()}>
          {(text) => (
            <div class="num truncate text-[12px] text-mute" classList={{ pulse: starting() }}>
              {text()}
            </div>
          )}
        </Show>
      </div>
      <span class="relative flex shrink-0 items-center gap-1.5">
        <Switch
          fallback={
            <Btn small kind="primary" disabled={!props.thread} onClick={() => void download(thread(), path())}>
              <Download size={13} />
              Download
            </Btn>
          }
        >
          <Match when={here()}>
            {finder()}
            <Show when={opens()}>{opener()}</Show>
          </Match>
          <Match when={starting() || running()}>
            <Btn small onClick={() => cancelDownload(thread(), path())}>
              Cancel
            </Btn>
          </Match>
          <Match when={done()}>
            {(d) => (
              <>
                {finder()}
                <Show when={d().opens}>{opener()}</Show>
              </>
            )}
          </Match>
        </Switch>
      </span>
    </div>
  )
}
