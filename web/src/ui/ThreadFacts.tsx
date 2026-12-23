import { Show, type JSX } from 'solid-js'
import GitBranch from 'lucide-solid/icons/git-branch'
import { poppedOut } from '../lib/layout'
import { setPanel } from '../lib/panel'
import { checkDot, threadFacts } from '../lib/threadFacts'
import { AccessMark } from './AccessMark'
import { Changed } from './PanelToggle'
import { ThreadUsage } from './ThreadUsage'

const press = 'flex h-7 shrink-0 items-center gap-1.5 rounded-lg px-2 hover:bg-ink/5 hover:text-ink max-md:h-9'

const ROUND = 2 * Math.PI * 5.5

function Ring(props: { full: number }) {
  return (
    <svg viewBox="0 0 14 14" class="size-3.5 shrink-0 -rotate-90" fill="none" stroke="currentColor" stroke-width="2.2" aria-hidden="true">
      <circle cx="7" cy="7" r="5.5" opacity="0.25" />
      <circle cx="7" cy="7" r="5.5" stroke-linecap="round" stroke-dasharray={`${ROUND * Math.min(1, props.full)} ${ROUND}`} />
    </svg>
  )
}

export function UnderBox(props: { children: JSX.Element }) {
  return (
    <div
      data-ui="facts"
      class="@container/facts num flex h-7 items-center gap-0.5 overflow-hidden px-1.5 text-[12.5px] whitespace-nowrap text-mute max-md:h-9 max-md:px-1"
    >
      {props.children}
    </div>
  )
}

export function ThreadFacts(props: { thread: string; mode: JSX.Element }) {
  const f = threadFacts(props.thread)
  const what = () => {
    const c = f.changed()
    return [f.branch() && `Branch ${f.branch()}`, c.files && `${c.added} lines added and ${c.removed} removed`].filter(Boolean).join(', ')
  }
  return (
    <UnderBox>
      {props.mode}
      <AccessMark thread={props.thread} class={press} />
      <Show when={what()}>
        <button
          data-ui="button"
          type="button"
          class={`${press} min-w-0 shrink! @max-[270px]/facts:hidden`}
          aria-label={what()}
          title={what()}
          onClick={() => setPanel({ kind: 'diff' })}
        >
          <Show when={f.branch()}>
            {(b) => (
              <>
                <GitBranch size={13} class="shrink-0 opacity-75" />
                <span class="max-w-60 min-w-4 truncate">{b()}</span>
              </>
            )}
          </Show>
          <span class="flex" classList={{ 'max-md:hidden': !poppedOut() }}>
            <Changed thread={props.thread} />
          </span>
        </button>
      </Show>
      <Show when={f.pr()}>
        {(p) => (
          <a
            href={p().url}
            target="_blank"
            rel="noopener noreferrer"
            aria-label={p().title}
            title={p().title}
            class={`${press} @max-[340px]/facts:hidden md:@max-[440px]/facts:hidden`}
          >
            #{p().number}
            <span class={`size-[7px] shrink-0 rounded-full ${checkDot[p().tone]}`} />
          </a>
        )}
      </Show>
      <div class="flex-1" />
      <ThreadUsage thread={props.thread} class={`${press} @max-[300px]/facts:hidden`}>
        {(cost) => cost()}
      </ThreadUsage>
      <Show when={f.context()}>
        {(c) => (
          <span
            tabindex="0"
            role="img"
            aria-label={c().hint}
            title={c().hint}
            class="flex h-7 shrink-0 items-center gap-1.5 rounded-lg px-2"
            classList={{ 'text-warn': (c().full ?? 0) >= 0.8 }}
          >
            {c().used}
            <Show when={c().full}>{(full) => <Ring full={full()} />}</Show>
          </span>
        )}
      </Show>
    </UnderBox>
  )
}
