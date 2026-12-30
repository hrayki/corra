import '../../src/index.css'
import { Show } from 'solid-js'
import { render } from 'solid-js/web'
import { boot } from '../../src/lib/connect'
import { state } from '../../src/lib/state'
import { ThreadPane } from '../../src/ui/ThreadPane'

export type Moves = { steps: { by: number; room: number }[]; blank: number }

declare global {
  interface Window {
    watchLines: () => () => Moves
  }
}

const scroller = () => document.querySelector<HTMLElement>('[data-ui="timeline"] .overflow-y-auto')!

function linesInView() {
  const view = scroller().getBoundingClientRect()
  const lines = new Map<string, number>()
  for (const el of document.querySelectorAll<HTMLElement>('[data-ui="content"] [data-find]')) {
    const { top, bottom } = el.getBoundingClientRect()
    if (bottom > view.top && top < view.bottom) lines.set(el.dataset.find!, top)
  }
  return lines
}

window.watchLines = () => {
  const moves: Moves = { steps: [], blank: 0 }
  let last = linesInView()
  let on = true
  let room = scroller().scrollTop
  const look = () => {
    if (!on) return
    const now = linesInView()
    if (!now.size) moves.blank++
    const id = [...last.keys()].find((line) => now.has(line))
    const by = id === undefined ? 0 : now.get(id)! - last.get(id)!
    if (Math.abs(by) > 1.5) moves.steps.push({ by: Math.round(by), room: Math.round(room) })
    last = now
    room = scroller().scrollTop
    requestAnimationFrame(look)
  }
  requestAnimationFrame(look)
  return () => {
    on = false
    return moves
  }
}

void boot()

render(
  () => (
    <div class="flex h-screen flex-col">
      <Show when={state.threads.long}>
        <ThreadPane id="long" />
      </Show>
    </div>
  ),
  document.getElementById('root')!,
)
