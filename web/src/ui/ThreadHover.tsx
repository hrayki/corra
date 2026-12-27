import { Show, createEffect, createSignal, onCleanup } from 'solid-js'
import { Portal } from 'solid-js/web'
import { recallChanges, refreshChanges } from '../lib/changes'
import { escapeCloses } from '../lib/keymap'
import { isAwake, threadMachine } from '../lib/machines'
import { hubConnected, state } from '../lib/state'
import { threadFacts } from '../lib/threadFacts'
import { pushToast } from '../lib/toast'
import { finderOf } from './Find'
import { ThreadCard } from './cards'
import { LazyPane } from './controls'
import { learnUsage } from '../lib/askUsage'

const REST_MS = 450
const NEXT_MS = 140
const LEAVE_MS = 180
const FACTS_MS = 600
const CARD = 336
const GAP = 6
const EDGE = 8

type Over = { thread: string; row: HTMLElement }

const [over, setOver] = createSignal<Over | null>(null)
let timer: number | undefined
let near: string | undefined
let pinned = false

const after = (ms: number, act: () => void) => {
  clearTimeout(timer)
  timer = window.setTimeout(act, ms)
}

function close() {
  clearTimeout(timer)
  near = undefined
  pinned = false
  setOver(null)
}

function learn(thread: string): Promise<unknown> {
  if (!hubConnected()) return Promise.resolve()
  const m = threadMachine(thread)
  return Promise.race([
    Promise.allSettled([m && isAwake(m) ? refreshChanges(thread) : recallChanges(thread), learnUsage(thread), ThreadCard.preload()]),
    new Promise((done) => window.setTimeout(done, FACTS_MS)),
  ])
}

export function threadHover(thread: () => string) {
  return {
    onPointerEnter: (e: PointerEvent & { currentTarget: HTMLElement }) => {
      if (e.pointerType !== 'mouse' || e.buttons || pinned) return
      const row = e.currentTarget
      const id = thread()
      if (row.getBoundingClientRect().right + GAP + CARD + EDGE > window.innerWidth) return
      if (over()?.thread === id) return clearTimeout(timer)
      near = id
      after(over() ? NEXT_MS : REST_MS, () => {
        void learn(id).then(() => {
          if (near === id && row.isConnected && state.threads[id]) setOver({ thread: id, row })
        })
      })
    },
    onPointerLeave: () => {
      if (pinned) return
      near = undefined
      after(LEAVE_MS, close)
    },
    onPointerDown: close,
  }
}

export function ThreadHover() {
  escapeCloses(over, close)
  createEffect(() => {
    if (!over()) return
    const press = (e: PointerEvent) => {
      const el = e.target instanceof Element ? e.target : null
      if (!el?.closest('[data-hover-card], [role="dialog"]')) close()
    }
    document.addEventListener('pointerdown', press, true)
    window.addEventListener('blur', close)
    window.addEventListener('resize', close)
    onCleanup(() => {
      document.removeEventListener('pointerdown', press, true)
      window.removeEventListener('blur', close)
      window.removeEventListener('resize', close)
    })
  })
  const place = (card: HTMLElement) => {
    const at = over()
    if (!at) return
    const row = at.row.getBoundingClientRect()
    const edge = at.row.closest('[data-ui="sidebar"]')!.getBoundingClientRect().right
    card.style.left = `${edge + GAP}px`
    card.style.top = `${Math.max(EDGE, Math.min(row.top - GAP, window.innerHeight - card.offsetHeight - EDGE))}px`
  }
  return (
    <Show when={over()} keyed>
      {(at) => (
        <Show when={state.threads[at.thread]}>
          <Portal>
            <div
              ref={(card) => {
                const grows = new ResizeObserver(() => place(card))
                grows.observe(card)
                onCleanup(() => grows.disconnect())
              }}
              data-hover-card
              class="fixed z-20 flex max-h-[calc(100dvh-1rem)] flex-col"
              style={{ width: `${CARD}px` }}
              onPointerEnter={() => clearTimeout(timer)}
              onPointerLeave={() => {
                if (!pinned) after(LEAVE_MS, close)
              }}
              onPointerDown={() => (pinned = true)}
            >
              <LazyPane what="this card">
                <ThreadCard
                  facts={threadFacts(at.thread)}
                  onFind={finderOf(at.thread)}
                  onError={(m) => pushToast(m)}
                  onLeave={close}
                  onAct={close}
                />
              </LazyPane>
            </div>
          </Portal>
        </Show>
      )}
    </Show>
  )
}

export const closeThreadHover = close
