import type { Step } from '../proto/Step'
import type { JsonValue } from '../proto/serde_json/JsonValue'
import { duration, shortPath } from './format.ts'
import { mcpParts } from './toolnames.ts'

export type Summary = { verb: string; detail: string; full?: string; plain?: boolean; told?: boolean }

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
  access_request: ['Asked you for access', 'why'],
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
  github_issue_update: ['Updated issue', 'number'],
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
  mcp_give: ['Handed out an MCP server', 'server'],
  mcp_list: ['Listed MCP servers'],
  mcp_remove: ['Removed MCP server', 'server'],
  mcp_save: ['Saved MCP server', 'name'],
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
  threads_change: ['Changed threads'],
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

const STEPS: Record<string, [verb: string, ...details: string[]]> = {
  'ManageAgents.kill': ['Stopped an agent'],
  'ManageCommands.kill': ['Stopped a command'],
  'ManageCommands.send_input': ['Typed into a command'],
  ManageAgents: ['Checked its agents'],
  ManageCommands: ['Checked its commands'],
  DefineAgent: ['Set up an agent', 'Name'],
  GenerateImage: ['Made a picture', 'prompt', 'Prompt'],
  ListAgents: ['Checked its agents'],
  ListMcpResourcesTool: ['Listed resources', 'server'],
  ListResources: ['Listed resources', 'ServerName', 'server'],
  MessageAgent: ['Messaged an agent', 'Message'],
  Monitor: ['Watched', 'description'],
  ReadMcpResourceTool: ['Read a resource', 'uri'],
  ReadResource: ['Read a resource', 'Uri', 'uri'],
  SendMessage: ['Messaged an agent', 'message'],
  SwitchMode: ['Switched mode', 'title'],
  TaskStop: ['Stopped a task'],
  Think: ['Thought', 'title'],
  closeAgent: ['Closed an agent'],
  followupTask: ['Messaged an agent', 'prompt'],
  interruptAgent: ['Stopped an agent'],
  listAgents: ['Checked its agents'],
  resumeAgent: ['Resumed an agent'],
  sendInput: ['Messaged an agent', 'prompt'],
  sendMessage: ['Messaged an agent', 'prompt'],
  wait: ['Waited for its agents'],
}

const words = (raw: string) => {
  const said = raw.replace(/([a-z])([A-Z])/g, '$1 $2').replace(/_/g, ' ')
  return said[0].toUpperCase() + said.slice(1).toLowerCase()
}

const waited = (seconds: unknown) => (Number(seconds) > 0 ? duration(Number(seconds) * 1000) : '')

function threadVerb(tool: string, i: Record<string, any>): string | undefined {
  if (tool === 'threads_settle' && i.settled === false) return 'Reopened a thread'
  if (tool === 'threads_follow' && i.follow === false) return 'Stopped following a thread'
  if (tool !== 'threads_change') return undefined
  const asked = [
    i.settled === true && 'Settled',
    i.settled === false && 'Reopened',
    i.project && 'Moved',
    i.title && 'Renamed',
    i.pinned === true && 'Pinned',
    i.pinned === false && 'Unpinned',
  ].filter(Boolean)
  const many = Array.isArray(i.threads) ? i.threads.length : 1
  return `${asked.length === 1 ? asked[0] : 'Changed'} ${many === 1 ? 'a thread' : `${many} threads`}`
}

export function toolSummary(name: string, input: JsonValue | null | undefined, live?: string, cwd?: string): Summary {
  const i = (input && typeof input === 'object' && !Array.isArray(input) ? input : {}) as Record<string, any>
  const f = (k: string) => i[k] ?? partialField(live, k)
  const path = (k: string) => shortPath(f(k) ?? f('path') ?? f('title'), cwd)
  const step = STEPS[`${name}.${i.Action}`] ?? STEPS[name]
  if (step) {
    const [verb, ...details] = step
    const said = details.map(f).find(Boolean)
    return { verb, detail: String(said ?? '').split('\n')[0], plain: true }
  }
  switch (name) {
    case 'Bash': {
      const cmd = f('command') ?? f('CommandLine')
      const desc = f('description') ?? (f('title') && f('title') !== cmd ? f('title') : undefined)
      return desc
        ? { verb: 'Ran', detail: String(desc), full: cmd ?? desc, plain: true, told: true }
        : { verb: 'Ran', detail: String(cmd ?? f('title') ?? '').split('\n')[0], full: cmd }
    }
    case 'Script':
      return { verb: 'Ran', detail: 'a script', plain: true }
    case 'Read':
      return { verb: 'Read', detail: path('file_path') }
    case 'Write':
      return { verb: 'Wrote', detail: path('file_path') }
    case 'Edit':
    case 'MultiEdit': {
      const more = (i.changed?.files ?? (Array.isArray(i.changes) ? i.changes.length : 1)) - 1
      return { verb: 'Edited', detail: `${path('file_path')}${more > 0 ? ` and ${more} more` : ''}` }
    }
    case 'Wait':
      return { verb: 'Waited', detail: waited(i.seconds), plain: true }
    case 'ScheduleWakeup':
    case 'Schedule': {
      const detail = [waited(i.delaySeconds ?? i.DurationSeconds), f('reason') ?? f('Prompt')].filter(Boolean).join(' · ')
      return { verb: i.stop ? 'Stopped its timer' : 'Set itself a timer', detail, plain: true }
    }
    case 'Delete':
      return { verb: 'Deleted', detail: path('file_path'), plain: true }
    case 'Move':
      return { verb: 'Moved', detail: path('file_path'), plain: true }
    case 'NotebookEdit':
      return { verb: 'Edited', detail: path('notebook_path') }
    case 'Grep':
      return {
        verb: 'Searched',
        detail: `${f('pattern') ?? f('title') ?? ''}${i.path && i.path !== cwd ? `  in ${shortPath(i.path, cwd)}` : ''}`,
      }
    case 'Glob':
      return { verb: 'Listed', detail: String(f('pattern') ?? '') }
    case 'WebFetch':
      return { verb: 'Fetched', detail: String(f('url') ?? f('title') ?? '') }
    case 'WebSearch':
      return { verb: 'Searched the web', detail: String(f('query') ?? '') }
    case 'Agent':
    case 'Task':
    case 'invoke_subagent':
      return { verb: 'Agent', detail: String(f('description') ?? f('Role') ?? ''), plain: true }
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
        const said = m[1] === 'corra' ? threadVerb(m[2], i) : undefined
        if (said) return { verb: said, detail: '', plain: true }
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
      return { verb: words(name), detail: String(f('title') && f('title') !== name ? f('title') : '') }
    }
  }
}

export type StepKind = 'read' | 'find' | 'edit' | 'run' | 'test' | 'web' | 'agent' | 'ask' | 'think' | 'phone' | 'picture' | 'plan' | 'tool'

const KINDS: Record<string, StepKind> = {
  Bash: 'run',
  Script: 'run',
  Read: 'read',
  Write: 'edit',
  Edit: 'edit',
  MultiEdit: 'edit',
  NotebookEdit: 'edit',
  Delete: 'edit',
  Move: 'edit',
  Grep: 'find',
  Glob: 'find',
  WebFetch: 'web',
  WebSearch: 'web',
  Think: 'think',
  Agent: 'agent',
  Task: 'agent',
  invoke_subagent: 'agent',
  wait: 'agent',
  closeAgent: 'agent',
  resumeAgent: 'agent',
  sendInput: 'agent',
  sendMessage: 'agent',
  followupTask: 'agent',
  interruptAgent: 'agent',
  listAgents: 'agent',
  ListAgents: 'agent',
  SendMessage: 'agent',
  MessageAgent: 'agent',
  ManageAgents: 'agent',
  DefineAgent: 'agent',
  ManageCommands: 'run',
  TaskStop: 'run',
  Monitor: 'run',
  GenerateImage: 'picture',
  AskUserQuestion: 'ask',
  ExitPlanMode: 'plan',
  SwitchMode: 'plan',
  TaskCreate: 'plan',
  TaskUpdate: 'plan',
  TaskList: 'plan',
  TaskGet: 'plan',
  TodoWrite: 'plan',
}

const OURS: [prefix: string, kind: StepKind][] = [
  ['exa_', 'web'],
  ['phone_', 'phone'],
  ['threads_', 'agent'],
  ['files_show', 'picture'],
  ['secret_', 'ask'],
]

const TESTS = /\b(?:tests?|vitest|jest|pytest|mocha|playwright|nextest|rspec|phpunit|ctest)\b/

export function stepKind(name: string, input?: JsonValue | null): StepKind {
  const command = input && typeof input === 'object' && !Array.isArray(input) ? (input.command ?? input.CommandLine) : undefined
  if (name === 'Bash' && typeof command === 'string' && TESTS.test(command.split('\n')[0])) return 'test'
  const parts = mcpParts(name)
  if (parts?.server === 'corra') return OURS.find(([prefix]) => parts.tool.startsWith(prefix))?.[1] ?? 'tool'
  return KINDS[name] ?? 'tool'
}

export const kindsIn = (tools: { name: string; input?: JsonValue }[]): StepKind[] => [
  ...new Set(tools.map((t) => stepKind(t.name, t.input))),
]

const NOW: Record<string, string> = {
  Added: 'Adding',
  Asked: 'Asking',
  Cancelled: 'Cancelling',
  Changed: 'Changing',
  Checked: 'Checking',
  Closed: 'Closing',
  Commented: 'Commenting',
  Created: 'Creating',
  Deleted: 'Deleting',
  Edited: 'Editing',
  Fetched: 'Fetching',
  Followed: 'Following',
  Forwarded: 'Forwarding',
  Installed: 'Installing',
  Listed: 'Listing',
  Loaded: 'Loading',
  Made: 'Making',
  Managed: 'Managing',
  Merged: 'Merging',
  Messaged: 'Messaging',
  Moved: 'Moving',
  Opened: 'Opening',
  Pressed: 'Pressing',
  Proposed: 'Proposing',
  Put: 'Putting',
  Ran: 'Running',
  Read: 'Reading',
  Removed: 'Removing',
  Reopened: 'Reopening',
  Resumed: 'Resuming',
  Saved: 'Saving',
  Searched: 'Searching',
  Set: 'Setting',
  Settled: 'Settling',
  Shared: 'Sharing',
  Showed: 'Showing',
  Started: 'Starting',
  Stopped: 'Stopping',
  Swiped: 'Swiping',
  Switched: 'Switching',
  Tapped: 'Tapping',
  Thought: 'Thinking',
  Took: 'Taking',
  Typed: 'Typing',
  Updated: 'Updating',
  Waited: 'Waiting',
  Watched: 'Watching',
  Woke: 'Waking',
  Wrote: 'Writing',
}

export const nowDoing = (verb: string) => verb.replace(/^\w+/, (w) => NOW[w] ?? w)

const FILE_STEPS = new Set(['Read', 'Write', 'Edit', 'MultiEdit', 'NotebookEdit'])

export function stepFile(name: string, detail: string): { dir: string; file: string; more: string } | undefined {
  if (!FILE_STEPS.has(name) || !detail) return undefined
  const [, path, more] = detail.match(/^(.*?)( and \d+ more)?$/)!
  const cut = path.replace(/\/$/, '').lastIndexOf('/') + 1
  return { dir: path.slice(0, cut), file: path.slice(cut), more: more ?? '' }
}

export function stepLine(step: Pick<Step, 'name' | 'input' | 'status'>, cwd?: string): string {
  const { verb, detail, told } = toolSummary(step.name, step.input, undefined, cwd)
  if (told) return detail
  const file = stepFile(step.name, detail)
  const what = file ? `${file.file}${file.more}` : detail
  return [step.status === 'running' ? nowDoing(verb) : verb, what].filter(Boolean).join(' ')
}

export function wantedLine(step: Step | undefined): string | undefined {
  if (step?.status !== 'running') return undefined
  if (step.name === 'Script') return undefined
  const kind = stepKind(step.name, step.input)
  const { detail, told } = toolSummary(step.name, step.input)
  if (told) return `Wants to ${detail[0].toLowerCase()}${detail.slice(1)}`
  if (kind === 'run' || kind === 'test') return `Wants to run ${detail || 'a command'}`
  if (kind === 'edit') return `Wants to change ${stepFile(step.name, detail)?.file || 'files'}`
  if (step.name === 'AskUserQuestion') return 'Has a question'
  return undefined
}

export type Changed = { added: number; removed: number }

function between(before: string, after: string): Changed {
  const [a, b] = [before, after].map((t) => (t === '' ? [] : t.replace(/\n$/, '').split('\n')))
  let start = 0
  while (start < a.length && start < b.length && a[start] === b[start]) start++
  let end = 0
  while (end < a.length - start && end < b.length - start && a[a.length - 1 - end] === b[b.length - 1 - end]) end++
  return { added: b.length - start - end, removed: a.length - start - end }
}

function patched(diff: string, kind?: string): Changed {
  const lines = diff.replace(/\n$/, '').split('\n')
  if (!lines.some((l) => l.startsWith('@@')))
    return { added: kind === 'add' ? lines.length : 0, removed: kind === 'delete' ? lines.length : 0 }
  const of = (sign: string) => lines.filter((l) => l.startsWith(sign) && !l.startsWith(`${sign.repeat(3)} `)).length
  return { added: of('+'), removed: of('-') }
}

export function linesChanged(input: JsonValue | null | undefined): Changed | undefined {
  if (!input || typeof input !== 'object' || Array.isArray(input)) return undefined
  const text = (v: unknown) => (typeof v === 'string' ? v : undefined)
  const objects = (v: unknown) =>
    Array.isArray(v) ? v.filter((x): x is Record<string, JsonValue> => !!x && typeof x === 'object' && !Array.isArray(x)) : undefined
  const replaced = (v: Record<string, JsonValue | undefined>) => {
    const [before, after] = [text(v.old_string), text(v.new_string)]
    return before === undefined && after === undefined ? undefined : between(before ?? '', after ?? '')
  }
  const all = (parts: (Changed | undefined)[]) =>
    parts.reduce((sum, p) => (p ? { added: (sum?.added ?? 0) + p.added, removed: (sum?.removed ?? 0) + p.removed } : sum), undefined)
  const trimmed = input.changed
  if (trimmed && typeof trimmed === 'object' && !Array.isArray(trimmed))
    return { added: Number(trimmed.added), removed: Number(trimmed.removed) }
  const changes = objects(input.changes)
  if (changes)
    return all(
      changes.map((c) => {
        const kind = c.kind && typeof c.kind === 'object' && !Array.isArray(c.kind) ? text(c.kind.type) : undefined
        const diff = text(c.diff)
        return diff === undefined ? undefined : patched(diff, kind)
      }),
    )
  const edits = objects(input.edits)
  if (edits) return all(edits.map(replaced))
  const content = text(input.content)
  return replaced(input) ?? (content === undefined ? undefined : between('', content))
}
