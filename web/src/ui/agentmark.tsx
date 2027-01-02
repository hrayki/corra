import { Show, createMemo } from 'solid-js'
import type { AgentKind } from '../proto/AgentKind'
import type { Thread } from '../proto/Thread'
import { stepKind, stepLine, wantedLine, type StepKind } from '../lib/steps'
import { isManager } from '../lib/managers'
import { threadCwd } from '../lib/threadFacts'
import { state, threadWord } from '../lib/state'
import { statusTone, type Shown, type WordContext } from '../lib/status'
import { AgentIcon, NameTile } from './icons'
import { StepGlyph } from './step'

const BADGE: Partial<Record<Shown, string>> = {
  done: 'M4.5 12.5l5 5L19.5 7',
  error: 'M7 7l10 10M17 7L7 17',
}

export function ThreadMark(props: { t: Thread; status: Shown; size?: number; class?: string }) {
  return (
    <AgentMark
      agent={props.t.agent}
      manager={isManager(props.t) ? props.t.title : undefined}
      status={props.status}
      size={props.size}
      class={props.class}
    />
  )
}

export function AgentMark(props: { agent: AgentKind; manager?: string; status: Shown; size?: number; class?: string }) {
  const size = () => props.size ?? 26
  const asks = () => props.status === 'waiting'
  return (
    <span
      class={`agent-mark ${props.class ?? ''}`}
      data-status={props.status}
      style={{ width: `${size()}px`, height: `${size()}px` }}
      aria-hidden="true"
    >
      <Show when={props.status !== 'idle'}>
        <svg class="agent-ring" viewBox="0 0 30 30">
          <circle cx="15" cy="15" r="13.4" />
          <circle class="arc" cx="15" cy="15" r="13.4" />
        </svg>
      </Show>
      <Show when={props.manager} fallback={<AgentIcon agent={props.agent} size={Math.round(size() * 0.54)} class="agent-logo" />}>
        {(name) => <NameTile name={name()} size={props.status === 'idle' ? size() - 2 : size() - 7} />}
      </Show>
      <Show when={asks()}>
        <span class="agent-badge">!</span>
      </Show>
      <Show when={BADGE[props.status]}>
        {(d) => (
          <span class="agent-badge">
            <svg viewBox="0 0 24 24">
              <path d={d()} />
            </svg>
          </span>
        )}
      </Show>
    </span>
  )
}

export function DoingLine(props: { kind: StepKind; live: boolean; text: string }) {
  return (
    <span class="doing flex min-w-0 items-center gap-1.5">
      <StepGlyph kind={props.kind} live={props.live} size={14} />
      <span class="min-w-0 truncate">{props.text}</span>
    </span>
  )
}

export function Doing(props: { thread: Thread; status: Shown; context?: WordContext }) {
  const step = createMemo(() => state.doing[props.thread.id])
  const running = () => props.status === 'running'
  const word = () => threadWord(props.thread, props.status, props.context)
  return (
    <Show
      when={running() && step()}
      keyed
      fallback={
        <span class={`min-w-0 truncate font-medium ${statusTone[props.status]}`}>
          {(props.status === 'waiting' && wantedLine(step())) || word()}
        </span>
      }
    >
      {(s) => <DoingLine kind={stepKind(s.name, s.input)} live={s.status === 'running'} text={stepLine(s, threadCwd(props.thread.id))} />}
    </Show>
  )
}
