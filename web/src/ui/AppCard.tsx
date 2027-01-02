import { For, Match, Switch, createEffect, createSignal, on, onCleanup, type JSX } from 'solid-js'
import { framesOf, hostFor, policyOf, rulesOf, wishesOf, type Display } from '../lib/apppage'
import { restoreDraft } from '../lib/feed'
import { listed } from '../lib/format'
import { TALLEST, blobOf, pageText } from '../lib/shown'
import { mode } from '../lib/theme'
import type { AppPage } from '../proto/AppPage'
import { Btn } from './controls'
import { PageFrame, type FrameHold } from './PageFrame'

const EMPTY_AFTER = 12_000

type Asking = { kind: 'link' | 'message'; text: string; answer: (yes: boolean) => void }

export function AppCard(props: { thread: string; page: AppPage; seq?: number; ended?: boolean }) {
  const [run, setRun] = createSignal(0)
  const [granted, setGranted] = createSignal<string[]>([])
  const allow = (names: string[]) => {
    setGranted(names)
    setRun(run() + 1)
  }
  return <For each={[run()]}>{() => <Running {...props} granted={granted()} allow={allow} />}</For>
}

function Running(props: {
  thread: string
  page: AppPage
  seq?: number
  ended?: boolean
  granted: string[]
  allow: (names: string[]) => void
}) {
  let hold: FrameHold | undefined
  const [ready, setReady] = createSignal(false)
  const [empty, setEmpty] = createSignal(false)
  const [full, setFull] = createSignal(false)
  const [asking, setAsking] = createSignal<Asking>()
  const [dismissed, setDismissed] = createSignal(false)
  const rules = () => rulesOf(props.page)
  const wishes = () => wishesOf(rules()).filter((w) => !props.granted.includes(w.name))

  const ask = (kind: Asking['kind'], text: string) => {
    if (asking()) return Promise.resolve(false)
    return new Promise<boolean>((answer) => {
      setAsking({
        kind,
        text,
        answer: (yes) => {
          setAsking(undefined)
          answer(yes)
        },
      })
    })
  }
  onCleanup(() => asking()?.answer(false))

  const host = hostFor({
    page: () => props.page,
    thread: props.thread,
    seq: () => props.seq,
    room: () => ({
      width: hold?.width() ?? 0,
      height: hold?.full() ? innerHeight : TALLEST,
      display: hold?.full() ? 'fullscreen' : 'inline',
    }),
    granted: () => props.granted,
    say: (message) => hold?.say(message),
    ready: () => setReady(true),
    size: (height) => hold?.tall(height),
    link: (url) => ask('link', url),
    write: (text) => ask('message', text),
    display: (wanted: Display) => {
      if (wanted === 'inline' || hold?.used()) hold?.setFull(wanted === 'fullscreen')
      return hold?.full() ? 'fullscreen' : 'inline'
    },
  })

  createEffect(
    on([ready, () => props.page.status, () => props.page.result?.sha256, () => props.ended], ([now, status]) => {
      if (!now) return
      host.input()
      if (status === 'running' && !props.ended) return
      const file = props.page.result
      if (!file) return host.end(undefined)
      void blobOf(file)
        .then(async (b) => JSON.parse(await b.text()) as object)
        .then(host.end, () => host.end(undefined))
    }),
  )
  createEffect(on(mode, () => ready() && requestAnimationFrame(host.look), { defer: true }))
  createEffect(on(full, () => ready() && requestAnimationFrame(host.resized), { defer: true }))

  const watch = (h: FrameHold) => {
    createEffect(() => {
      if (!h.seen() || h.drawn() || ready()) return
      const late = window.setTimeout(() => setEmpty(true), EMPTY_AFTER)
      onCleanup(() => clearTimeout(late))
    })
  }

  const open = (a: Asking) => {
    window.open(a.text, '_blank', 'noopener,noreferrer')
    a.answer(true)
  }
  const take = (a: Asking) => {
    restoreDraft(props.thread, [[{ type: 'text', text: a.text }]])
    hold?.setFull(false)
    a.answer(true)
  }

  return (
    <PageFrame
      src="/app.html"
      title={props.page.title || props.page.tool}
      from={props.page.server}
      known={props.page.html.sha256}
      load={() => pageText(props.page.html)}
      rules={() => ({ policy: policyOf(rules()), frames: framesOf(rules()) })}
      allow={wishesOf(rules())
        .filter((w) => props.granted.includes(w.name))
        .map((w) => `${w.allow} *`)
        .join('; ')}
      bare={rules().border === false}
      waiting={
        <span class="flex items-center gap-2" role="status">
          <span class="size-2 shrink-0 rounded-full bg-accent pulse" />
          Loading the page
        </span>
      }
      problem={empty() ? 'This page stayed empty.' : undefined}
      onAgain={() => props.allow(props.granted)}
      hold={(h) => {
        hold = h
        createEffect(() => setFull(h.full()))
        watch(h)
      }}
      hear={(said) => host.hear(said as object)}
      strip={
        <Switch>
          <Match when={asking()}>
            {(a) => (
              <Strip
                text={
                  a().kind === 'link' ? (
                    <>
                      It wants to open <span class="font-mono text-[12px] break-all text-ink">{a().text}</span>
                    </>
                  ) : (
                    <>
                      It wrote a message for you: <span class="line-clamp-3 whitespace-pre-line text-ink">{a().text}</span>
                    </>
                  )
                }
                yes={a().kind === 'link' ? 'Open' : 'Put it in the message box'}
                onYes={() => (a().kind === 'link' ? open(a()) : take(a()))}
                onNo={() => a().answer(false)}
              />
            )}
          </Match>
          <Match when={!dismissed() && wishes().length}>
            <Strip
              text={`It asks for ${listed(wishes().map((w) => w.what))}.`}
              yes="Allow"
              onYes={() => props.allow([...props.granted, ...wishes().map((w) => w.name)])}
              onNo={() => setDismissed(true)}
            />
          </Match>
        </Switch>
      }
    />
  )
}

function Strip(props: { text: JSX.Element; yes: string; onYes: () => void; onNo: () => void }) {
  return (
    <div
      role="status"
      class="flex shrink-0 flex-wrap items-center justify-end gap-x-3 gap-y-2 border-t border-line bg-panel px-3.5 py-2 text-[12.5px] text-mute"
    >
      <span class="min-w-0 flex-1 basis-52 wrap-anywhere">{props.text}</span>
      <span class="flex items-center gap-1">
        <Btn small class="max-md:h-10" onClick={() => props.onYes()}>
          {props.yes}
        </Btn>
        <Btn small kind="ghost" class="max-md:h-10" onClick={() => props.onNo()}>
          No
        </Btn>
      </span>
    </div>
  )
}
