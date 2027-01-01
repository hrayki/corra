import { For, Match, Show, Switch, createEffect, createMemo, createSignal, onCleanup, untrack, lazy } from 'solid-js'
import KeyRound from '~glyph/key'
import GitMerge from '~glyph/git-merge'
import GitBranch from '~glyph/git-branch'
import ShieldAlert from '~glyph/shield-warning'
import { call } from '../lib/transport'
import { state } from '../lib/state'
import { accessAsk, askedBy, secretAnswer, type RequestView } from '../lib/timeline'
import type { RequestResponse } from '../proto/RequestResponse'
import { approvalBody, approvalHeading } from '../lib/approval'
import { Btn, inputClass } from './controls'
import { copies } from './rightclick'
import { ToolDetail } from './tools'
import { toolSummary } from '../lib/steps'
import { Markdown } from './Markdown'
import { AccessAnswer, AccessQuestion } from './AccessCard'
import { TOUCH } from './Composer'
import { lazyPart } from '../lib/version'
import { useKeys } from '../lib/keymap'
import { errorText } from '../lib/action'
import { answersOnlyWhenStill, type Still } from '../lib/still'
import { hiddenByTheme, takeOffTheme } from '../lib/theme'
import { pushToast } from '../lib/toast'

const SignInForm = lazy(lazyPart(() => import('./SignInForm').then((m) => ({ default: m.SignInForm }))))

const SETTLED_MS = 1500

const FIELD_ORDER = ['title', 'repo', 'number', 'push', 'head', 'base', 'sha', 'method']

const OWNS_ESCAPE = [
  'input',
  'textarea',
  'select',
  '[contenteditable]:not([contenteditable="false"])',
  '[role="menuitem"]',
  '[role="option"]',
  '[role="textbox"]',
  '[role="menu"]',
  '[role="listbox"]',
  '[role="dialog"]',
].join(', ')

const OWNS_ENTER = [
  OWNS_ESCAPE,
  'a[href]',
  'button',
  'summary',
  '[role="button"]',
  '[role="link"]',
  '[role="tab"]',
  '[role="checkbox"]',
  '[role="switch"]',
].join(', ')

function hubFields(input: unknown): [string, unknown][] {
  const rank = (k: string) => {
    const i = FIELD_ORDER.indexOf(k)
    return i < 0 ? FIELD_ORDER.length : i
  }
  return Object.entries((input ?? {}) as Record<string, unknown>).sort(([a], [b]) => rank(a) - rank(b))
}

function resolvedLabel(r?: RequestResponse) {
  if (!r) return ''
  if (r.type === 'allow') return r.always ? 'Allowed for this session' : 'Allowed'
  if (r.type === 'deny') return 'Denied'
  if (r.type === 'answers') return 'Answered'
  return 'Cancelled'
}

function resolvedDetail(req: RequestView['request'], cwd?: string): string {
  if (req.type === 'tool_approval') {
    const s = toolSummary(req.tool, req.input, undefined, cwd)
    return s.detail || (s.verb !== 'Tool' ? s.verb : '')
  }
  if (req.type === 'hub_action') {
    if (req.action === 'agent.sign_in') return ''
    const inp = (req.input ?? {}) as Record<string, unknown>
    if (req.action === 'secret.request') return String(inp.name ?? '')
    if (req.action === 'github.pr.merge') {
      const repo = String(inp.repo ?? '')
      const num = inp.number != null ? `#${inp.number}` : ''
      return [repo, num].filter(Boolean).join(' ')
    }
    if (req.action === 'git.push') {
      const repo = String(inp.repo ?? '')
      const refs = Array.isArray(inp.push) ? inp.push.map((r) => String(r).replace(/^refs\/heads\//, '')).join(', ') : ''
      return [repo, refs].filter(Boolean).join(' ')
    }
    return req.action
  }
  if (req.type === 'plan_approval') return 'the plan'
  return ''
}

export function askedFor(r: RequestView) {
  const req = r.request
  if (req.type === 'question') return 'your answer'
  if (req.type === 'hub_action' && req.action === 'agent.sign_in') return 'you to sign in'
  if (req.type === 'hub_action' && req.action === 'secret.request') return 'a secret'
  return 'your approval'
}

function SecretAnswer(props: { name: string; given: boolean }) {
  return (
    <div class="flex items-center gap-2 text-[12.5px] text-mute">
      <KeyRound size={13} class="shrink-0 text-faint" />
      <span>
        {props.given ? 'You gave the agent' : 'You declined to give'} <span class="font-mono text-[12px]">{props.name}</span>
      </span>
    </div>
  )
}

function Answered(props: { r: RequestView; cwd?: string }) {
  const req = () => props.r.request
  const action = () => {
    const r = req()
    return r.type === 'hub_action' ? r.action : ''
  }
  const label = () => {
    if (action() === 'agent.sign_in') return props.r.response?.type === 'allow' ? 'Signed in' : 'Sign-in cancelled'
    return resolvedLabel(props.r.response)
  }
  return (
    <div class="text-[13px] text-mute">
      <span class="font-medium">{label()}</span> <span class="font-mono text-[12px] text-faint">{resolvedDetail(req(), props.cwd)}</span>
    </div>
  )
}

export function RequestCard(props: { thread: string; r: RequestView; cwd?: string }) {
  const req = () => props.r.request
  const trashed = createMemo(() => !props.r.response && !!state.threads[props.thread]?.hidden_at)
  const pending = createMemo(() => !props.r.response && !trashed())
  createEffect(() => props.r.response && unanswered.delete(props.r.id))
  const access = () => accessAsk(req())
  const isSecret = () => req().type === 'hub_action' && (req() as { action: string }).action === 'secret.request'
  const isSignIn = () => req().type === 'hub_action' && (req() as { action: string }).action === 'agent.sign_in'
  const [error, setError] = createSignal('')
  const [sending, setSending] = createSignal(false)
  let stuck: number | undefined
  onCleanup(() => clearTimeout(stuck))
  let card: HTMLDivElement | undefined
  let still: Still | undefined
  const tookThemeOff = () => {
    if (!card || !hiddenByTheme(card)) return false
    takeOffTheme()
    pushToast('The theme covered a request, so Corra took it off. Read it before you answer.', 'info')
    return true
  }
  const respond = (response: RequestResponse) => {
    if (sending() || tookThemeOff()) return
    setSending(true)
    setError('')
    stuck = window.setTimeout(() => setSending(false), 15_000)
    void call({ op: 'respond', thread: props.thread, request: props.r.id, response, shown: access() }).catch((e) => {
      clearTimeout(stuck)
      setSending(false)
      setError(errorText(e))
    })
  }
  createEffect(() => {
    if (!pending() || !card) return
    still = answersOnlyWhenStill(card)
    const looks = setTimeout(tookThemeOff, SETTLED_MS)
    onCleanup(() => clearTimeout(looks))
  })
  const allowEnter = () => pending() && req().type === 'tool_approval'
  const allowEscape = () =>
    pending() && (req().type === 'tool_approval' || (req().type === 'hub_action' && !isSecret() && !isSignIn() && !access()))
  useKeys(
    'approval',
    (e) => {
      if (e.metaKey || e.ctrlKey || e.altKey || e.repeat || sending()) return false
      if (card !== document.querySelector('[data-approval]')) return false
      const target = e.target instanceof Element ? e.target : null
      const allows = e.key === 'Enter' && allowEnter() && !target?.closest(OWNS_ENTER)
      const denies = e.key === 'Escape' && !target?.closest(OWNS_ESCAPE)
      if (!allows && !denies) return false
      if (denies) respond({ type: 'deny' })
      else if (still?.ready()) respond({ type: 'allow', always: false })
      else if (!still?.showNames()) card?.scrollIntoView({ block: 'nearest' })
      return true
    },
    { when: allowEscape },
  )
  return (
    <Show
      when={pending()}
      fallback={
        <Switch fallback={<Answered r={props.r} cwd={props.cwd} />}>
          <Match when={trashed()}>
            <div class="rounded-xl bg-ink/[0.03] px-3.5 py-2 text-[13px] text-mute">
              It waited for {askedFor(props.r)}. Restore the thread to answer.
            </div>
          </Match>
          <Match when={access()}>{(ask) => <AccessAnswer thread={props.thread} r={props.r} ask={ask()} />}</Match>
          <Match when={secretAnswer(props.r)}>{(s) => <SecretAnswer name={s().name} given={s().given} />}</Match>
        </Switch>
      }
    >
      <div
        ref={card}
        data-safe
        data-request={props.r.id}
        data-waiting=""
        data-approval={allowEscape() ? '' : undefined}
        class="rounded-2xl border border-warn/50 bg-[color-mix(in_oklab,var(--warn)_6%,var(--raised))] p-4"
      >
        <Switch>
          <Match when={req().type === 'tool_approval' && req()}>
            {(r) => {
              const x = r() as Extract<RequestView['request'], { type: 'tool_approval' }>
              const tool = x.tool
              const s = toolSummary(x.tool, x.input, undefined, props.cwd)
              const heading = approvalHeading(x.tool, x.input)
              const body = approvalBody(x.input, s, heading)
              return (
                <>
                  <div class="text-[14px] font-medium">{heading}</div>
                  <Show when={askedBy(state.views[props.thread], x)}>
                    {(name) => <div class="mt-0.5 text-[12.5px] text-mute">Asked by its subagent: {name()}</div>}
                  </Show>
                  <Show
                    when={tool === 'Edit' || tool === 'MultiEdit' || tool === 'Write'}
                    fallback={
                      <Show when={body}>
                        <div
                          ref={(el) => copies(el, 'Copy', () => body)}
                          class="mt-2 max-h-40 overflow-auto rounded-lg bg-bg/70 px-3 py-2 font-mono text-[12px] break-all whitespace-pre-wrap"
                        >
                          {body}
                        </div>
                      </Show>
                    }
                  >
                    <div class="mt-1 mb-2 font-mono text-[12px] text-mute">{s.detail}</div>
                    <div data-free>
                      <ToolDetail name={x.tool} input={x.input} />
                    </div>
                  </Show>
                  <Show when={x.reason}>
                    <div class="mt-1.5 text-[12.5px] text-mute">{x.reason}</div>
                  </Show>
                  <div class="mt-3 flex flex-wrap gap-2">
                    <Btn kind="primary" disabled={sending()} onClick={() => respond({ type: 'allow', always: false })}>
                      Allow once
                    </Btn>
                    <Show when={x.for_session}>
                      <Btn disabled={sending()} onClick={() => respond({ type: 'allow', always: true })}>
                        Allow for this session
                      </Btn>
                    </Show>
                    <Btn free kind="ghost" disabled={sending()} onClick={() => respond({ type: 'deny' })}>
                      Deny
                    </Btn>
                    <span class="self-center text-[12px] text-mute max-md:hidden">Enter allows once, Esc denies</span>
                  </div>
                </>
              )
            }}
          </Match>
          <Match when={req().type === 'question' && req()}>
            {(r) => (
              <QuestionForm
                id={props.r.id}
                r={r() as Extract<RequestView['request'], { type: 'question' }>}
                disabled={sending()}
                onAnswer={(a) => respond({ type: 'answers', answers: a })}
              />
            )}
          </Match>
          <Match when={req().type === 'plan_approval' && req()}>
            {(r) => (
              <>
                <div class="mb-2 text-[12.5px] font-medium text-mute">Plan</div>
                <div data-free>
                  <Markdown text={(r() as { plan: string }).plan} />
                </div>
                <div class="mt-4 flex flex-wrap gap-2">
                  <Btn kind="primary" disabled={sending()} onClick={() => respond({ type: 'allow', always: false })}>
                    Approve and start
                  </Btn>
                  <Btn
                    free
                    kind="ghost"
                    disabled={sending()}
                    onClick={() => respond({ type: 'deny', message: 'The user wants to keep planning. Wait for their feedback.' })}
                  >
                    Keep planning
                  </Btn>
                </div>
              </>
            )}
          </Match>
          <Match when={isSignIn() && req()}>
            {(r) => {
              const x = r() as { input: { agent?: string; url?: string; code?: string; expires_at?: number } }
              return (
                <SignInForm
                  title={`Sign in to ${String(x.input?.agent ?? 'the agent')} on this machine`}
                  note="The code goes straight to this machine and isn't kept in the conversation."
                  url={String(x.input?.url ?? '')}
                  code={x.input?.code}
                  expires={x.input?.expires_at}
                  disabled={sending()}
                  onSend={(code) =>
                    call({ op: 'answer_secret', thread: props.thread, request: props.r.id, value: code }).catch((e) =>
                      setError(errorText(e)),
                    )
                  }
                  onCancel={() => respond({ type: 'deny' })}
                />
              )
            }}
          </Match>
          <Match when={isSecret() && req()}>
            {(r) => {
              const x = r() as { input: { name?: string; why?: string } }
              return (
                <SecretForm
                  name={String(x.input?.name ?? '')}
                  why={String(x.input?.why ?? '')}
                  onSend={(value) =>
                    call({ op: 'answer_secret', thread: props.thread, request: props.r.id, value }).then(
                      () => true,
                      (e) => (setError(errorText(e)), false),
                    )
                  }
                  disabled={sending()}
                  onDecline={() => respond({ type: 'deny' })}
                />
              )
            }}
          </Match>
          <Match when={access()}>{(ask) => <AccessQuestion ask={ask()} sending={sending()} onRespond={respond} />}</Match>
          <Match when={req().type === 'hub_action' && req()}>
            {(r) => {
              const x = r() as Extract<RequestView['request'], { type: 'hub_action' }>
              return <HubActionCard action={x.action} input={x.input} sending={sending()} onRespond={respond} />
            }}
          </Match>
        </Switch>
        <Show when={error()}>
          <div class="mt-2 text-[12.5px] text-bad">{error()}</div>
        </Show>
      </div>
    </Show>
  )
}

export function RequestsOutOfView(props: { thread: string; requests: RequestView[] }) {
  const ids = createMemo(() => props.requests.map((r) => r.id))
  return (
    <For each={ids()}>
      {(id) => (
        <Show when={props.requests.find((r) => r.id === id)}>
          {(r) => (
            <div class="pb-4">
              <RequestCard thread={props.thread} r={r()} />
            </div>
          )}
        </Show>
      )}
    </For>
  )
}

function HubActionCard(props: { action: string; input: unknown; sending: boolean; onRespond: (r: RequestResponse) => void }) {
  const inp = () => (props.input && typeof props.input === 'object' ? props.input : {}) as Record<string, unknown>

  if (props.action === 'github.pr.merge') {
    const repo = String(inp().repo ?? '')
    const num = inp().number != null ? `#${inp().number}` : ''
    const title = String(inp().title ?? '')
    const head = String(inp().head ?? '')
    const base = String(inp().base ?? '')
    const sha = String(inp().sha ?? '').slice(0, 7)
    const method = String(inp().method ?? 'squash')
    return (
      <>
        <div class="flex items-center gap-2 text-[14px] font-medium">
          <GitMerge size={16} class="shrink-0 text-warn" />
          <span>Merge pull request {num}?</span>
        </div>
        <div class="mt-2.5 space-y-2 rounded-xl border border-line bg-bg/70 px-3.5 py-2.5 text-[13px]">
          <Show when={title}>
            <div data-names="title" class="font-medium text-ink">
              {title}
            </div>
          </Show>
          <div class="flex flex-wrap items-center gap-x-3 gap-y-1 text-[12px] text-mute">
            <Show when={repo}>
              <span data-names="repo" class="font-mono text-ink/85">
                {repo}
              </span>
            </Show>
            <Show when={head && base}>
              <span data-names="branches" class="inline-flex items-center gap-1 font-mono">
                <span class="rounded-sm bg-ink/[0.06] px-1.5 py-0.5 text-ink">{head}</span>
                <span>→</span>
                <span class="rounded-sm bg-ink/[0.06] px-1.5 py-0.5 text-ink">{base}</span>
              </span>
            </Show>
            <span class="rounded-sm bg-ink/[0.06] px-1.5 py-0.5">{method}</span>
            <Show when={sha}>
              <span class="font-mono text-faint">{sha}</span>
            </Show>
          </div>
        </div>
        <div class="mt-3 flex flex-wrap items-center gap-2">
          <Btn kind="primary" disabled={props.sending} onClick={() => props.onRespond({ type: 'allow', always: false })}>
            Merge PR
          </Btn>
          <Btn free kind="ghost" disabled={props.sending} onClick={() => props.onRespond({ type: 'deny' })}>
            Deny
          </Btn>
          <span class="text-[12px] text-mute max-md:hidden">Click to confirm · Enter disabled</span>
        </div>
      </>
    )
  }

  if (props.action === 'git.push') {
    const repo = String(inp().repo ?? '')
    const rawPush = inp().push
    const refs = Array.isArray(rawPush) ? rawPush.map((v) => String(v)) : []
    const formatRef = (r: string) => {
      if (r.startsWith('refs/heads/')) return { kind: 'branch', name: r.slice(11) }
      if (r.startsWith('refs/tags/')) return { kind: 'tag', name: r.slice(10) }
      return { kind: 'ref', name: r }
    }
    return (
      <>
        <div class="flex items-center gap-2 text-[14px] font-medium">
          <ShieldAlert size={16} class="shrink-0 text-warn" />
          <span>Push to protected branch or tag?</span>
        </div>
        <div class="mt-2.5 space-y-2 rounded-xl border border-line bg-bg/70 px-3.5 py-2.5 text-[13px]">
          <Show when={repo}>
            <div data-names="repo" class="font-mono text-[12.5px] font-medium text-ink">
              {repo}
            </div>
          </Show>
          <Show when={refs.length}>
            <div class="flex flex-wrap gap-1.5">
              <For each={refs}>
                {(r) => {
                  const info = formatRef(r)
                  return (
                    <span
                      data-names={r}
                      class="inline-flex items-center gap-1 rounded-md bg-ink/[0.06] px-2 py-0.5 font-mono text-[12px] text-ink"
                    >
                      <GitBranch size={11} class="text-mute" />
                      <span class="text-faint">{info.kind}</span>
                      <span>{info.name}</span>
                    </span>
                  )
                }}
              </For>
            </div>
          </Show>
        </div>
        <div class="mt-3 flex flex-wrap items-center gap-2">
          <Btn kind="primary" disabled={props.sending} onClick={() => props.onRespond({ type: 'allow', always: false })}>
            Allow push
          </Btn>
          <Btn free kind="ghost" disabled={props.sending} onClick={() => props.onRespond({ type: 'deny' })}>
            Deny
          </Btn>
          <span class="text-[12px] text-mute max-md:hidden">Click to confirm · Enter disabled</span>
        </div>
      </>
    )
  }

  return (
    <>
      <div class="text-[14px] font-medium">Allow {props.action.replace(/\./g, ' ')}?</div>
      <div class="mt-2 max-h-80 overflow-auto rounded-lg bg-bg/70 px-3 py-2 font-mono text-[12px]">
        <For each={hubFields(props.input)}>
          {([k, v]) => (
            <div class="flex gap-3">
              <span class="w-16 shrink-0 text-mute">{k}</span>
              <span class="min-w-0 break-words whitespace-pre-wrap">
                {Array.isArray(v) ? v.join('\n') : typeof v === 'object' ? JSON.stringify(v) : String(v)}
              </span>
            </div>
          )}
        </For>
      </div>
      <div class="mt-3 flex flex-wrap items-center gap-2">
        <Btn kind="primary" disabled={props.sending} onClick={() => props.onRespond({ type: 'allow', always: false })}>
          Allow
        </Btn>
        <Btn free kind="ghost" disabled={props.sending} onClick={() => props.onRespond({ type: 'deny' })}>
          Deny
        </Btn>
        <span class="text-[12px] text-mute max-md:hidden">Click to confirm · Enter disabled</span>
      </div>
    </>
  )
}

function SecretForm(props: {
  name: string
  why: string
  disabled?: boolean
  onSend: (value: string) => Promise<boolean>
  onDecline: () => void
}) {
  const [value, setValue] = createSignal('')
  const [busy, setBusy] = createSignal(false)
  const send = async () => {
    if (!value() || busy()) return
    setBusy(true)
    if (await props.onSend(value())) setValue('')
    setBusy(false)
  }
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault()
        void send()
      }}
    >
      <div class="text-[14px] font-medium">
        Share <span class="font-mono">{props.name}</span>?
      </div>
      <Show when={props.why}>
        <p class="mt-1 text-[13px] text-mute">{props.why}</p>
      </Show>
      <input
        data-ui="input"
        class={`${inputClass} mt-3 w-full font-mono`}
        type="password"
        autocomplete="off"
        spellcheck={false}
        aria-label={props.name}
        placeholder="Paste it here"
        value={value()}
        onInput={(e) => setValue(e.currentTarget.value)}
      />
      <p class="mt-2 text-[12.5px] text-faint">
        It goes to a file on the thread's machine for a day, and stays out of the conversation. The agent can save it for this project.
      </p>
      <div class="mt-3 flex gap-2">
        <Btn kind="primary" type="submit" disabled={!value() || busy() || props.disabled}>
          Send
        </Btn>
        <Btn free kind="ghost" disabled={busy() || props.disabled} onClick={props.onDecline}>
          Decline
        </Btn>
      </div>
    </form>
  )
}

const unanswered = new Map<string, { picked: string[][]; other: string[] }>()

function QuestionForm(props: {
  id: string
  r: Extract<RequestView['request'], { type: 'question' }>
  disabled?: boolean
  onAnswer: (a: string[][]) => void
}) {
  const left = untrack(() => unanswered.get(props.id))
  const [picked, setPicked] = createSignal<string[][]>(left?.picked ?? props.r.questions.map(() => []))
  const [other, setOther] = createSignal<string[]>(left?.other ?? props.r.questions.map(() => ''))
  createEffect(() => unanswered.set(props.id, { picked: picked(), other: other() }))
  const toggle = (qi: number, label: string, multi: boolean) => {
    setPicked((p) => p.map((x, i) => (i !== qi ? x : x.includes(label) ? x.filter((l) => l !== label) : multi ? [...x, label] : [label])))
    if (!multi) setOther((o) => o.map((x, i) => (i === qi ? '' : x)))
  }
  const type = (qi: number, text: string, multi: boolean) => {
    setOther((o) => o.map((x, i) => (i === qi ? text : x)))
    if (!multi && text.trim()) setPicked((p) => p.map((x, i) => (i === qi ? [] : x)))
  }
  const answers = () => picked().map((p, i) => (other()[i].trim() ? [...p, other()[i].trim()] : p))
  const ready = () => answers().every((a) => a.length > 0)
  const asked: HTMLElement[] = []
  const answerOrMoveOn = (from: number) => {
    if (props.disabled) return
    if (ready()) return props.onAnswer(answers())
    const left = answers()
      .map((a, i) => (a.length ? -1 : i))
      .filter((i) => i >= 0 && i !== from)
    const next = asked[left.find((i) => i > from) ?? left[0]]
    next?.querySelector<HTMLElement>('button, input:not([tabindex="-1"]), textarea')?.focus({ preventScroll: true })
    next?.scrollIntoView({ block: 'nearest' })
  }
  const onKey = (e: KeyboardEvent, qi: number) => {
    if (e.key !== 'Enter' || e.isComposing) return
    if (!(e.target instanceof HTMLTextAreaElement)) return e.repeat && e.preventDefault()
    if (!e.ctrlKey && !e.metaKey && (e.shiftKey || TOUCH)) return
    e.preventDefault()
    if (!e.repeat) answerOrMoveOn(qi)
  }
  return (
    <div class="space-y-4">
      <For each={props.r.questions}>
        {(q, qi) => (
          <div ref={(el) => (asked[qi()] = el)} role="group" aria-label={q.question} onKeyDown={(e) => onKey(e, qi())}>
            <div class="text-[14px] font-medium whitespace-pre-line wrap-anywhere">{q.question}</div>
            <div class="mt-2 grid gap-1.5">
              <For each={q.options}>
                {(o) => {
                  const on = () => picked()[qi()].includes(o.label)
                  const pick = () => toggle(qi(), o.label, q.multi_select)
                  const look = 'rounded-xl border bg-bg/60 px-3 py-2 text-left text-[13px] transition-colors duration-100 max-md:min-h-11'
                  const lit = () => ({ 'border-ink ring-1 ring-ink': on(), 'border-line hover:border-faint': !on() })
                  const words = () => (
                    <>
                      <span class="block font-medium">{o.label}</span>
                      <Show when={o.description}>
                        <span class="block text-[12.5px] text-mute">{o.description}</span>
                      </Show>
                    </>
                  )
                  return (
                    <Show
                      when={q.multi_select}
                      fallback={
                        <button data-ui="button" class={look} classList={lit()} aria-pressed={on()} onClick={pick}>
                          {words()}
                        </button>
                      }
                    >
                      <label class={`${look} flex cursor-pointer items-center gap-2.5`} classList={lit()}>
                        <input type="checkbox" class={tickClass} checked={on()} onChange={pick} />
                        <span class="min-w-0 flex-1">{words()}</span>
                      </label>
                    </Show>
                  )
                }}
              </For>
              <Show when={!q.options_only}>
                <SomethingElse
                  alone={!q.options.length}
                  several={q.multi_select}
                  question={q.question}
                  value={other()[qi()]}
                  onInput={(text) => type(qi(), text, q.multi_select)}
                />
              </Show>
            </div>
          </div>
        )}
      </For>
      <Btn kind="primary" class="max-md:h-11 max-md:w-full" disabled={!ready() || props.disabled} onClick={() => props.onAnswer(answers())}>
        Answer
      </Btn>
    </div>
  )
}

const tickClass = 'size-4 shrink-0 accent-[var(--accent)]'

function SomethingElse(props: { alone: boolean; several: boolean; question: string; value: string; onInput: (text: string) => void }) {
  let field!: HTMLTextAreaElement
  createEffect(() => {
    void props.value
    field.style.height = 'auto'
    field.style.height = `${field.scrollHeight}px`
  })
  return (
    <label
      class="flex cursor-text items-start gap-2.5 rounded-xl border bg-bg/60 px-3 max-md:min-h-11"
      classList={{ 'border-ink ring-1 ring-ink': !!props.value.trim(), 'border-line focus-within:border-faint': !props.value.trim() }}
    >
      <Show when={props.several}>
        <input
          type="checkbox"
          class={`${tickClass} pointer-events-none mt-2.5 max-md:mt-3.5`}
          tabindex="-1"
          aria-hidden="true"
          checked={!!props.value.trim()}
        />
      </Show>
      <textarea
        ref={field}
        data-ui="input"
        rows={1}
        aria-label={`${props.alone ? 'Your answer' : 'Something else'}: ${props.question}`}
        class="block max-h-40 min-w-0 flex-1 resize-none bg-transparent py-2 text-[13px] leading-5 placeholder:text-faint max-md:py-3"
        placeholder={props.alone ? 'Your answer' : 'Something else'}
        value={props.value}
        onInput={(e) => props.onInput(e.currentTarget.value)}
      />
    </label>
  )
}
