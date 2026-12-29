import { Match, Show, Switch } from 'solid-js'
import { hubConfigured, hubDown, localActive, localUnsynced } from '../lib/state'
import { href } from '../lib/route'
import { atBottom } from '../lib/bottom'

type Hub = 'here' | 'reconnecting' | 'offline' | 'none'

const hub = (): Hub => {
  if (!hubDown()) return 'here'
  if (!hubConfigured()) return localActive() ? 'none' : 'here'
  return localActive() ? 'offline' : 'reconnecting'
}

function Words() {
  return (
    <Switch>
      <Match when={hub() === 'reconnecting'}>
        <span class="mt-[5px] size-2 shrink-0 rounded-full bg-warn pulse" />
        <span class="min-w-0">
          <span class="block font-medium text-ink">Reconnecting to the hub</span>
          <span class="block text-mute">Text sends when it’s back. Files need the hub.</span>
        </span>
      </Match>
      <Match when={hub() === 'offline'}>
        <span class="mt-[5px] size-2 shrink-0 rounded-full bg-warn" />
        <span class="min-w-0">
          <span class="block font-medium text-ink">The hub is offline</span>
          <span class="block text-mute">
            This computer still works.
            <Show when={localUnsynced() > 0}>
              {' '}
              <span class="num">{localUnsynced()}</span> to sync.
            </Show>
          </span>
        </span>
      </Match>
      <Match when={hub() === 'none'}>
        <span class="mt-[5px] size-2 shrink-0 rounded-full bg-ok" />
        <span class="min-w-0 text-mute">Only this computer, no hub</span>
      </Match>
    </Switch>
  )
}

const text = 'flex min-w-0 items-start gap-2.5 text-[12.5px] leading-[18px]'

export function HubRow() {
  return (
    <Show when={hub() !== 'here'}>
      <a
        ref={atBottom}
        href={href({ kind: 'settings', page: 'hub' })}
        role="status"
        class={`${text} shrink-0 border-t border-sidebar-border px-4 py-2.5 hover:bg-ink/[0.03]`}
      >
        <Words />
      </a>
    </Show>
  )
}

export function HubNote() {
  return (
    <Show when={hub() === 'reconnecting' || hub() === 'offline'}>
      <div
        role="status"
        class={`${text} pointer-events-none fixed top-16 left-1/2 z-30 w-max max-w-[calc(100vw-2rem)] -translate-x-1/2 rounded-xl border border-line bg-raised px-3.5 py-2 shadow-[var(--shadow)]`}
      >
        <Words />
      </div>
    </Show>
  )
}
