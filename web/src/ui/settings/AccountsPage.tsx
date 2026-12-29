import X from 'lucide-solid/icons/x'
import { For, Match, Show, Switch, createEffect, createSignal } from 'solid-js'
import { providers } from '../../lib/catalog'
import { HOSTS, hostKey } from '../../lib/hosts'
import type { ProviderInfo } from '../../proto/ProviderInfo'
import type { GithubSignIn } from '../../proto/GithubSignIn'
import type { Tone } from '../../lib/status'
import { github } from '../../lib/hub'
import { hubConnected, state } from '../../lib/state'
import { errorText, useAction } from '../../lib/action'
import { call } from '../../lib/transport'
import { ExaIcon, GitHubIcon, ProviderIcon } from '../icons'
import { AddLabel, Btn, IconBtn, InlineConfirm, addRowClass } from '../controls'
import { Card, Fold, Page, Row, Section } from '../kit'
import { Menu } from '../menus'
import { Dot } from '../status'
import { AgentAccounts } from './AgentAccounts'
import { EnvVars } from './EnvVars'
import { CHECKING, ExtLink, KeyRow, SignInCode, counted, hasSecret, panelText, refreshKeys, secretsKnown } from './shared'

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

const keyState = (saved: boolean) => (
  <Dot {...(secretsKnown() || saved ? { tone: saved ? 'ok' : 'off', text: saved ? 'Key saved' : 'Not set' } : CHECKING)} />
)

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

type Keyed = Pick<ProviderInfo, 'name' | 'label' | 'about' | 'keys_url' | 'credentials' | 'connected'> & { rents?: boolean }

const hosts = (): Keyed[] =>
  HOSTS.flatMap((h) => {
    const key = hostKey(h)
    if (!key) return []
    return {
      name: h.id,
      label: h.label,
      about: 'Rents servers that Corra splits into a machine for each project. Agents can rent one by the hour for heavy work.',
      keys_url: h.keysUrl,
      credentials: [key],
      connected: hasSecret(h.key),
      rents: true,
    }
  })

const keyed = (p: Keyed) => (p.rents ? hasSecret(p.credentials[0].name) : p.connected)

function CloudProviders() {
  const [picked, setPicked] = createSignal<string[]>([])
  const all = (): Keyed[] => [...providers().filter((p) => p.creates_machines && p.credentials.some((c) => !c.optional)), ...hosts()]
  const started = (p: Keyed) => keyed(p) || p.credentials.some((c) => hasSecret(c.name)) || picked().includes(p.name)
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
              <Show when={all().find((p) => p.name === name)}>
                {(p) => (
                  <Provider p={p()} adding={picked().includes(name)} onRemove={() => setPicked(picked().filter((n) => n !== name))} />
                )}
              </Show>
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

function Provider(props: { p: Keyed; adding: boolean; onRemove: () => void }) {
  const [open, setOpen] = createSignal(props.adding)
  const { run, error } = useAction()
  const keys = () => props.p.credentials.filter((c) => hasSecret(c.name))
  const loses = () => {
    const [key, it] = keys().length === 1 ? ['key', 'it'] : ['keys', 'them']
    const gone = `Deletes its ${key} from Corra.`
    if (props.p.rents) {
      const rented = state.servers.filter((s) => s.rented?.from === props.p.name).length
      if (!rented) return gone
      return `${gone} The ${counted(rented, 'server')} rented there ${rented === 1 ? 'keeps' : 'keep'} running and costing money, and Corra can't delete ${rented === 1 ? 'it' : 'them'} until you add ${it} again.`
    }
    const n = Object.values(state.machines).filter((m) => m.provider === props.p.name && m.status !== 'destroyed').length
    if (!n) return gone
    return `${gone} Corra can't wake, sleep or delete its ${counted(n, 'machine')} until you add ${it} again, and ${n === 1 ? 'it' : 'they'} may keep costing money.`
  }
  const remove = () =>
    run(async () => {
      for (const c of keys()) await call({ op: 'delete_secret', name: c.name })
      props.onRemove()
      refreshKeys()
    })
  return (
    <Fold
      icon={<ProviderIcon provider={props.p.name} size={17} />}
      name={props.p.label}
      detail={keyState(keyed(props.p))}
      action={
        <Show when={!keyed(props.p) && !keys().length}>
          <IconBtn label={`Remove ${props.p.label}`} class="max-md:size-10" onClick={props.onRemove}>
            <X size={14} />
          </IconBtn>
        </Show>
      }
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
      <For each={props.p.credentials.map((c) => c.name)}>
        {(name) => (
          <Show when={props.p.credentials.find((c) => c.name === name)}>
            {(c) => <KeyRow name={name} label={c().label} hint={c().hint} adding={props.adding && (!c().optional || !!props.p.rents)} />}
          </Show>
        )}
      </For>
      <Show when={keys().length}>
        <Row indent title={`Remove ${props.p.label}`} detail={error() || undefined}>
          <InlineConfirm
            label="Remove"
            confirmLabel="Remove"
            danger
            kind="danger-ghost"
            class="max-md:h-10"
            detail={loses()}
            onConfirm={remove}
          />
        </Row>
      </Show>
    </Fold>
  )
}
