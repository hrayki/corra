import { For, Match, Show, Switch, createEffect, createSignal } from 'solid-js'
import { providers } from '../../lib/catalog'
import type { ProviderInfo } from '../../proto/ProviderInfo'
import type { GithubSignIn } from '../../proto/GithubSignIn'
import type { Tone } from '../../lib/status'
import { github } from '../../lib/hub'
import { hubConnected, state } from '../../lib/state'
import { errorText } from '../../lib/action'
import { ExaIcon, GitHubIcon, ProviderIcon } from '../icons'
import { AddLabel, Btn, InlineConfirm, addRowClass } from '../controls'
import { Card, Fold, Page, Row, Section } from '../kit'
import { Menu } from '../menus'
import { Dot } from '../status'
import { AgentAccounts } from './AgentAccounts'
import { EnvVars } from './EnvVars'
import { ExtLink, KeyRow, SignInCode, hasSecret, panelText } from './shared'

export function AccountsPage() {
  return (
    <Page title="Accounts">
      <Section title="Agents">
        <Card>
          <AgentAccounts />
        </Card>
      </Section>
      <Section title="Services">
        <Card>
          <GitHub />
          <Exa />
        </Card>
      </Section>
      <CloudProviders />
      <EnvVars />
    </Page>
  )
}

type SignedOut = Extract<GithubSignIn, { state: 'signed_out' }>
type Waiting = Extract<GithubSignIn, { state: 'waiting' }>

function GitHub() {
  const [error, setError] = createSignal('')
  const [open, setOpen] = createSignal(false)
  createEffect(() => {
    if (hubConnected()) void github('github_auth').catch((e) => setError(errorText(e)))
  })
  const auth = () => state.github
  createEffect(() => {
    if (auth()?.state === 'waiting') setOpen(true)
  })
  const act = (op: Parameters<typeof github>[0]) => {
    setError('')
    return github(op).catch((e) => setError(errorText(e)))
  }
  const standing = (): { tone: Tone; text: string } => {
    const a = auth()
    switch (a?.state) {
      case 'signed_in':
        return { tone: 'ok', text: `Signed in as ${a.login}` }
      case 'expired':
        return { tone: 'warn', text: `Sign-in as ${a.login} expired` }
      case 'waiting':
        return { tone: 'accent', text: 'Waiting for GitHub' }
      case 'signed_out':
        return { tone: 'off', text: 'Not signed in' }
      default:
        return { tone: 'off', text: 'Checking…' }
    }
  }
  const problem = () => error() || (auth()?.state === 'signed_out' ? (auth() as SignedOut).error : undefined)
  return (
    <>
      <Fold
        icon={<GitHubIcon size={17} class="text-ink" />}
        name="GitHub"
        detail={<Dot tone={standing().tone} text={standing().text} />}
        action={
          <Show when={auth()?.state === 'signed_out' || auth()?.state === 'expired'}>
            <Btn small kind="primary" class="max-md:h-10" onClick={() => void act('github_sign_in')}>
              {auth()?.state === 'expired' ? 'Sign in again' : 'Sign in'}
            </Btn>
          </Show>
        }
        open={open()}
        onToggle={() => setOpen(!open())}
      >
        <Row indent title="GitHub account" detail="Repos, pull requests, issues, and gh on manager machines.">
          <Switch>
            <Match when={auth()?.state === 'signed_in'}>
              <InlineConfirm
                label="Sign out"
                confirmLabel="Sign out"
                danger
                kind="plain"
                class="min-w-[4.5rem] max-md:h-10"
                detail="Agents lose repos, pull requests, issues and gh until someone signs in again."
                onConfirm={() => act('github_sign_out')}
              />
            </Match>
            <Match when={auth()?.state === 'expired'}>
              <Btn small kind="ghost" class="max-md:h-10" onClick={() => void act('github_sign_out')}>
                Sign out
              </Btn>
            </Match>
            <Match when={auth()?.state === 'waiting'}>
              <Btn small kind="ghost" class="max-md:h-10" onClick={() => void act('github_cancel_sign_in')}>
                Cancel
              </Btn>
            </Match>
          </Switch>
        </Row>
        <Show when={auth()?.state === 'waiting' && (auth() as Waiting)}>
          {(w) => <SignInCode code={w().user_code} url={w().verification_uri} expires={w().expires_at} />}
        </Show>
      </Fold>
      <Show when={problem()}>
        <p class="bg-panel px-4 py-2 text-[12.5px] text-bad sm:pl-[var(--indent,1rem)]">{problem()}</p>
      </Show>
    </>
  )
}

const keyState = (saved: boolean) => <Dot tone={saved ? 'ok' : 'off'} text={saved ? 'Key saved' : 'Not set'} />

function Exa() {
  const [open, setOpen] = createSignal(false)
  return (
    <Fold
      icon={<ExaIcon size={16} />}
      name="Exa"
      detail={keyState(hasSecret('exa.api_key'))}
      open={open()}
      onToggle={() => setOpen(!open())}
    >
      <KeyRow
        name="exa.api_key"
        label="Exa API key"
        adding
        hint={
          <>
            Optional. Gives every agent web search, page fetch and research tools. From{' '}
            <ExtLink href="https://dashboard.exa.ai/api-keys" label="Exa" />.
          </>
        }
      />
    </Fold>
  )
}

function CloudProviders() {
  const [picked, setPicked] = createSignal<string[]>([])
  const all = () => providers().filter((p) => p.creates_machines && p.credentials.length > 0)
  const started = (p: ProviderInfo) => p.connected || p.credentials.some((c) => hasSecret(c.name)) || picked().includes(p.name)
  const names = () =>
    all()
      .filter(started)
      .map((p) => p.name)
  const rest = () => all().filter((p) => !started(p))
  return (
    <Show when={all().length}>
      <Section title="Cloud machines">
        <Card>
          <For each={names()}>
            {(name) => (
              <Show when={all().find((p) => p.name === name)}>{(p) => <Provider p={p()} adding={picked().includes(name)} />}</Show>
            )}
          </For>
          <Show when={rest().length}>
            <Menu
              label="Add a provider"
              class={addRowClass}
              items={rest().map((p) => ({
                label: p.label,
                detail: p.about,
                icon: <ProviderIcon provider={p.name} size={15} />,
                onSelect: () => setPicked([...picked(), p.name]),
              }))}
            >
              <AddLabel label="Add a provider" />
            </Menu>
          </Show>
        </Card>
      </Section>
    </Show>
  )
}

function Provider(props: { p: ProviderInfo; adding: boolean }) {
  const [open, setOpen] = createSignal(props.adding)
  return (
    <Fold
      icon={<ProviderIcon provider={props.p.name} size={17} />}
      name={props.p.label}
      detail={keyState(props.p.connected)}
      open={open()}
      onToggle={() => setOpen(!open())}
    >
      <p class={panelText}>
        {props.p.about}
        <Show when={props.p.keys_url}>
          {(url) => (
            <>
              {' '}
              Keys come from <ExtLink href={url()} label={props.p.label} />.
            </>
          )}
        </Show>
      </p>
      <For each={props.p.credentials}>
        {(c) => <KeyRow name={c.name} label={c.label} hint={c.hint} adding={props.adding && !c.optional} />}
      </For>
    </Fold>
  )
}
