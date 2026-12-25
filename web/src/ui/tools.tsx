import { For, Show, createEffect, createMemo, createResource } from 'solid-js'
import type { ToolOutput } from '../proto/ToolOutput'
import type { JsonValue } from '../proto/serde_json/JsonValue'
import { shortPath } from '../lib/format'
import { Picture, isPicture, pictureSrc } from './pictures'
import { highlightCode, langOfPath } from '../lib/markdown'
import { mcpParts } from '../lib/toolnames'

export type Summary = { verb: string; detail: string; full?: string; plain?: boolean }

function partialField(json: string | undefined, key: string): string | undefined {
  if (!json) return undefined
  const m = json.match(new RegExp(`"${key}"\\s*:\\s*"((?:[^"\\\\]|\\\\.)*)`))
  if (!m) return undefined
  try {
    return JSON.parse(`"${m[1]}"`)
  } catch {
    return m[1]
  }
}

const CORRA_TOOLS: Record<string, [verb: string, detail?: string]> = {
  agents_get: ['Read the agent settings'],
  agents_remove_skill: ['Removed skill', 'name'],
  agents_set_skill: ['Saved skill', 'name'],
  agents_update: ['Changed the agent settings'],
  env_attach: ['Changed a project’s env vars', 'project'],
  env_list: ['Listed env vars'],
  env_remove: ['Removed env var', 'env'],
  env_set: ['Saved env var', 'label'],
  files_fetch: ['Fetched file', 'path'],
  files_list: ['Listed files', 'path'],
  github_checks: ['Checked CI', 'ref'],
  github_comment: ['Commented on GitHub', 'body'],
  github_issue_create: ['Opened issue', 'title'],
  github_list: ['Listed GitHub', 'what'],
  github_pr_create: ['Opened pull request', 'title'],
  github_pr_merge: ['Merged pull request', 'number'],
  github_pr_update: ['Updated pull request', 'number'],
  github_repo_create: ['Created repo', 'name'],
  github_run_logs: ['Read CI logs'],
  github_run_rerun: ['Ran CI again'],
  github_view: ['Read on GitHub', 'number'],
  machines_destroy: ['Deleted machine', 'machine'],
  machines_list: ['Listed machines'],
  machines_sleep: ['Put machine to sleep', 'machine'],
  machines_wake: ['Woke machine', 'machine'],
  phone_forward: ['Forwarded a port to the phone', 'port'],
  phone_install: ['Installed an app on the phone'],
  phone_key: ['Pressed on the phone', 'key'],
  phone_screenshot: ['Took a phone screenshot'],
  phone_start: ['Started the phone'],
  phone_stop: ['Stopped the phone'],
  phone_swipe: ['Swiped on the phone'],
  phone_tap: ['Tapped on the phone', 'text'],
  phone_type: ['Typed on the phone', 'text'],
  phone_ui: ['Read the phone’s screen'],
  projects_list: ['Listed projects'],
  projects_save: ['Saved project', 'project'],
  projects_setup: ['Checked project setup', 'project'],
  reminders_cancel: ['Cancelled reminder'],
  reminders_list: ['Listed reminders'],
  reminders_set: ['Set reminder', 'message'],
  secret_request: ['Asked you for', 'name'],
  threads_follow: ['Followed thread'],
  threads_list: ['Listed threads'],
  threads_read: ['Read a thread'],
  threads_search: ['Searched threads', 'query'],
  threads_send: ['Messaged a thread', 'message'],
  threads_settle: ['Settled a thread'],
  threads_start: ['Started threads'],
  threads_stop: ['Stopped a thread'],
  usage_limits: ['Checked usage limits'],
}

export function toolSummary(name: string, input: JsonValue | null | undefined, live?: string, cwd?: string): Summary {
  const i = (input && typeof input === 'object' && !Array.isArray(input) ? input : {}) as Record<string, any>
  const f = (k: string) => i[k] ?? partialField(live, k)
  const path = (k: string) => shortPath(f(k) ?? f('path') ?? f('title'), cwd)
  switch (name) {
    case 'Bash': {
      const cmd = f('command') ?? f('CommandLine')
      const desc = f('description') ?? (f('title') && f('title') !== cmd ? f('title') : undefined)
      return desc
        ? { verb: 'Ran', detail: String(desc), full: cmd ?? desc, plain: true }
        : { verb: 'Ran', detail: String(cmd ?? f('title') ?? '').split('\n')[0], full: cmd }
    }
    case 'Read':
      return { verb: 'Read', detail: path('file_path') }
    case 'Write':
      return { verb: 'Wrote', detail: path('file_path') }
    case 'Edit':
    case 'MultiEdit': {
      const more = Array.isArray(i.changes) ? i.changes.length - 1 : 0
      return { verb: 'Edited', detail: `${path('file_path')}${more > 0 ? ` and ${more} more` : ''}` }
    }
    case 'wait':
      return { verb: 'Waited for its agents', detail: '', plain: true }
    case 'closeAgent':
      return { verb: 'Closed an agent', detail: '', plain: true }
    case 'resumeAgent':
      return { verb: 'Resumed an agent', detail: '', plain: true }
    case 'sendInput':
      return { verb: 'Messaged an agent', detail: String(f('prompt') ?? '').split('\n')[0], plain: true }
    case 'Delete':
      return { verb: 'Deleted', detail: path('file_path'), plain: true }
    case 'Move':
      return { verb: 'Moved', detail: path('file_path'), plain: true }
    case 'NotebookEdit':
      return { verb: 'Edited', detail: path('notebook_path') }
    case 'Grep':
      return {
        verb: 'Searched',
        detail: `${f('pattern') ?? f('title') ?? ''}${i.path ? `  in ${shortPath(i.path, cwd)}` : ''}`,
      }
    case 'Glob':
      return { verb: 'Listed', detail: String(f('pattern') ?? '') }
    case 'WebFetch':
      return { verb: 'Fetched', detail: String(f('url') ?? f('title') ?? '') }
    case 'WebSearch':
      return { verb: 'Searched the web', detail: String(f('query') ?? '') }
    case 'Think':
      return { verb: 'Thought', detail: String(f('title') ?? ''), plain: true }
    case 'SwitchMode':
      return { verb: 'Switched mode', detail: String(f('title') ?? ''), plain: true }
    case 'Agent':
    case 'Task':
    case 'invoke_subagent':
      return { verb: 'Agent', detail: String(f('description') ?? f('Role') ?? '') }
    case 'TaskCreate':
      return { verb: 'Added task', detail: String(f('subject') ?? '') }
    case 'TaskUpdate':
      return { verb: 'Updated tasks', detail: String(f('subject') ?? '') }
    case 'TaskList':
    case 'TaskGet':
      return { verb: 'Checked tasks', detail: '' }
    case 'TodoWrite':
      return { verb: 'Updated tasks', detail: '' }
    case 'ToolSearch':
      return {
        verb: 'Loaded tools',
        detail: String(f('query') ?? '')
          .replace(/^select:/, '')
          .replace(/mcp__corra__/g, '')
          .replace(/corra\./g, ''),
      }
    case 'Skill':
      return { verb: 'Skill', detail: String(f('skill') ?? '') }
    case 'AskUserQuestion':
      return { verb: 'Asked you', detail: String(i.questions?.[0]?.question ?? '') }
    case 'ExitPlanMode':
      return { verb: 'Proposed a plan', detail: '' }
    case '':
      return { verb: 'Working', detail: '' }
    case 'acp:other':
      return { verb: String(f('title') ?? 'Tool'), detail: '', plain: true }
    default: {
      const parts = mcpParts(name)
      const m = parts ? [name, parts.server, parts.tool] : null
      if (m) {
        if (m[1] === 'corra' && m[2] === 'files_download') {
          return { verb: 'Shared download', detail: shortPath(f('path'), cwd) }
        }
        if (m[1] === 'corra' && m[2] === 'files_show') {
          return { verb: 'Showed', detail: String(f('title') ?? shortPath(f('path'), cwd)) }
        }
        if (m[1] === 'corra' && m[2].startsWith('exa_')) {
          const exa = m[2].slice(4)
          const urls = Array.isArray(i.urls) ? i.urls.filter((u): u is string => typeof u === 'string') : []
          const first =
            (f('query') as string | undefined) ??
            (urls.length ? urls.join(', ') : undefined) ??
            (f('instructions') as string | undefined) ??
            (f('prompt') as string | undefined) ??
            (Object.values(i).find((v) => typeof v === 'string') as string | undefined)
          const verb =
            exa === 'web_search_exa'
              ? 'Exa search'
              : exa === 'web_search_advanced_exa'
                ? 'Exa advanced search'
                : exa === 'web_fetch_exa'
                  ? 'Exa fetch'
                  : exa === 'agent_run'
                    ? 'Exa agent'
                    : `Exa ${exa.replace(/_/g, ' ')}`
          return {
            verb,
            detail: first ? first.split('\n')[0].slice(0, 120) : '',
          }
        }
        const undone =
          m[2] === 'threads_settle' && i.settled === false
            ? 'Reopened a thread'
            : m[2] === 'threads_follow' && i.follow === false
              ? 'Stopped following a thread'
              : undefined
        if (m[1] === 'corra' && undone) return { verb: undone, detail: '', plain: true }
        const own = m[1] === 'corra' ? CORRA_TOOLS[m[2]] : undefined
        if (own) {
          const [verb, key] = own
          const said = key ? f(key) : undefined
          return {
            verb,
            detail: String(said ?? '')
              .split('\n')[0]
              .slice(0, 120),
            plain: true,
          }
        }
        const what = m[2].replace(/_/g, ' ')
        const arg = Object.values(i).find((v) => typeof v === 'string') as string | undefined
        return {
          verb: m[1] === 'corra' ? what[0].toUpperCase() + what.slice(1) : `${m[1]}: ${what}`,
          detail: arg ? arg.split('\n')[0].slice(0, 120) : '',
        }
      }
      return { verb: name, detail: String(f('title') && f('title') !== name ? f('title') : '') }
    }
  }
}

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
  const hasBash = () => name() === 'Bash' && Boolean(i().command ?? i().CommandLine)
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
        <Pre text={`$ ${i().command ?? i().CommandLine ?? ''}`} />
      </Show>
      <Show when={!hasDiff() && !hasWrite() && !hasBash() && shown()}>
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

export function Pre(props: { text: string; error?: boolean }) {
  const text = () => (props.text.length > 30000 ? props.text.slice(0, 30000) + '\n…' : props.text)
  return (
    <pre
      data-ui="code-block"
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
    <div data-ui="code-block" ref={el} class="max-h-96 overflow-auto rounded-lg border border-line font-mono text-[12px] leading-[1.55]">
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
  const signed = () => /^@@/m.test(props.text)
  const lines = () => props.text.replace(/\n$/, '').split('\n')
  const sign = (l: string) => (signed() ? l[0] : props.added ? '+' : props.removed ? '-' : ' ')
  return (
    <div data-ui="code-block" class="max-h-80 overflow-auto rounded-lg border border-line py-1 font-mono text-[12px] leading-[1.5]">
      <For each={lines()}>
        {(l) => (
          <div class="flex px-2" classList={{ 'bg-ok/10': sign(l) === '+', 'bg-bad/10': sign(l) === '-', 'text-faint': sign(l) === '@' }}>
            <span class="w-4 shrink-0 select-none" classList={{ 'text-ok': sign(l) === '+', 'text-bad': sign(l) === '-' }}>
              {sign(l) === '+' || sign(l) === '-' ? sign(l) : ''}
            </span>
            <span class="min-w-0 whitespace-pre-wrap">{signed() && l[0] !== '@' ? l.slice(1) : l}</span>
          </div>
        )}
      </For>
    </div>
  )
}

export function MiniDiff(props: { before: string; after: string }) {
  const lines = createMemo(() => lineDiff(props.before, props.after))
  return (
    <div data-ui="code-block" class="max-h-80 overflow-auto rounded-lg border border-line py-1 font-mono text-[12px] leading-[1.5]">
      <For each={lines()}>
        {(l) => (
          <div class="flex px-2" classList={{ 'bg-ok/10': l.t === '+', 'bg-bad/10': l.t === '-' }}>
            <span
              class="w-4 shrink-0 select-none"
              classList={{ 'text-ok': l.t === '+', 'text-bad': l.t === '-', 'text-faint': l.t === ' ' }}
            >
              {l.t === ' ' ? '' : l.t}
            </span>
            <span class="min-w-0 whitespace-pre-wrap">{l.s}</span>
          </div>
        )}
      </For>
    </div>
  )
}
