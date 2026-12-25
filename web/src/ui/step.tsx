import { Show, type JSX } from 'solid-js'
import { Dynamic } from 'solid-js/web'
import Brain from '~glyph/brain'
import ChatDots from '~glyph/chat-circle-dots'
import Checks from '~glyph/list-checks'
import FileText from '~glyph/file-text'
import Globe from '~glyph/globe-hemisphere-west'
import ImageGlyph from '~glyph/image'
import Mobile from '~glyph/device-mobile'
import PencilLine from '~glyph/pencil-simple-line'
import Robot from '~glyph/robot'
import Search from '~glyph/magnifying-glass'
import Terminal from '~glyph/terminal-window'
import TestTube from '~glyph/test-tube'
import Wrench from '~glyph/wrench'
import type { StepKind } from '../lib/steps'
import { stepFile } from '../lib/steps'
import type { GlyphProps } from './glyph'
import { FileIcon } from './fileicon'

const GLYPHS: Record<StepKind, (props: GlyphProps) => JSX.Element> = {
  read: FileText,
  find: Search,
  edit: PencilLine,
  run: Terminal,
  test: TestTube,
  web: Globe,
  agent: Robot,
  ask: ChatDots,
  think: Brain,
  phone: Mobile,
  picture: ImageGlyph,
  plan: Checks,
  tool: Wrench,
}

export function StepGlyph(props: { kind: StepKind; live?: boolean; size?: number; class?: string }) {
  return (
    <span class={`step-glyph ${props.class ?? ''}`} data-step={props.kind} data-live={props.live ? '' : undefined}>
      <Dynamic component={GLYPHS[props.kind]} size={props.size ?? 17} />
    </span>
  )
}

export function StepPile(props: { kinds: readonly StepKind[] }) {
  return (
    <span class="step-pile" aria-hidden="true">
      {props.kinds.slice(0, 6).map((k) => (
        <StepGlyph kind={k} size={14} />
      ))}
    </span>
  )
}

export function StepWhat(props: { name: string; detail: string; plain?: boolean; live?: boolean; short?: boolean }) {
  const file = () => stepFile(props.name, props.detail)
  return (
    <Show
      when={file()}
      fallback={
        <span
          class="min-w-0 truncate"
          classList={{
            'font-mono text-[12px]': !props.plain,
            'text-[13px]': !!props.plain,
            'text-ink/85': !props.live,
            breathes: props.live,
          }}
        >
          {props.detail}
        </span>
      }
    >
      {(f) => (
        <span class="flex min-w-0 items-center gap-1.5" title={props.detail}>
          <FileIcon path={f().file} size={15} />
          <span class="flex min-w-0 font-mono text-[12px]">
            <Show when={!props.short && f().dir}>
              <span class="min-w-0 truncate text-faint">{f().dir}</span>
            </Show>
            <span class="max-w-full shrink-0 truncate text-ink/85">{f().file}</span>
            <span class="shrink-0 whitespace-pre text-faint">{f().more}</span>
          </span>
        </span>
      )}
    </Show>
  )
}

export function LineCount(props: { added?: number; removed?: number }) {
  return (
    <Show when={props.added || props.removed}>
      <span class="num ml-auto flex shrink-0 gap-1.5 pl-2 font-mono text-[11.5px]">
        <Show when={props.added}>
          <span class="text-ok">+{props.added}</span>
        </Show>
        <Show when={props.removed}>
          <span class="text-bad">−{props.removed}</span>
        </Show>
      </span>
    </Show>
  )
}
