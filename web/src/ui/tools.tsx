import { For, Show, createEffect, createMemo, createResource } from 'solid-js'
import type { ToolOutput } from '../proto/ToolOutput'
import type { JsonValue } from '../proto/serde_json/JsonValue'
import { shortPath } from '../lib/format'
import { Picture, isPicture, pictureSrc } from './pictures'
import { langOfPath } from '../lib/langs'
import { highlightCode } from '../lib/markdown'
import { copies } from './rightclick'
import { ShowMore, drawnLines } from './longlist'

export function ToolDetail(props: { name: string; input: JsonValue | null | undefined; output?: ToolOutput | null }) {
  const name = () => props.name
  const i = () => (props.input && typeof props.input === 'object' ? props.input : {}) as Record<string, any>
  const out = () => props.output?.text ?? ''
  const patches = () =>
    (Array.isArray(i().changes) ? (i().changes as { path?: string; diff?: string; kind?: { type?: string } }[]) : []).filter((c) => c.diff)
  const hasDiff = () =>
    patches().length > 0 ||
    (name() === 'Edit' && (i().old_string !== undefined || i().new_string !== undefined)) ||
    (name() === 'MultiEdit' && Array.isArray(i().edits))
  const hasWrite = () => name() === 'Write' && i().content !== undefined
  const command = () => String(i().command ?? i().CommandLine ?? '')
  const hasBash = () => name() === 'Bash' && !!command()
  const script = () => (name() === 'Script' && typeof i().code === 'string' ? (i().code as string) : undefined)
  const shown = () => {
    const obj = i()
    if (!props.input || Object.keys(obj).length === 0) return undefined
    const { title: _t, path: _p, ...rest } = obj
    return Object.keys(rest).length > 0 ? rest : undefined
  }
  return (
    <div class="space-y-2">
      <For each={patches()}>
        {(c) => (
          <div>
            <Show when={patches().length > 1}>
              <div class="mb-1 font-mono text-[11.5px] text-mute">{shortPath(c.path ?? '')}</div>
            </Show>
            <Patch text={c.diff!} added={c.kind?.type === 'add'} removed={c.kind?.type === 'delete'} />
          </div>
        )}
      </For>
      <Show when={hasDiff() && !patches().length}>
        <For each={name() === 'MultiEdit' ? ((i().edits as any[]) ?? []) : [i()]}>
          {(e) => <MiniDiff before={String(e.old_string ?? '')} after={String(e.new_string ?? '')} />}
        </For>
      </Show>
      <Show when={hasWrite()}>
        <CodeBlock code={String(i().content ?? '')} path={String(i().file_path ?? '')} />
      </Show>
      <Show when={hasBash()}>
        <Pre text={`$ ${command()}`} copy={command()} />
      </Show>
      <Show when={script()}>{(code) => <CodeBlock code={code()} path="script.js" />}</Show>
      <Show when={!hasDiff() && !hasWrite() && !hasBash() && !script() && shown()}>
        <Pre text={JSON.stringify(shown(), null, 2)} />
      </Show>
      <Show when={out() && (!(hasDiff() || hasWrite()) || props.output?.is_error)}>
        <Pre text={out()} error={props.output?.is_error} />
      </Show>
      <For each={props.output?.images ?? []}>
        {(im) => (isPicture(im) ? <Picture class="max-h-80 rounded-lg border border-line" src={pictureSrc(im)} /> : null)}
      </For>
    </div>
  )
}

export function Pre(props: { text: string; copy?: string; error?: boolean }) {
  const text = () => (props.text.length > 30000 ? props.text.slice(0, 30000) + '\n…' : props.text)
  return (
    <pre
      data-ui="code-block"
      ref={(el) => copies(el, 'Copy', () => props.copy ?? props.text)}
      class="max-h-72 overflow-auto rounded-lg border border-line px-3 py-2 font-mono text-[12px] leading-[1.5] whitespace-pre-wrap"
      classList={{ 'text-bad': props.error }}
    >
      {text()}
    </pre>
  )
}

export function CodeBlock(props: { code: string; path?: string; line?: number }) {
  let el!: HTMLDivElement
  const lang = () => (props.path ? langOfPath(props.path) : undefined)
  const [html] = createResource(
    () => [props.code, lang()] as const,
    ([code, l]) => (l ? highlightCode(code, l) : undefined),
  )
  createEffect(() => {
    const n = props.line
    if (!n || html.loading) return
    html()
    queueMicrotask(() => {
      const row = el?.querySelectorAll<HTMLElement>('.line')[n - 1]
      if (!row) return
      row.classList.add('jumped')
      const left = el.scrollLeft
      row.scrollIntoView({ block: 'center' })
      el.scrollLeft = left
    })
  })
  const plain = () => (props.code.length > 60000 ? props.code.slice(0, 60000) + '\n…' : props.code)
  return (
    <div
      data-ui="code-block"
      ref={(d) => {
        el = d
        copies(d, 'Copy code', () => props.code)
      }}
      class="max-h-96 overflow-auto rounded-lg border border-line font-mono text-[12px] leading-[1.55]"
    >
      <Show
        when={html()}
        fallback={
          <pre class="px-3 py-2 whitespace-pre">
            <Show when={props.line} fallback={plain()}>
              <For each={plain().split('\n')}>{(l) => [<span class="line">{l}</span>, '\n']}</For>
            </Show>
          </pre>
        }
      >
        <div class="[&_pre]:!bg-transparent [&_pre]:px-3 [&_pre]:py-2" innerHTML={html()} />
      </Show>
    </div>
  )
}

type Line = { t: ' ' | '+' | '-'; s: string }

export function lineDiff(a: string, b: string): Line[] {
  const A = a === '' ? [] : a.split('\n')
  const B = b === '' ? [] : b.split('\n')
  if (A.length * B.length > 250000) return [...A.map((s) => ({ t: '-' as const, s })), ...B.map((s) => ({ t: '+' as const, s }))]
  const n = A.length
  const m = B.length
  const dp = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1))
  for (let i = n - 1; i >= 0; i--)
    for (let j = m - 1; j >= 0; j--) dp[i][j] = A[i] === B[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1])
  const out: Line[] = []
  let i = 0
  let j = 0
  while (i < n && j < m) {
    if (A[i] === B[j]) {
      out.push({ t: ' ', s: A[i] })
      i++
      j++
    } else if (dp[i + 1][j] >= dp[i][j + 1]) out.push({ t: '-', s: A[i++] })
    else out.push({ t: '+', s: B[j++] })
  }
  while (i < n) out.push({ t: '-', s: A[i++] })
  while (j < m) out.push({ t: '+', s: B[j++] })
  return out
}

function Patch(props: { text: string; added: boolean; removed: boolean }) {
  const { room, more } = drawnLines()
  const signed = () => /^@@/m.test(props.text)
  const lines = createMemo(() => props.text.replace(/\n$/, '').split('\n'))
  const sign = (l: string) => (signed() ? l[0] : props.added ? '+' : props.removed ? '-' : ' ')
  return (
    <div
      data-ui="code-block"
      ref={(el) => copies(el, 'Copy diff', () => props.text)}
      class="max-h-80 overflow-auto rounded-lg border border-line py-1 font-mono text-[12px] leading-[1.5]"
    >
      <For each={lines().slice(0, room())}>
        {(l) => (
          <div class="flex px-2" classList={{ 'bg-ok/10': sign(l) === '+', 'bg-bad/10': sign(l) === '-', 'text-faint': sign(l) === '@' }}>
            <span class="w-4 shrink-0 select-none" classList={{ 'text-ok': sign(l) === '+', 'text-bad': sign(l) === '-' }}>
              {sign(l) === '+' || sign(l) === '-' ? sign(l) : ''}
            </span>
            <span class="min-w-0 whitespace-pre-wrap">{(signed() && l[0] !== '@' ? l.slice(1) : l) || '\n'}</span>
          </div>
        )}
      </For>
      <ShowMore left={lines().length - room()} what="lines" onMore={more} />
    </div>
  )
}

export function MiniDiff(props: { before: string; after: string }) {
  const { room, more } = drawnLines()
  const lines = createMemo(() => lineDiff(props.before, props.after))
  return (
    <div
      data-ui="code-block"
      ref={(el) =>
        copies(el, 'Copy diff', () =>
          lines()
            .map((l) => l.t + l.s)
            .join('\n'),
        )
      }
      class="max-h-80 overflow-auto rounded-lg border border-line py-1 font-mono text-[12px] leading-[1.5]"
    >
      <For each={lines().slice(0, room())}>
        {(l) => (
          <div class="flex px-2" classList={{ 'bg-ok/10': l.t === '+', 'bg-bad/10': l.t === '-' }}>
            <span
              class="w-4 shrink-0 select-none"
              classList={{ 'text-ok': l.t === '+', 'text-bad': l.t === '-', 'text-faint': l.t === ' ' }}
            >
              {l.t === ' ' ? '' : l.t}
            </span>
            <span class="min-w-0 whitespace-pre-wrap">{l.s || '\n'}</span>
          </div>
        )}
      </For>
      <ShowMore left={lines().length - room()} what="lines" onMore={more} />
    </div>
  )
}
