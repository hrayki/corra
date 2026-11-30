import { For, Show, createEffect, createMemo, createResource, createSignal } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import Lock from 'lucide-solid/icons/lock'
import Search from 'lucide-solid/icons/search'
import X from 'lucide-solid/icons/x'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import { call, state } from '../lib/store'
import type { Project } from '../proto/Project'
import { ago } from '../lib/format'
import { providerOf } from '../lib/catalog'
import { Btn, Menu, inputClass } from './bits'
import { envSecrets, freeLabel, saveEnv, savedEnv } from '../lib/envs'
import { LimitPicker, MainAndTagsPicker, PlaceAndKindPicker, SetupPicker, projectPlaces, type SetupRow } from './ProjectForm'

type RepoRow = { full_name: string; private: boolean; description: string | null; pushed_at: string }

export function NewProject() {
  const hubUp = () => state.conn === 'open'
  const [reposError, setReposError] = createSignal('')
  const [repos] = createResource(hubUp, async (up) => {
    if (!up) return []
    try {
      const list = await call<RepoRow[]>({ op: 'list_repos' })
      setReposError('')
      return Array.isArray(list) ? list : []
    } catch (e) {
      const m = (e as Error).message
      setReposError(
        /401|Bad credentials/i.test(m)
          ? 'GitHub refused the hub’s key. Replace the GitHub key in Settings → Secrets & Setup.'
          : /no GitHub credential|github\.token/i.test(m)
            ? 'The hub has no GitHub key yet. Add one in Settings → Secrets & Setup.'
            : `Couldn't list your GitHub repos: ${m}`,
      )
      return []
    }
  })
  const [setups] = createResource(hubUp, (up) => (up ? call<SetupRow[]>({ op: 'list_setups' }) : Promise.resolve([])))

  const [q, setQ] = createSignal('')
  const [picked, setPicked] = createSignal<string[]>([])
  const [setup, setSetup] = createSignal<string | null>(null)
  const [setupTouched, setSetupTouched] = createSignal(false)
  const [where, setWhere] = createSignal<string>('')
  const [allowMain, setAllowMain] = createSignal(false)
  const [extraEnv, setExtraEnv] = createSignal<string[]>([])
  const [picks, setPicks] = createSignal<Record<string, string>>({})
  const [values, setValues] = createSignal<Record<string, string>>({})
  const [name, setName] = createSignal<string | null>(null)
  const [error, setError] = createSignal('')
  const [busy, setBusy] = createSignal(false)

  const places = createMemo(() => projectPlaces())
  const place = () => places().find((p) => p.key === where()) ?? places()[0]
  const [kindName, setKindName] = createSignal<string>('')
  const kinds = () => providerOf(place()?.key)?.kinds ?? []
  const kind = () => kinds().find((k) => k.name === kindName()) ?? kinds()[0]
  const [size, setSize] = createSignal('4x8')

  const filtered = createMemo(() => {
    const needle = q().trim().toLowerCase()
    return (repos() ?? []).filter((r) => !needle || r.full_name.toLowerCase().includes(needle))
  })
  const toggle = (full: string) => {
    const on = picked().includes(full)
    setPicked(on ? picked().filter((r) => r !== full) : [...picked(), full])
  }
  const matched = (first: string | undefined) => {
    if (!first) return null
    const short = first.split('/').pop()!.toLowerCase()
    const list = setups() ?? []
    return (
      list.find((s) => s.repos.some((r) => r.toLowerCase() === first.toLowerCase()))?.name ??
      list.find((s) => s.name.toLowerCase() === short)?.name ??
      null
    )
  }
  const tickRepos = (n: string | null) => {
    const s = (setups() ?? []).find((x) => x.name === n)
    if (!s) return
    const extra = s.repos.filter((r) => !picked().some((p) => p.toLowerCase() === r.toLowerCase()))
    if (extra.length) setPicked([...picked(), ...extra])
  }
  createEffect(() => {
    const first = picked()[0]
    if (setupTouched()) return
    const m = matched(first)
    setSetup(m)
    tickRepos(m)
  })
  const setupRow = () => (setups() ?? []).find((s) => s.name === setup())
  const projectName = () => name() ?? picked()[0]?.split('/').pop() ?? ''
  const needs = createMemo(() => [...new Set(setupRow()?.env ?? [])])
  const options = (v: string) => (envSecrets() ?? []).filter((e) => e.var === v)
  const choice = (v: string) => {
    if (v in picks()) return picks()[v]
    const o = options(v)
    if (!o.length) return 'new'
    if (o.length === 1) return o[0].key
    const n = projectName().toLowerCase()
    return (n && o.find((e) => e.label.toLowerCase().includes(n))?.key) || ''
  }
  const missing = () => needs().filter((v) => !choice(v) || (choice(v) === 'new' && !values()[v]?.trim()))
  const addable = () => (envSecrets() ?? []).filter((e) => !needs().includes(e.var) && !extraEnv().includes(e.key))

  const create = async () => {
    const p = place()
    if (!picked().length || !p || busy()) return
    setError('')
    setBusy(true)
    try {
      const env: string[] = []
      for (const v of needs()) {
        const c = choice(v)
        env.push(c === 'new' ? (await saveEnv({ label: freeLabel(`${v} — ${projectName()}`), var: v, value: values()[v] })).key : c)
      }
      env.push(...extraEnv())
      const made = await call<Project>({
        op: 'create_project',
        name: projectName(),
        repos: picked(),
        provider: p.key.startsWith('machine:') ? undefined : p.key,
        kind: p.key.startsWith('machine:') ? undefined : kind()?.name,
        size: !p.key.startsWith('machine:') && kind()?.limits ? size() : undefined,
        machine: p.key.startsWith('machine:') ? p.key.slice(8) : undefined,
        setup: setup() ?? undefined,
        env,
        allow_main: allowMain(),
      })
      location.hash = `#/new/${encodeURIComponent(made.name)}`
    } catch (e) {
      setError((e as Error).message)
    } finally {
      setBusy(false)
    }
  }

  return (
    <div class="min-h-0 flex-1 overflow-y-auto">
      <div class="mx-auto max-w-2xl px-4 pt-4 pb-16 sm:px-6 md:pt-10">
        <div class="mb-6 flex items-center gap-2">
          <a
            href="#/"
            aria-label="Back"
            class="-ml-1 flex size-8 items-center justify-center rounded-lg text-mute hover:bg-ink/5 md:hidden"
          >
            <ArrowLeft size={18} />
          </a>
          <h1 class="text-[20px] font-semibold tracking-tight">New project</h1>
        </div>
        <Show when={hubUp()} fallback={<p class="text-[13.5px] text-mute">Reconnecting to the hub…</p>}>
          <div class="overflow-hidden rounded-xl border border-line">
            <label class="flex h-10 items-center gap-2 border-b border-line px-3 text-mute">
              <Search size={14} />
              <input
                class="min-w-0 flex-1 bg-transparent text-[13.5px] text-ink placeholder:text-faint"
                placeholder="Find a repo"
                autofocus
                value={q()}
                onInput={(e) => setQ(e.currentTarget.value)}
              />
              <Show when={picked().length}>
                <span class="num shrink-0 text-[12px] text-mute">{picked().length} picked</span>
              </Show>
            </label>
            <div class="max-h-72 overflow-y-auto">
              <Show when={!repos.loading} fallback={<p class="px-3 py-3 text-[13px] text-faint">Loading your repos…</p>}>
                <Show when={!reposError()} fallback={<p class="px-3 py-3 text-[13px] text-bad">{reposError()}</p>}>
                  <For each={filtered()} fallback={<p class="px-3 py-3 text-[13px] text-faint">No repos match.</p>}>
                    {(r) => (
                      <label class="flex cursor-pointer items-center gap-3 px-3 py-2 hover:bg-ink/[0.03]">
                        <input
                          type="checkbox"
                          class="accent-[var(--accent)]"
                          checked={picked().includes(r.full_name)}
                          onChange={() => toggle(r.full_name)}
                        />
                        <span class="min-w-0 flex-1">
                          <span class="flex items-center gap-1.5 text-[13.5px]">
                            <span class="truncate">{r.full_name}</span>
                            <Show when={r.private}>
                              <Lock size={11} class="shrink-0 text-faint" />
                            </Show>
                          </span>
                          <Show when={r.description}>
                            <span class="block truncate text-[12px] text-mute">{r.description}</span>
                          </Show>
                        </span>
                        <span class="num shrink-0 text-[11.5px] text-faint">{ago(Date.parse(r.pushed_at))}</span>
                      </label>
                    )}
                  </For>
                </Show>
              </Show>
            </div>
          </div>

          <div class="mt-6 grid grid-cols-1 gap-x-6 gap-y-4 sm:grid-cols-[9rem_1fr] sm:items-center">
            <span class="text-[13px] text-mute">Name</span>
            <input
              class={`${inputClass} w-full sm:max-w-xs`}
              placeholder="Pick a repo first"
              spellcheck={false}
              value={projectName()}
              onInput={(e) => setName(e.currentTarget.value)}
            />

            <span class="text-[13px] text-mute">Runs on</span>
            <div>
              <Show
                when={places().length}
                fallback={<span class="text-[13px] text-warn">Connect a provider in Settings first, or pair a machine.</span>}
              >
                <div class="flex flex-wrap items-center gap-2">
                  <PlaceAndKindPicker
                    places={places()}
                    selectedPlace={place()?.key}
                    onSelectPlace={(k) => setWhere(k)}
                    kinds={kinds()}
                    selectedKind={kind()}
                    onSelectKind={(k) => setKindName(k)}
                  />
                  <Show when={kind()?.limits}>{(l) => <LimitPicker limits={l()} size={size()} onChange={setSize} />}</Show>
                </div>
                <Show when={kind()?.about}>
                  <p class="mt-1.5 text-[12.5px] text-faint">{kind()!.about}</p>
                </Show>
              </Show>
            </div>

            <span class="text-[13px] text-mute">Setup</span>
            <div class="flex flex-wrap items-center gap-2">
              <SetupPicker
                setups={setups() ?? []}
                value={setup()}
                onChange={(n) => {
                  setSetupTouched(true)
                  setSetup(n)
                  tickRepos(n)
                }}
              />
              <Show when={!(setups() ?? []).length}>
                <span class="text-[12.5px] text-faint">Setups come from your setup repo's corra/setups folder.</span>
              </Show>
            </div>

            <Show when={needs().length || (envSecrets() ?? []).length}>
              <span class="self-start pt-1.5 text-[13px] text-mute">Env vars</span>
              <div class="space-y-1.5">
                <For each={needs()}>
                  {(v) => (
                    <div class="flex min-w-0 flex-wrap items-center gap-2">
                      <span class="w-44 shrink-0 truncate font-mono text-[12.5px]">{v}</span>
                      <Show when={options(v).length}>
                        <Menu
                          label={`Pick the ${v} to use`}
                          class="inline-flex h-8 max-w-full items-center gap-1 rounded-lg border border-line bg-raised px-2.5 text-[12.5px] hover:border-faint"
                          items={[
                            ...options(v).map((e) => ({
                              label: e.label,
                              checked: choice(v) === e.key,
                              onSelect: () => setPicks({ ...picks(), [v]: e.key }),
                            })),
                            'sep' as const,
                            { label: 'A new value', checked: choice(v) === 'new', onSelect: () => setPicks({ ...picks(), [v]: 'new' }) },
                          ]}
                        >
                          <span class="truncate" classList={{ 'text-mute': !choice(v) }}>
                            {choice(v) === 'new' ? 'A new value' : (savedEnv(choice(v))?.label ?? 'Pick one')}
                          </span>
                          <ChevronDown size={13} class="shrink-0 text-faint" />
                        </Menu>
                      </Show>
                      <Show when={choice(v) === 'new'}>
                        <input
                          class={`${inputClass} min-w-0 flex-1`}
                          type="password"
                          autocomplete="off"
                          placeholder="Its value"
                          value={values()[v] ?? ''}
                          onInput={(e) => setValues({ ...values(), [v]: e.currentTarget.value })}
                        />
                      </Show>
                    </div>
                  )}
                </For>
                <For each={extraEnv()}>
                  {(k) => (
                    <div class="flex min-w-0 items-center gap-2">
                      <span class="w-44 shrink-0 truncate font-mono text-[12.5px]">{savedEnv(k)?.var ?? k}</span>
                      <span class="min-w-0 truncate text-[12.5px] text-mute">{savedEnv(k)?.label}</span>
                      <button
                        aria-label={`Remove ${savedEnv(k)?.label ?? k}`}
                        class="flex size-6 shrink-0 items-center justify-center rounded text-faint hover:text-ink"
                        onClick={() => setExtraEnv(extraEnv().filter((x) => x !== k))}
                      >
                        <X size={12} />
                      </button>
                    </div>
                  )}
                </For>
                <Show when={addable().length}>
                  <Menu
                    label="Add an env var"
                    class="inline-flex h-7 items-center gap-1 rounded-md px-1.5 text-[12.5px] text-mute hover:bg-ink/5 hover:text-ink"
                    items={addable().map((e) => ({
                      label: e.label,
                      hint: e.label !== e.var ? e.var : undefined,
                      onSelect: () => setExtraEnv([...extraEnv().filter((k) => savedEnv(k)?.var !== e.var), e.key]),
                    }))}
                  >
                    + Add one
                  </Menu>
                </Show>
              </div>
            </Show>

            <span class="self-start pt-1.5 text-[13px] text-mute">Main and tags</span>
            <MainAndTagsPicker value={allowMain()} onChange={setAllowMain} />
          </div>

          <div class="mt-8 flex items-center gap-3">
            <Btn kind="primary" disabled={!picked().length || !place() || busy() || missing().length > 0} onClick={() => void create()}>
              {busy() ? 'Creating…' : 'Create project'}
            </Btn>
            <Show when={missing().length}>
              <span class="text-[12.5px] text-mute">Pick or give {missing().join(', ')} a value first.</span>
            </Show>
            <Show when={!missing().length && !picked().length}>
              <span class="text-[12.5px] text-mute">Pick at least one repo.</span>
            </Show>
            <Show when={!missing().length && picked().length > 0 && !place()}>
              <span class="text-[12.5px] text-mute">Connect a provider in Settings, or pair a machine, so it has somewhere to run.</span>
            </Show>
          </div>
        </Show>
        <p class="mt-3 text-[12.5px] text-bad">{error()}</p>
      </div>
    </div>
  )
}
