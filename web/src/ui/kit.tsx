import { Show, type JSX } from 'solid-js'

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
  inset?: boolean
  indent?: boolean
  wide?: boolean
}) {
  return (
    <div
      class="flex flex-wrap items-center gap-x-4 gap-y-2 px-4 py-3"
      classList={{ 'bg-panel': props.inset, 'sm:pl-[60px]': props.indent }}
    >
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
        <div class="flex shrink-0 flex-wrap items-center gap-2 text-[13px] max-sm:ml-auto">{props.children}</div>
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
