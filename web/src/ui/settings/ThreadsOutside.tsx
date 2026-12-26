import { For, Show, createEffect, createMemo, createSignal, on, onCleanup } from 'solid-js'
import { harnessOf, hubConnected, state } from '../../lib/state'
import { agentSignIn, cancelAgentSignIn, finishAgentSignIn, isAwake } from '../../lib/machines'
import { areNotIn, bringThreads, bringWords, computers, lookForThreads, progress, threadCount } from '../../lib/outside'
import type { Machine } from '../../proto/Machine'
import type { Missed } from '../../proto/Missed'
import type { AgentSignIn } from '../../proto/AgentSignIn'
import { SignInForm } from '../SignInForm'
import { Btn } from '../controls'
import { AgentIcon, ProviderIcon } from '../icons'
import { Card, Section } from '../kit'
import { errorText } from '../../lib/action'
import { panelText } from './shared'

export function ThreadsOutside() {
  const ids = createMemo(() => computers().map((m) => m.id))
  return (
    <Show when={ids().length}>
      <Section title="Bring in threads" hint="From before you used Corra on a computer">
        <Card>
          <For each={ids()}>{(id) => <Show when={state.machines[id]}>{(m) => <Computer m={m()} />}</Show>}</For>
        </Card>
      </Section>
    </Show>
  )
}

function Computer(props: { m: Machine }) {
  const outside = () => props.m.outside
  const count = () => outside()?.count ?? 0
  const free = createMemo(() => hubConnected() && isAwake(props.m) && !outside()?.bringing)
  createEffect(on(free, (now) => now && lookForThreads(props.m)))
  const detail = () => {
    if (outside()?.bringing) return isAwake(props.m) ? `Bringing in ${progress(props.m)}` : `Carries on once ${props.m.name} is back`
    if (count()) return `${threadCount(count())} ${areNotIn(count())}`
    if (!isAwake(props.m)) return `Corra looks once ${props.m.name} is back`
    return !outside() || outside()!.looking ? 'Looking for threads…' : 'All its threads are in Corra'
  }
  return (
    <div class="divide-y divide-line sm:[--indent:45px]">
      <div class="flex min-h-14 items-center gap-3 px-4 py-2.5">
        <ProviderIcon provider={props.m.provider} size={17} />
        <div class="min-w-0 flex-1">
          <div class="text-[13.5px] font-medium [overflow-wrap:anywhere]">{props.m.name}</div>
          <div class="text-[12.5px] text-mute">{detail()}</div>
        </div>
        <Show when={count() && !outside()?.bringing}>
          <Btn small class="max-md:h-10" disabled={!free()} onClick={() => bringThreads(props.m)}>
            {outside()?.failed ? 'Try again' : bringWords(count())}
          </Btn>
        </Show>
      </div>
      <Show when={!outside()?.bringing && outside()?.failed}>
        {(why) => (
          <p class={panelText}>
            <span class="text-bad">Some didn't come in. {why()}</span>
          </p>
        )}
      </Show>
      <For each={outside()?.missed ?? []}>
        {(missed) => (
          <Show
            when={missed.sign_in}
            fallback={
              <p class={`${panelText} flex items-start gap-2`}>
                <AgentIcon agent={missed.agent} size={13} class="mt-[3px]" />
                <span>{missed.error}</span>
              </p>
            }
          >
            <SignInHere machine={props.m.id} where={props.m.name} missed={missed} />
          </Show>
        )}
      </For>
    </div>
  )
}

function SignInHere(props: { machine: string; where: string; missed: Missed }) {
  const name = () => harnessOf(props.missed.agent).name
  const [started, setStarted] = createSignal<AgentSignIn | null>(null)
  const [busy, setBusy] = createSignal(false)
  const [error, setError] = createSignal('')
  const start = async () => {
    setError('')
    setBusy(true)
    try {
      setStarted(await agentSignIn(props.machine, props.missed.agent))
    } catch (e) {
      setError(errorText(e))
    } finally {
      setBusy(false)
    }
  }
  const finish = async (code: string) => {
    const s = started()
    if (!s) return
    setError('')
    try {
      await finishAgentSignIn(props.machine, s.attempt, code)
      setStarted(null)
    } catch (e) {
      setStarted(null)
      setError(errorText(e))
    }
  }
  const cancel = () => {
    const s = started()
    setStarted(null)
    if (s) void cancelAgentSignIn(props.machine, s.attempt).catch((e) => setError(errorText(e)))
  }
  onCleanup(cancel)
  return (
    <div class="px-4 py-3 sm:pl-[var(--indent,1rem)]">
      <Show
        when={started()}
        fallback={
          <div class="flex items-start gap-2">
            <AgentIcon agent={props.missed.agent} size={15} class="mt-[2px]" />
            <div class="min-w-0 flex-1">
              <p class="text-[13.5px]">
                {name()} isn't signed in on {props.where}, so Corra can't see its threads.
              </p>
              <p class="mt-0.5 text-[12.5px] text-mute">Sign in and Corra looks again.</p>
            </div>
            <Btn small class="max-md:h-10" disabled={busy()} onClick={() => void start()}>
              {busy() ? 'Starting…' : 'Sign in'}
            </Btn>
          </div>
        }
      >
        {(s) => (
          <SignInForm
            title={`Sign in to ${name()} on ${props.where}`}
            detail="Sign in on the page, then paste the code it shows you, or the address it lands on."
            link="Open the sign-in page"
            note={`The code goes straight to ${props.where}.`}
            url={s().url}
            onSend={finish}
            onCancel={cancel}
          />
        )}
      </Show>
      <Show when={error()}>
        <p class="mt-2 text-[12.5px] text-bad">{error()}</p>
      </Show>
    </div>
  )
}
