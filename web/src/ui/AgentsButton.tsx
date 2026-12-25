import { Show, createMemo } from 'solid-js'
import SquaresFour from '~glyph/squares-four'
import { keyLabel } from '../lib/keymap'
import { route } from '../lib/nav'
import { href } from '../lib/route'
import { liveStatus, state } from '../lib/state'

export function AgentsButton(props: { class: string }) {
  const asking = createMemo(
    () => Object.values(state.threads).filter((t) => !t.hidden_at && !t.settled_at && ['waiting', 'asks'].includes(liveStatus(t))).length,
  )
  const here = () => route().kind === 'agents'
  const label = () => (asking() ? `All agents, ${asking()} need you` : 'All agents')
  return (
    <a
      href={href({ kind: 'agents' })}
      class={`relative ${props.class}`}
      classList={{ 'bg-ink/[0.07] text-sidebar-text': here() }}
      aria-current={here() ? 'page' : undefined}
      aria-label={label()}
      title={`${label()} (${keyLabel('mod+j')})`}
    >
      <SquaresFour size={19} />
      <Show when={asking()}>
        {(n) => (
          <span class="num absolute top-0.5 right-0 flex h-[15px] min-w-[15px] items-center justify-center rounded-full px-1 text-[10px] leading-none font-bold agents-asking">
            {n()}
          </span>
        )}
      </Show>
    </a>
  )
}
