import { For, Show, createEffect, createMemo, createSignal, on } from 'solid-js'
import ChevronRight from 'lucide-solid/icons/chevron-right'
import { errorText } from '../../lib/action'
import { createKept } from '../../lib/kept'
import { call } from '../../lib/transport'
import { parseDiff, type FileDiff } from '../../lib/diff'
import { changesOf, refreshChanges, totals } from '../../lib/changes'
import type { ChangedFile } from '../../proto/ChangedFile'
import { agoText } from '../../lib/format'
import { isFile, copies } from '../rightclick'
import { machineAway, threadMachine } from '../../lib/machines'
import { NOT_KEPT, WakeNotice } from './WakeNotice'
import { FileIcon } from '../fileicon'
import { ShowMore, drawnLines } from '../longlist'

function plainGit(stderr: string) {
  if (/cannot change to|not a git repository|No such file or directory/i.test(stderr))
    return "This thread's folder isn't on its machine yet, so there's nothing to compare."
  return stderr.trim().split('\n')[0] || "Couldn't read the changes."
}

export function DiffPanel(props: { thread: string; file?: string }) {
  createEffect(
    on(
      () => props.thread,
      (t) => void refreshChanges(t),
    ),
  )
  return <Uncommitted thread={props.thread} focus={props.file} />
}

function Uncommitted(props: { thread: string; focus?: string }) {
  const c = () => changesOf(props.thread)
  const count = () => totals(props.thread).files
  const connected = () => threadMachine(props.thread)?.status === 'connected'
  const away = () => machineAway(props.thread)
  createEffect(
    on(connected, (ok) => {
      if (ok) void refreshChanges(props.thread)
    }),
  )
  return (
    <div data-ui="changes-panel">
      <WakeNotice thread={props.thread} compact />
      <Show when={c()?.error && c()!.at}>
        <p class="border-b border-line px-3 py-2 text-[12px] text-mute">
          {away() ? '' : `${plainGit(c()!.error!)} `}These are the changes it showed {agoText(c()!.at)}.
        </p>
      </Show>
      <Show
        when={count()}
        fallback={
          <Show
            when={c() && !c()!.error}
            fallback={<p class="p-5 text-[13px] text-mute">{away() ? NOT_KEPT : c()?.error ? plainGit(c()!.error!) : 'Loading'}</p>}
          >
            <p class="py-16 text-center text-[13px] text-faint">No changes</p>
          </Show>
        }
      >
        <For each={c()!.repos.filter((r) => r.files.length)}>
          {(r) => (
            <div>
              <Show when={r.repo !== '.'}>
                <div class="border-b border-line bg-panel px-3 py-1.5 text-[12px] font-medium text-mute">{r.repo}</div>
              </Show>
              <For each={r.files}>
                {(f) => <LazyFile thread={props.thread} repo={r.repo} base={r.base} f={f} focus={props.focus === f.path} />}
              </For>
            </div>
          )}
        </For>
      </Show>
    </div>
  )
}

function LazyFile(props: { thread: string; repo: string; base: string; f: ChangedFile; focus: boolean }) {
  const [open, setOpen] = createSignal(false)
  const diff = createKept(
    'diff',
    () => open() && { thread: props.thread, repo: props.repo, path: props.f.path, base: props.f.untracked ? undefined : props.base },
    async (a) => {
      const args = a.base
        ? ['diff', '--no-color', '--find-renames', a.base, '--', a.path]
        : ['diff', '--no-color', '--no-index', '--', '/dev/null', a.path]
      const res = await call({ op: 'git', thread: a.thread, repo: a.repo, args })
      if (res.code !== 0 && !(res.code === 1 && !a.base)) throw new Error(plainGit(res.stderr))
      return parseDiff(res.stdout)[0]
    },
    { when: () => !machineAway(props.thread), again: () => changesOf(props.thread)?.at },
  )
  const said = () => {
    if (diff.asking()) return 'Loading'
    if (machineAway(props.thread)) return NOT_KEPT
    return diff.error() ? errorText(diff.error()) : 'No difference'
  }
  let el!: HTMLDivElement
  createEffect(
    on(
      () => props.focus,
      (f) => {
        if (!f) return
        setOpen(true)
        queueMicrotask(() => el?.scrollIntoView({ block: 'start' }))
      },
    ),
  )
  return (
    <div
      ref={(d) => {
        el = d
        isFile(
          d,
          () => props.thread,
          () => (props.repo && props.repo !== '.' ? `${props.repo}/${props.f.path}` : props.f.path),
        )
      }}
      class="border-b border-line"
    >
      <button
        data-ui="button"
        class="sticky top-0 z-10 flex w-full items-center gap-2 bg-bg px-3 py-2 text-left text-[12px] hover:bg-panel max-md:min-h-11"
        aria-expanded={open()}
        onClick={() => setOpen(!open())}
      >
        <ChevronRight size={13} class="shrink-0 text-faint transition-transform duration-100" classList={{ 'rotate-90': open() }} />
        <FileIcon path={props.f.path} size={16} />
        <span class="min-w-0 flex-1 truncate font-mono" style={{ direction: 'rtl', 'text-align': 'left' }}>
          <bdi>{props.f.path}</bdi>
        </span>
        <Show when={props.f.untracked}>
          <span class="text-[11.5px] text-mute">new</span>
        </Show>
        <Show when={props.f.added}>
          <span class="num font-mono text-ok">+{props.f.added}</span>
        </Show>
        <Show when={props.f.removed}>
          <span class="num font-mono text-bad">−{props.f.removed}</span>
        </Show>
      </button>
      <Show when={open()}>
        <Show when={diff.value()} fallback={<p class="px-3 pb-2 text-[12px] text-mute">{said()}</p>}>
          {(d) => <Hunks f={d()} />}
        </Show>
      </Show>
    </div>
  )
}

const diffText = (f: FileDiff) => f.hunks.flatMap((h) => [h.header, ...h.lines.map((l) => l.kind + l.text)].filter(Boolean)).join('\n')

function Hunks(props: { f: FileDiff }) {
  const { room, more } = drawnLines()
  const from = createMemo(() => {
    let line = 0
    return props.f.hunks.map((h) => (line += h.lines.length) - h.lines.length)
  })
  const all = () => props.f.hunks.reduce((n, h) => n + h.lines.length, 0)
  return (
    <Show when={!props.f.binary} fallback={<p class="px-3 pb-2 text-[12px] text-mute">Binary file</p>}>
      <div ref={(el) => copies(el, 'Copy diff', () => diffText(props.f))} class="overflow-x-auto pb-1 font-mono text-[12px] leading-[1.5]">
        <For each={props.f.hunks}>
          {(h, hi) => (
            <Show when={from()[hi()] < room()}>
              <Show when={hi() > 0 || h.header}>
                <div class="bg-panel px-3 py-0.5 text-[11px] text-faint">{h.header || '⋯'}</div>
              </Show>
              <For each={h.lines.slice(0, room() - from()[hi()])}>
                {(l) => (
                  <div data-line class="flex min-w-max" classList={{ 'bg-ok/10': l.kind === '+', 'bg-bad/10': l.kind === '-' }}>
                    <span class="num w-10 shrink-0 pr-2 text-right text-faint select-none">{l.old ?? ''}</span>
                    <span class="num w-10 shrink-0 pr-2 text-right text-faint select-none">{l.new ?? ''}</span>
                    <span class="w-4 shrink-0 select-none" classList={{ 'text-ok': l.kind === '+', 'text-bad': l.kind === '-' }}>
                      {l.kind === ' ' ? '' : l.kind}
                    </span>
                    <span class="pr-4 whitespace-pre">{l.text || '\n'}</span>
                  </div>
                )}
              </For>
            </Show>
          )}
        </For>
      </div>
      <ShowMore left={all() - room()} what="lines" onMore={more} />
    </Show>
  )
}
