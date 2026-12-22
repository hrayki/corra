import { Show, createSignal, createUniqueId, type JSX } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import ChevronRight from 'lucide-solid/icons/chevron-right'
import Info from 'lucide-solid/icons/info'

export function Page(props: { title: string; subtitle?: string; action?: JSX.Element; children: JSX.Element }) {
  return (
    <div>
      <header class="mb-7 flex flex-wrap items-center justify-between gap-x-4 gap-y-3">
        <div class="min-w-0 flex-1 basis-56">
          <h1 class="text-[20px] font-semibold tracking-tight">{props.title}</h1>
          <Show when={props.subtitle}>
            <p class="mt-1 text-[13.5px] text-mute">{props.subtitle}</p>
          </Show>
        </div>
        {props.action}
      </header>
      <div class="space-y-8">{props.children}</div>
    </div>
  )
}

export function Section(props: { title: string; hint?: JSX.Element; note?: JSX.Element; children: JSX.Element }) {
  return (
    <section>
      <h2 class="mb-2.5 flex flex-wrap items-baseline gap-x-2.5 px-1 text-[13.5px] font-semibold">
        {props.title}
        <Show when={props.hint}>
          <span class="text-[12.5px] font-normal text-mute">{props.hint}</span>
        </Show>
      </h2>
      {props.children}
      <Show when={props.note}>
        <p class="mt-2 px-1 text-[12.5px] text-mute">{props.note}</p>
      </Show>
    </section>
  )
}

export function Card(props: { children: JSX.Element }) {
  return (
    <div class="divide-y divide-line rounded-xl border border-line bg-raised [&>*:first-child]:rounded-t-[calc(var(--radius-xl)_-_1px)] [&>*:last-child]:rounded-b-[calc(var(--radius-xl)_-_1px)]">
      {props.children}
    </div>
  )
}

export function IconBox(props: { children: JSX.Element; tone?: 'accent' | 'warn' }) {
  return (
    <span
      class="flex size-8 shrink-0 items-center justify-center rounded-lg"
      classList={{
        'bg-ink/[0.05] text-mute': !props.tone,
        'bg-accent/10 text-accent': props.tone === 'accent',
        'bg-warn/10 text-warn': props.tone === 'warn',
      }}
    >
      {props.children}
    </span>
  )
}

export function Row(props: {
  icon?: JSX.Element
  title: JSX.Element
  detail?: JSX.Element
  children?: JSX.Element
  indent?: boolean
  wide?: boolean
}) {
  return (
    <div class="flex flex-wrap items-center gap-x-4 gap-y-2 px-4 py-3" classList={{ 'sm:pl-[var(--indent,1rem)]': props.indent }}>
      <div class="flex min-w-0 flex-1 items-center gap-3" classList={{ 'basis-52': !props.wide, 'basis-full sm:basis-52': props.wide }}>
        {props.icon}
        <div class="min-w-0 flex-1">
          <div class="flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 text-[13.5px] font-medium">{props.title}</div>
          <Show when={props.detail}>
            <div class="text-[12.5px] text-mute">{props.detail}</div>
          </Show>
        </div>
      </div>
      <Show when={props.children}>
        <div class="flex min-w-0 flex-wrap items-center gap-2 text-[13px] max-sm:ml-auto">{props.children}</div>
      </Show>
    </div>
  )
}

export function Problem(props: { text: string }) {
  return (
    <Show when={props.text}>
      <p class="mt-2 px-1 text-[12.5px] text-bad">{props.text}</p>
    </Show>
  )
}

const lineName = 'max-w-full min-w-0 truncate text-left text-[13.5px] font-medium'

export function Line(props: {
  icon?: JSX.Element
  name: string
  mono?: boolean
  detail?: JSX.Element
  value?: JSX.Element
  children?: JSX.Element
  href?: string
  open?: boolean
  controls?: string
  onToggle?: () => void
}) {
  const name = () => `${lineName} ${props.mono ? 'font-mono text-[13px]' : ''}`
  return (
    <div
      class="relative flex min-h-12 items-center gap-3 px-4 py-2"
      classList={{ 'hover:bg-ink/[0.025]': !!props.href || !!props.onToggle }}
    >
      <Show when={props.icon}>
        <span class="flex w-5 shrink-0 justify-center text-mute">{props.icon}</span>
      </Show>
      <div class="min-w-0 flex-1 sm:flex sm:items-center sm:gap-4">
        <div class="flex min-w-0" classList={{ 'sm:w-40 sm:shrink-0': !!props.detail, 'flex-1': !props.detail }}>
          <Show
            when={props.href}
            fallback={
              <Show
                when={props.onToggle}
                fallback={
                  <span class={name()} title={props.name}>
                    {props.name}
                  </span>
                }
              >
                <button
                  data-ui="button"
                  type="button"
                  class={`${name()} after:absolute after:inset-0`}
                  title={props.name}
                  aria-expanded={!!props.open}
                  aria-controls={props.open ? props.controls : undefined}
                  onClick={() => props.onToggle?.()}
                >
                  {props.name}
                </button>
              </Show>
            }
          >
            {(to) => (
              <a href={to()} class={`${name()} after:absolute after:inset-0`} title={props.name}>
                {props.name}
              </a>
            )}
          </Show>
        </div>
        <Show when={props.detail}>
          <div class="min-w-0 flex-1 truncate text-[12.5px] text-mute">{props.detail}</div>
        </Show>
      </div>
      <Show when={props.value}>
        <div class="shrink-0 text-[12.5px] text-mute tabular-nums">{props.value}</div>
      </Show>
      <Show when={props.children}>
        <div class="relative z-10 flex shrink-0 items-center gap-1">{props.children}</div>
      </Show>
      <Show when={props.onToggle}>
        <ChevronDown
          size={15}
          class="shrink-0 text-faint transition-transform duration-150 motion-reduce:transition-none"
          classList={{ 'rotate-180': !!props.open }}
        />
      </Show>
      <Show when={props.href}>
        <ChevronRight size={15} class="shrink-0 text-faint" />
      </Show>
    </div>
  )
}

export function Fold(props: {
  icon?: JSX.Element
  name: string
  mono?: boolean
  detail?: JSX.Element
  value?: JSX.Element
  action?: JSX.Element
  open: boolean
  onToggle: () => void
  children: JSX.Element
}) {
  const id = createUniqueId()
  return (
    <div class="[&>*:first-child]:rounded-t-[inherit] [&>*:last-child]:rounded-b-[inherit]">
      <Line
        icon={props.icon}
        name={props.name}
        mono={props.mono}
        detail={props.detail}
        value={props.value}
        open={props.open}
        controls={id}
        onToggle={props.onToggle}
      >
        {props.action}
      </Line>
      <Show when={props.open}>
        <div
          id={id}
          role="group"
          aria-label={props.name}
          class="divide-y divide-line border-t border-line bg-panel"
          classList={{ 'sm:[--indent:3rem]': !!props.icon }}
        >
          {props.children}
        </div>
      </Show>
    </div>
  )
}

export function Setting(props: { name: string; about?: JSX.Element; note?: JSX.Element; children: JSX.Element }) {
  const [open, setOpen] = createSignal(false)
  const id = createUniqueId()
  return (
    <div class="px-4 py-2 max-md:py-1 sm:pl-[var(--indent,1rem)]">
      <div class="flex min-h-8 max-md:min-h-10 flex-wrap items-center justify-end gap-x-2 gap-y-1 sm:gap-x-4">
        <div class="min-w-0 flex-auto">
          <Show when={props.about} fallback={<span class="text-[13.5px] font-medium">{props.name}</span>}>
            <button
              data-ui="button"
              type="button"
              class="group inline-flex items-center gap-1.5 text-left text-[13.5px] font-medium max-md:min-h-10"
              aria-expanded={open()}
              aria-controls={open() ? id : undefined}
              onClick={() => setOpen(!open())}
            >
              {props.name}
              <Info
                size={13}
                class="shrink-0 transition-colors"
                classList={{ 'text-ink': open(), 'text-faint group-hover:text-ink': !open() }}
              />
            </button>
          </Show>
          <Show when={props.note}>
            <div class="text-[12.5px] text-mute">{props.note}</div>
          </Show>
        </div>
        <div class="flex shrink-0 flex-wrap items-center gap-1 text-[13px]">{props.children}</div>
      </div>
      <Show when={open()}>
        <div id={id} class="max-w-prose pt-0.5 pb-1.5 text-[12.5px] text-mute">
          {props.about}
        </div>
      </Show>
    </div>
  )
}
