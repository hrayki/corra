import { For, Match, Show, Switch, createEffect, createSignal, createUniqueId, untrack, type JSX } from 'solid-js'
import ArrowUpRight from 'lucide-solid/icons/arrow-up-right'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import type { AskedField } from '../proto/AskedField'
import type { AskedForm } from '../proto/AskedForm'
import type { AskedKind } from '../proto/AskedKind'
import type { RequestResponse } from '../proto/RequestResponse'
import { Btn, inputClass } from './controls'
import { Menu } from './menus'
import { formPill } from './ProjectForm'

const LONG_TEXT = 300
const MANY_OPTIONS = 8

const wide = 'max-md:h-11 max-md:flex-1'
const field = `${inputClass} h-9 w-full rounded-xl! bg-bg/60! px-3 max-md:h-11`
const tick = 'size-4 shrink-0 accent-[var(--accent)]'

const TYPES: Partial<Record<AskedKind, string>> = {
  number: 'number',
  whole_number: 'number',
  email: 'email',
  link: 'url',
  date: 'date',
  date_time: 'datetime-local',
}

const two = (n: number) => String(n).padStart(2, '0')

function localTime(said: string): string {
  const d = new Date(said)
  if (Number.isNaN(d.getTime())) return ''
  return `${d.getFullYear()}-${two(d.getMonth() + 1)}-${two(d.getDate())}T${two(d.getHours())}:${two(d.getMinutes())}`
}

const startsWith = (f: AskedField): string[] => {
  const given = f.default ?? []
  return f.kind === 'date_time' ? given.map(localTime).filter(Boolean) : given
}

function answerOf(f: AskedField, value: string[]): string[] {
  if (f.kind === 'yes_no') return [value[0] === 'Yes' ? 'Yes' : 'No']
  const said = value.map((v) => v.trim()).filter(Boolean)
  return f.kind === 'date_time' ? said.map((v) => new Date(v).toISOString()) : said
}

const pickTrouble = (f: AskedField, n: number): string | undefined => {
  if (f.kind === 'one') return f.required && !n ? 'Pick one.' : undefined
  if (f.kind !== 'many' || (!n && !f.required)) return undefined
  const least = Math.max(f.min ?? 0, f.required ? 1 : 0)
  if (n < least) return `Pick at least ${least}.`
  return f.max !== undefined && n > f.max ? `Pick ${f.max} at most.` : undefined
}

export function ServerQuestion(props: {
  form: AskedForm
  left?: string[][]
  keep: (values: string[][]) => void
  disabled?: boolean
  onRespond: (r: RequestResponse) => void
}) {
  const [values, setValues] = createSignal(untrack(() => props.left ?? props.form.fields.map(startsWith)))
  const [tried, setTried] = createSignal(false)
  createEffect(() => props.keep(values()))
  const set = (at: number, value: string[]) => setValues((all) => all.map((v, i) => (i === at ? value : v)))
  const trouble = (at: number) => pickTrouble(props.form.fields[at], values()[at].length)
  const answer = (answers: string[][]) => props.onRespond({ type: 'answers', answers })
  let form!: HTMLFormElement
  const send = (e: SubmitEvent) => {
    e.preventDefault()
    if (props.disabled) return
    const wrong = props.form.fields.findIndex((_, i) => trouble(i))
    if (wrong >= 0) return form.querySelectorAll('[data-field]')[wrong]?.scrollIntoView({ block: 'nearest' })
    answer(props.form.fields.map((f, i) => answerOf(f, values()[i])))
  }
  const decline = (label: string) => (
    <Btn free kind="ghost" class={wide} disabled={props.disabled} onClick={() => props.onRespond({ type: 'deny' })}>
      {label}
    </Btn>
  )
  return (
    <form ref={form} onSubmit={send}>
      <div class="text-[14px] font-medium whitespace-pre-line wrap-anywhere">
        {props.form.message || `${props.form.server} needs an answer`}
      </div>
      <div class="mt-0.5 text-[12.5px] text-mute">Asked by {props.form.server}</div>
      <Switch
        fallback={
          <Buttons>
            <Btn kind="primary" class={wide} disabled={props.disabled} onClick={() => answer([['Yes']])}>
              Yes
            </Btn>
            {decline('No')}
          </Buttons>
        }
      >
        <Match when={props.form.url}>
          {(url) => <LinkAsk url={url()} disabled={props.disabled} done={() => answer([['Done']])} decline={decline('Decline')} />}
        </Match>
        <Match when={props.form.fields.length}>
          <div class="mt-3.5 grid gap-3.5">
            <For each={props.form.fields}>
              {(f, i) => (
                <div data-field>
                  <FieldInput f={f} value={values()[i()]} set={(v) => set(i(), v)} />
                  <Show when={tried() && trouble(i())}>
                    {(text) => (
                      <p role="alert" class="mt-1 text-[12.5px] text-bad">
                        {text()}
                      </p>
                    )}
                  </Show>
                </div>
              )}
            </For>
          </div>
          <Buttons>
            <Btn kind="primary" type="submit" class={wide} disabled={props.disabled} onClick={() => setTried(true)}>
              Answer
            </Btn>
            {decline('Decline')}
          </Buttons>
        </Match>
      </Switch>
    </form>
  )
}

const Buttons = (props: { children: JSX.Element }) => <div class="mt-4 flex flex-wrap items-center gap-2">{props.children}</div>

function LinkAsk(props: { url: string; disabled?: boolean; done: () => void; decline: JSX.Element }) {
  const [opened, setOpened] = createSignal(false)
  const parts = () => /^(https?:\/\/)([^/?#]+)(.*)$/is.exec(props.url)
  return (
    <>
      <div class="mt-2.5 max-h-32 overflow-y-auto rounded-lg bg-bg/70 px-3 py-2 font-mono text-[12px] break-all text-mute">
        <Show when={parts()} fallback={props.url}>
          {(p) => (
            <>
              {p()[1]}
              <span class="text-ink">{p()[2]}</span>
              {p()[3]}
            </>
          )}
        </Show>
      </div>
      <Buttons>
        <Show when={parts()} fallback={<span class="text-[12.5px] text-mute">This isn’t a web page, so Corra doesn’t open it.</span>}>
          <Show when={opened()}>
            <Btn kind="primary" class={wide} disabled={props.disabled} onClick={() => props.done()}>
              Done there
            </Btn>
          </Show>
          <a
            href={props.url}
            target="_blank"
            rel="noopener noreferrer"
            class={`relative tap inline-flex h-8 items-center justify-center gap-1.5 rounded-lg px-3 text-[13px] font-medium whitespace-nowrap ${wide}`}
            classList={{ 'bg-ink text-bg hover:opacity-90': !opened(), 'border border-line bg-raised hover:border-faint': opened() }}
            onClick={() => setOpened(true)}
          >
            {opened() ? 'Open again' : 'Open page'}
            <ArrowUpRight size={14} />
          </a>
        </Show>
        {props.decline}
      </Buttons>
    </>
  )
}

function FieldInput(props: { f: AskedField; value: string[]; set: (v: string[]) => void }) {
  const id = createUniqueId()
  const f = () => props.f
  const typed = () => props.value[0] ?? ''
  const about = () => (
    <Show when={f().about}>
      <span class="block text-[12.5px] text-mute wrap-anywhere">{f().about}</span>
    </Show>
  )
  const label = () => (
    <>
      <span class="wrap-anywhere">{f().label}</span>
      <Show when={!f().required && f().kind !== 'yes_no'}>
        <span class="ml-1.5 text-[12.5px] text-faint">Optional</span>
      </Show>
    </>
  )
  const shared = () => ({
    'data-ui': 'input',
    id,
    required: f().required,
    value: typed(),
    onInput: (e: InputEvent & { currentTarget: HTMLInputElement | HTMLTextAreaElement }) => props.set([e.currentTarget.value]),
  })
  const number = () => f().kind === 'number' || f().kind === 'whole_number'
  const long = () => f().kind === 'text' && ((f().max ?? 0) > LONG_TEXT || typed().includes('\n'))
  return (
    <Switch
      fallback={
        <div class="text-[13px]">
          <label for={id}>{label()}</label>
          {about()}
          <div class="mt-1.5">
            <Show
              when={untrack(long)}
              fallback={
                <input
                  {...shared()}
                  class={field}
                  type={TYPES[f().kind] ?? 'text'}
                  step={f().kind === 'whole_number' ? 1 : f().kind === 'number' ? 'any' : undefined}
                  min={number() ? f().min : undefined}
                  max={number() ? f().max : undefined}
                  minLength={number() ? undefined : f().min}
                  maxLength={number() ? undefined : f().max}
                />
              }
            >
              <textarea
                {...shared()}
                rows={4}
                class="block w-full resize-y rounded-xl border border-line bg-bg/60 px-3 py-2 text-[13px] leading-5 focus:border-faint"
                minLength={f().min}
                maxLength={f().max}
              />
            </Show>
          </div>
        </div>
      }
    >
      <Match when={f().kind === 'yes_no'}>
        <label class="flex w-fit cursor-pointer items-start gap-2.5 text-[13px] max-md:min-h-11 max-md:items-center">
          <input
            type="checkbox"
            class={`${tick} mt-0.5 max-md:mt-0`}
            checked={typed() === 'Yes'}
            onChange={(e) => props.set([e.currentTarget.checked ? 'Yes' : 'No'])}
          />
          <span>
            {label()}
            {about()}
          </span>
        </label>
      </Match>
      <Match when={f().kind === 'one' || f().kind === 'many'}>
        <Options f={f()} value={props.value} set={props.set}>
          {label()}
          {about()}
        </Options>
      </Match>
    </Switch>
  )
}

function Options(props: { f: AskedField; value: string[]; set: (v: string[]) => void; children: JSX.Element }) {
  const options = () => props.f.options ?? []
  const several = () => props.f.kind === 'many'
  const has = (label: string) => props.value.includes(label)
  const pick = (label: string) => {
    if (!several()) return props.set(has(label) && !props.f.required ? [] : [label])
    props.set(has(label) ? props.value.filter((v) => v !== label) : [...props.value, label])
  }
  const rows = () => options().some((o) => o.about)
  return (
    <div role="group" aria-label={props.f.label} class="text-[13px]">
      {props.children}
      <Show
        when={several() || options().length <= MANY_OPTIONS}
        fallback={
          <div class="mt-1.5">
            <Menu
              label={props.f.label}
              class={`${formPill} max-w-full max-md:h-11`}
              items={options().map((o) => ({ label: o.label, detail: o.about, checked: has(o.label), onSelect: () => pick(o.label) }))}
            >
              <span class="truncate">{props.value[0] ?? 'Pick one'}</span>
              <ChevronDown size={13} class="shrink-0 text-faint" />
            </Menu>
          </div>
        }
      >
        <div
          class="mt-1.5 gap-1.5"
          classList={{ grid: rows(), 'flex flex-wrap': !rows(), 'max-h-72 overflow-y-auto p-px': options().length > MANY_OPTIONS }}
        >
          <For each={options()}>
            {(o) => (
              <button
                data-ui="button"
                type="button"
                class="max-w-full rounded-xl border bg-bg/60 px-3 py-2 text-left text-[13px] font-medium wrap-anywhere transition-colors duration-100 max-md:min-h-11"
                classList={{ 'border-ink ring-1 ring-ink': has(o.label), 'border-line hover:border-faint': !has(o.label) }}
                aria-pressed={has(o.label)}
                onClick={() => pick(o.label)}
              >
                {o.label}
                <Show when={o.about}>
                  <span class="block text-[12.5px] font-normal text-mute">{o.about}</span>
                </Show>
              </button>
            )}
          </For>
        </div>
      </Show>
    </div>
  )
}
