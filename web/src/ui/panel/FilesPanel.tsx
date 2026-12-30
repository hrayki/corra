import { For, Match, Show, Switch, createEffect, createMemo, createSignal, on } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import ChevronRight from 'lucide-solid/icons/chevron-right'
import Download from '~glyph/download-simple'
import FolderIcon from '~glyph/folder'
import Search from '~glyph/magnifying-glass'
import { createKept } from '../../lib/kept'
import { call } from '../../lib/transport'
import { state, turnsDone } from '../../lib/state'
import { cancelDownload, download, downloadStarting, progressLine, runningIn, startingIn, startingLabel } from '../../lib/download'
import { backCloses } from '../../lib/nav'
import { FileIcon } from '../fileicon'
import { panel } from '../../lib/panel'
import { filesEndingIn, inside, rankFiles } from '../../lib/filelinks'
import { Btn } from '../controls'
import { CodeBlock } from '../tools'
import { isFile } from '../rightclick'
import { ShowMore, drawnFirst } from '../longlist'
import { Markdown } from '../Markdown'
import { folderBasename, machineAway, projectOf } from '../../lib/machines'
import { NOT_KEPT, WakeNotice } from './WakeNotice'
import { errorText } from '../../lib/action'
import { agoText } from '../../lib/format'
import type { DirEntry } from '../../proto/DirEntry'
import type { FileContent } from '../../proto/FileContent'

type Opened = { path: string; line?: number; find?: boolean }

function DownloadButton(props: { thread: string; path: string; name: string; label: string; size: number; class: string }) {
  const busy = () => downloadStarting(props.thread, props.path)
  const label = () => (busy() ? startingLabel(props.thread) : props.label)
  return (
    <button
      data-ui="button"
      type="button"
      aria-label={label()}
      title={label()}
      disabled={busy()}
      class={props.class}
      classList={{ 'opacity-100! text-ink': busy() }}
      onClick={() => void download(props.thread, props.path, props.name)}
    >
      <Download size={props.size} class={busy() ? 'pulse' : undefined} />
    </button>
  )
}

function StartingDownloads(props: { thread: string }) {
  return (
    <Show when={startingIn(props.thread).length + runningIn(props.thread).length}>
      <div class="shrink-0 border-t border-line py-1.5">
        <For each={startingIn(props.thread)}>
          {(d) => (
            <div class="flex min-w-0 items-center gap-2 px-3 py-1 text-[12.5px]">
              <Download size={13} class="pulse shrink-0 text-mute" />
              <span class="min-w-0 truncate">{d.name}</span>
              <span class="ml-auto shrink-0 text-mute">{startingLabel(props.thread)}</span>
            </div>
          )}
        </For>
        <For each={runningIn(props.thread)}>
          {(d) => (
            <div class="flex min-w-0 items-center gap-2 px-3 py-1 text-[12.5px]">
              <Download size={13} class="shrink-0 text-mute" />
              <span class="min-w-0 truncate">{d.name}</span>
              <span class="num ml-auto shrink-0 text-mute">{progressLine(d)}</span>
              <Btn small kind="ghost" onClick={() => cancelDownload(props.thread, d.id.slice(d.id.indexOf('\n') + 1))}>
                Cancel
              </Btn>
            </div>
          )}
        </For>
      </div>
    </Show>
  )
}

export function FilesPanel(props: { thread: string }) {
  const [open, setOpen] = createSignal<Opened | null>(null)
  const [shown, setShown] = createSignal<string | null>(null)
  const [selected, setSelected] = createSignal<string | null>(null)
  const [reading, setReading] = createSignal(false)
  const [q, setQ] = createSignal('')
  const [again, setAgain] = createSignal(0)
  const show = (o: Opened) => {
    setAgain(again() + 1)
    if (o.line !== undefined || open()?.line !== undefined || (o.path !== shown() && o.path !== open()?.path)) {
      setOpen(o)
      setShown(null)
    }
    setSelected(o.path)
    setReading(true)
  }
  const reveal = (dir: string) => {
    setQ('')
    setSelected(dir)
    setReading(false)
  }
  createEffect(
    on(panel, (p) => {
      if (p?.kind === 'files' && p.path) show({ path: inside(state.threads[props.thread]?.cwd ?? '', p.path), line: p.line, find: true })
    }),
  )
  const [listed, setListed] = createSignal(false)
  createEffect(() => {
    if (!reading()) setListed(true)
  })
  backCloses(q, () => setQ(''))
  backCloses(
    () => reading() && listed(),
    () => setReading(false),
  )
  const away = 'invisible pointer-events-none'
  return (
    <div data-ui="files-panel" class="flex h-full flex-col">
      <WakeNotice thread={props.thread} compact />
      <div class="relative min-h-0 flex-1">
        <div class="absolute inset-0 flex flex-col" classList={{ [away]: reading() }}>
          <FindBox thread={props.thread} q={q()} setQ={setQ} onOpen={(path) => show({ path })} />
          <div class="min-h-0 flex-1 overflow-auto py-1.5" classList={{ hidden: !!q().trim() }}>
            <Dir thread={props.thread} path="" depth={0} onOpen={(path) => show({ path })} selected={selected()} />
          </div>
        </div>
        <Show when={open()} keyed>
          {(o) => (
            <div class="absolute inset-0 overflow-auto" classList={{ [away]: !reading() }}>
              <FileView
                thread={props.thread}
                path={o.path}
                line={o.line}
                find={o.find}
                again={again()}
                onShown={(path) => {
                  setShown(path)
                  setSelected(path)
                }}
                onPick={(path) => show({ path, line: o.line })}
                onBack={() => setReading(false)}
                onReveal={reveal}
              />
            </div>
          )}
        </Show>
      </div>
      <StartingDownloads thread={props.thread} />
    </div>
  )
}

async function projectFiles(thread: string): Promise<string[]> {
  const repos = ['.', ...(projectOf(thread)?.repos.map((r) => r.name) ?? [])]
  const listed = await Promise.all(
    repos.map(async (repo) => {
      const r = await call({ op: 'git', thread, repo, args: ['ls-files', '--cached', '--others', '--exclude-standard'] }).catch(
        () => undefined,
      )
      if (r?.code !== 0) return undefined
      return r.stdout
        .split('\n')
        .filter(Boolean)
        .map((f) => (repo === '.' ? f : `${repo}/${f}`))
    }),
  )
  const lists = listed.filter((l) => l !== undefined)
  if (!lists.length) throw new Error('Search needs a git repo. Browse the folders instead.')
  return [...new Set(lists.flat())].sort()
}

function FindBox(props: { thread: string; q: string; setQ: (q: string) => void; onOpen: (path: string) => void }) {
  const [want, setWant] = createSignal(false)
  const files = createKept(
    'project-files',
    () => want() && { thread: props.thread },
    (a) => projectFiles(a.thread),
    { when: () => !machineAway(props.thread) },
  )
  const results = createMemo(() => rankFiles(files.value() ?? [], props.q))
  const [active, setActive] = createSignal(0)
  createEffect(on(results, () => setActive(0)))
  const key = (e: KeyboardEvent) => {
    const n = results().length
    if (e.key === 'ArrowDown' && n) setActive((active() + 1) % n)
    else if (e.key === 'ArrowUp' && n) setActive((active() - 1 + n) % n)
    else if (e.key === 'Enter' && results()[active()]) props.onOpen(results()[active()])
    else if (e.key === 'Escape' && props.q) props.setQ('')
    else return
    e.preventDefault()
  }
  return (
    <>
      <div class="flex shrink-0 items-center gap-1.5 px-2.5 pt-2.5 pb-1">
        <div class="flex h-8 min-w-0 flex-1 items-center gap-2 rounded-lg bg-ink/[0.045] px-2.5 text-mute focus-within:bg-ink/[0.075]">
          <Search size={13} class="shrink-0" />
          <input
            data-ui="input"
            aria-label="Find a file"
            placeholder="Find a file"
            class="min-w-0 flex-1 bg-transparent text-[13px] text-ink placeholder:text-faint"
            value={props.q}
            onInput={(e) => props.setQ(e.currentTarget.value)}
            onFocus={() => (want() && !machineAway(props.thread) ? void files.ask() : setWant(true))}
            onKeyDown={key}
          />
        </div>
        <DownloadButton
          thread={props.thread}
          path="."
          name={`${folderBasename(state.threads[props.thread]?.cwd)}.zip`}
          label="Download folder as zip"
          size={14}
          class="flex size-8 shrink-0 items-center justify-center rounded-lg text-mute hover:bg-ink/5 hover:text-ink max-md:size-10"
        />
      </div>
      <Show when={props.q.trim()}>
        <div class="min-h-0 flex-1 overflow-auto py-1.5">
          <For
            each={results()}
            fallback={
              <p class="px-3 py-1.5 text-[12.5px] text-faint">
                {files.value() ? 'No files match.' : files.asking() ? 'Loading' : files.error() ? errorText(files.error()) : NOT_KEPT}
              </p>
            }
          >
            {(path, i) => {
              const slash = path.lastIndexOf('/')
              return (
                <button
                  data-ui="button"
                  class="flex w-full min-w-0 items-baseline gap-2 px-3 py-[5px] text-left text-[12.5px] hover:bg-ink/5"
                  classList={{ 'bg-ink/[0.06]': i() === active() }}
                  onMouseMove={() => setActive(i())}
                  onClick={() => props.onOpen(path)}
                >
                  <span class="shrink-0">{path.slice(slash + 1)}</span>
                  <span class="min-w-0 truncate text-[11.5px] text-faint">{path.slice(0, Math.max(slash, 0))}</span>
                </button>
              )
            }}
          </For>
        </div>
      </Show>
    </>
  )
}

function Crumbs(props: { path: string; onReveal: (dir: string) => void }) {
  const parts = () => props.path.split('/').filter(Boolean)
  const local = () => !/^[/~]/.test(props.path)
  return (
    <div
      ref={(el) =>
        createEffect(
          on(
            () => props.path,
            () => queueMicrotask(() => (el.scrollLeft = el.scrollWidth)),
          ),
        )
      }
      class="no-scrollbar flex min-w-0 flex-1 items-center overflow-x-auto font-mono text-[12px] whitespace-nowrap"
    >
      <For each={parts()}>
        {(part, i) => {
          const last = () => i() === parts().length - 1
          const label = () => (i() === 0 && props.path.startsWith('/') ? `/${part}` : part)
          return (
            <>
              <Show when={i() > 0}>
                <ChevronRight size={12} class="shrink-0 text-faint" />
              </Show>
              <Show
                when={!last() && local()}
                fallback={
                  <span class="px-1 py-0.5" classList={{ 'text-ink': last(), 'text-mute': !last() }}>
                    {label()}
                  </span>
                }
              >
                <button
                  data-ui="button"
                  class="rounded-sm px-1 py-0.5 text-mute hover:bg-ink/5 hover:text-ink"
                  title={`Show ${parts()
                    .slice(0, i() + 1)
                    .join('/')} in the files`}
                  onClick={() =>
                    props.onReveal(
                      parts()
                        .slice(0, i() + 1)
                        .join('/'),
                    )
                  }
                >
                  {label()}
                </button>
              </Show>
            </>
          )
        }}
      </For>
    </div>
  )
}

const createFolder = (thread: () => string, path: () => string) =>
  createKept(
    'folder',
    () => ({ thread: thread(), path: path() || '.' }),
    async (a) => (await call({ op: 'list_dir', thread: a.thread, path: a.path })).entries.filter((e) => e.name !== '.git'),
    { when: () => !machineAway(thread()), again: () => turnsDone(thread()), rows: 'name' },
  )

function Dir(props: { thread: string; path: string; depth: number; onOpen: (p: string) => void; selected: string | null }) {
  const list = createFolder(
    () => props.thread,
    () => props.path,
  )
  const under = () => ({ 'padding-left': `${12 + props.depth * 12}px` })
  const pathOf = (e: DirEntry) => (props.path ? `${props.path}/${e.name}` : e.name)
  const chosenAt = createMemo(
    () => (list.value() ?? []).findIndex((e) => props.selected === pathOf(e) || props.selected?.startsWith(`${pathOf(e)}/`)) + 1,
  )
  const { room, more } = drawnFirst(200, 500, chosenAt)
  const said = () => (list.asking() ? 'Loading' : list.error() ? errorText(list.error()) : NOT_KEPT)
  return (
    <Show
      when={list.value()}
      fallback={
        <p class="py-1.5 pr-3 text-[12px] text-mute" style={under()}>
          {said()}
        </p>
      }
    >
      {(entries) => (
        <>
          <For
            each={entries().slice(0, room())}
            fallback={
              <p class="py-1.5 pr-3 text-[12px] text-faint" style={under()}>
                Empty folder
              </p>
            }
          >
            {(e) => (
              <Node thread={props.thread} e={e} path={pathOf(e)} depth={props.depth} onOpen={props.onOpen} selected={props.selected} />
            )}
          </For>
          <div style={under()}>
            <ShowMore left={entries().length - room()} onMore={more} class="" />
          </div>
        </>
      )}
    </Show>
  )
}

function Node(props: { thread: string; e: DirEntry; path: string; depth: number; onOpen: (p: string) => void; selected: string | null }) {
  const [expanded, setExpanded] = createSignal(false)
  createEffect(() => {
    if (props.e.dir && (props.selected === props.path || props.selected?.startsWith(props.path + '/'))) setExpanded(true)
  })
  return (
    <>
      <div
        ref={(el) =>
          isFile(
            el,
            () => props.thread,
            () => props.path,
          )
        }
        class="group/row flex items-center hover:bg-ink/5"
        classList={{ 'bg-ink/[0.06] font-medium': props.selected === props.path }}
      >
        <button
          data-ui="button"
          ref={(b) =>
            createEffect(() => {
              if (props.selected === props.path) queueMicrotask(() => b.scrollIntoView({ block: 'nearest' }))
            })
          }
          class="flex min-w-0 flex-1 items-center gap-1.5 py-[3px] pr-1 text-left text-[12.5px] max-md:min-h-10"
          style={{ 'padding-left': `${10 + props.depth * 12}px` }}
          onClick={() => (props.e.dir ? setExpanded(!expanded()) : props.onOpen(props.path))}
        >
          {props.e.dir ? <FolderIcon size={15} class="shrink-0 text-mute" /> : <FileIcon path={props.e.name} size={15} />}
          <span class="truncate" classList={{ 'text-mute': props.e.name.startsWith('.') }}>
            {props.e.name}
          </span>
        </button>
        <DownloadButton
          thread={props.thread}
          path={props.path}
          name={props.e.dir ? `${props.e.name}.zip` : props.e.name}
          label={props.e.dir ? `Download ${props.e.name}.zip` : `Download ${props.e.name}`}
          size={12}
          class="mr-1.5 flex size-6 shrink-0 items-center justify-center rounded-sm text-faint opacity-0 transition-opacity hover:bg-ink/5 hover:text-ink group-hover/row:opacity-100 focus-visible:opacity-100 max-md:size-9 max-md:opacity-70"
        />
      </div>
      <Show when={props.e.dir && expanded()}>
        <Dir thread={props.thread} path={props.path} depth={props.depth + 1} onOpen={props.onOpen} selected={props.selected} />
      </Show>
    </>
  )
}

const IMAGE = /\.(png|jpe?g|gif|webp|avif|svg)$/i

type Found = FileContent | { matches: string[] }

async function locate(thread: string, path: string): Promise<string[]> {
  if (!filesEndingIn([path], path).length) return []
  return filesEndingIn(await projectFiles(thread).catch(() => []), path)
}

function FileView(props: {
  thread: string
  path: string
  line?: number
  find?: boolean
  again: number
  onShown: (path: string) => void
  onPick: (path: string) => void
  onBack: () => void
  onReveal: (dir: string) => void
}) {
  const file = createKept(
    'file',
    () => ({ thread: props.thread, path: props.path, find: props.find }),
    async (a): Promise<Found> => {
      const read = async (path: string) => ({ ...(await call({ op: 'read_file', thread: a.thread, path })), path })
      try {
        return await read(a.path)
      } catch (e) {
        const matches = a.find ? await locate(a.thread, a.path) : []
        if (matches.length === 1) return await read(matches[0])
        if (matches.length > 1) return { matches }
        throw e
      }
    },
    { when: () => !machineAway(props.thread), again: () => [turnsDone(props.thread), props.again] },
  )
  const got = file.value
  const read = () => {
    const f = got()
    return f && 'path' in f ? f : undefined
  }
  const matches = () => {
    const f = got()
    return f && 'matches' in f ? f.matches : undefined
  }
  const path = () => read()?.path ?? props.path
  createEffect(
    on(
      () => read()?.path,
      (p) => p && props.onShown(p),
    ),
  )
  const mime = () => {
    const ext = path().split('.').pop()?.toLowerCase()
    return ext === 'svg' ? 'image/svg+xml' : `image/${ext === 'jpg' ? 'jpeg' : ext}`
  }
  return (
    <div
      ref={(el) =>
        isFile(
          el,
          () => props.thread,
          () => path(),
        )
      }
    >
      <div class="sticky top-0 z-10 flex h-10 items-center gap-1 border-b border-line bg-bg pr-2 pl-1.5 max-md:h-12">
        <button
          data-ui="button"
          aria-label="Back to the files"
          title="Back to the files"
          class="flex size-7 shrink-0 items-center justify-center rounded-md text-mute hover:bg-ink/5 hover:text-ink max-md:size-10"
          onClick={() => props.onBack()}
        >
          <ArrowLeft size={15} />
        </button>
        <Crumbs path={path()} onReveal={props.onReveal} />
        <DownloadButton
          thread={props.thread}
          path={path()}
          name={path().split('/').pop() ?? path()}
          label="Download file"
          size={14}
          class="flex size-7 shrink-0 items-center justify-center rounded-md text-mute hover:bg-ink/5 hover:text-ink max-md:size-10"
        />
      </div>
      <Show when={read()?.truncated}>
        <div
          role="status"
          class="sticky top-10 z-10 flex flex-wrap items-center gap-2 border-b border-warn/40 bg-warn/10 px-3 py-2 text-[12.5px] text-ink max-md:top-12"
        >
          <span class="min-w-0 flex-1">Only part of this file is shown. Download the full file to see all of it.</span>
          <Btn small disabled={downloadStarting(props.thread, path())} onClick={() => void download(props.thread, path())}>
            <Download size={13} />
            {downloadStarting(props.thread, path()) ? startingLabel(props.thread) : 'Download full file'}
          </Btn>
        </div>
      </Show>
      <Show when={read() && file.error()}>
        <p class="border-b border-line px-3 py-2 text-[12px] text-mute">
          {errorText(file.error())} This is the file it showed {agoText(file.at()!)}.
        </p>
      </Show>
      <Switch
        fallback={<p class="p-4 text-[13px] text-mute">{file.asking() ? 'Loading' : file.error() ? errorText(file.error()) : NOT_KEPT}</p>}
      >
        <Match when={matches()}>
          {(list) => (
            <div class="p-4">
              <p class="text-[13px] text-mute">Several files match this name:</p>
              <div class="mt-2 space-y-0.5">
                <For each={list()}>
                  {(m) => (
                    <button
                      data-ui="button"
                      class="block w-full truncate rounded-md px-2 py-1 text-left font-mono text-[12.5px] hover:bg-ink/5"
                      onClick={() => props.onPick(m)}
                    >
                      {m}
                    </button>
                  )}
                </For>
              </div>
            </div>
          )}
        </Match>
        <Match when={read()}>
          {(f) => (
            <Show
              when={IMAGE.test(path()) && (f().base64 || f().text)}
              fallback={
                <Show
                  when={typeof f().text === 'string'}
                  fallback={
                    <div class="space-y-3 p-4">
                      <p class="text-[13px] text-mute">A binary file, {f().size.toLocaleString()} bytes.</p>
                      <Show when={!f().truncated}>
                        <Btn small disabled={downloadStarting(props.thread, path())} onClick={() => void download(props.thread, path())}>
                          <Download size={13} />
                          Download
                        </Btn>
                      </Show>
                    </div>
                  }
                >
                  <Show
                    when={/\.mdx?$/i.test(path())}
                    fallback={
                      <div class="[&>div]:max-h-none [&>div]:rounded-none [&>div]:border-0 [&>div]:bg-transparent">
                        <CodeBlock code={f().text!} path={path()} line={props.line} />
                      </div>
                    }
                  >
                    <div class="p-5">
                      <Markdown text={f().text!} thread={props.thread} base={path().split('/').slice(0, -1).join('/')} />
                    </div>
                  </Show>
                </Show>
              }
            >
              <img
                data-copies=""
                class="m-4 max-w-[90%] rounded-lg border border-line"
                alt={path().split('/').at(-1)}
                src={f().base64 ? `data:${mime()};base64,${f().base64}` : `data:image/svg+xml;utf8,${encodeURIComponent(f().text ?? '')}`}
              />
            </Show>
          )}
        </Match>
      </Switch>
    </div>
  )
}
