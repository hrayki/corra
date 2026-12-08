import { For, Match, Show, Switch, createEffect, createSignal, createUniqueId, onCleanup, type JSX } from 'solid-js'
import { Dynamic, Portal } from 'solid-js/web'
import type { Shown } from '../lib/status'
import type { InputPart } from '../proto/InputPart'
import type { AgentKind } from '../proto/AgentKind'
import Cloud from 'lucide-solid/icons/cloud'
import FileIcon from 'lucide-solid/icons/file'
import Laptop from 'lucide-solid/icons/laptop'
import { paired } from '../lib/catalog'
import { openFile } from '../lib/panel'

const CLAUDE_MARK =
  'm4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z'

const ARCH =
  'M89.7 93.7c4.67 3.5 11.67 1.17 5.25-5.25C75.7 69.78 79.78 18.45 55.87 18.45S36.03 69.78 16.78 88.45c-7 7 .59 8.75 5.25 5.25C40.12 81.45 38.95 59.86 55.87 59.86S71.62 81.45 89.7 93.7Z'

export function AgentIcon(props: { agent: AgentKind; size?: number; class?: string; title?: string }) {
  const s = () => props.size ?? 15
  const id = createUniqueId()
  return (
    <span
      class={`inline-flex shrink-0 items-center justify-center ${props.class ?? ''}`}
      title={props.title}
      aria-hidden={props.title ? undefined : 'true'}
    >
      <Switch
        fallback={
          <svg width={s()} height={s()} viewBox="12 12 88 88" aria-hidden="true">
            <defs>
              <linearGradient id={`${id}-hue`} x1="0" y1="0" x2="1" y2="0">
                <stop offset="0.15" stop-color="#00B95C" />
                <stop offset="0.42" stop-color="#FBBC04" />
                <stop offset="0.72" stop-color="#FC413D" />
              </linearGradient>
              <linearGradient id={`${id}-fade`} x1="0" y1="0" x2="0" y2="1">
                <stop offset="0.12" stop-color="#fff" />
                <stop offset="0.62" stop-color="#fff" stop-opacity="0" />
              </linearGradient>
              <mask id={`${id}-top`} maskUnits="userSpaceOnUse" x="12" y="12" width="88" height="88">
                <rect x="12" y="18" width="88" height="80" fill={`url(#${id}-fade)`} />
              </mask>
            </defs>
            <path d={ARCH} fill="#3186FF" />
            <path d={ARCH} fill={`url(#${id}-hue)`} mask={`url(#${id}-top)`} />
          </svg>
        }
      >
        <Match when={props.agent === 'claude'}>
          <svg width={s()} height={s()} viewBox="0 0 24 24" aria-hidden="true">
            <path d={CLAUDE_MARK} fill="#D97757" />
          </svg>
        </Match>
        <Match when={props.agent === 'codex'}>
          <CodexIcon size={s()} />
        </Match>
        <Match when={props.agent === 'opencode'}>
          <OpenCodeIcon size={s()} />
        </Match>
      </Switch>
    </span>
  )
}

type MarkProps = { size?: number; mono?: boolean; class?: string }

const INK = 'var(--ink)'

function Mark(props: MarkProps & { viewBox: string; wide?: number; children: JSX.Element }) {
  const s = () => props.size ?? 15
  return (
    <svg width={s() * (props.wide ?? 1)} height={s()} viewBox={props.viewBox} class={`shrink-0 ${props.class ?? ''}`} aria-hidden="true">
      {props.children}
    </svg>
  )
}

const CODEX_PROMPT =
  'M13.334 11.417a.666.666 0 0 1 0 1.33h-2.5a.665.665 0 0 1 0-1.33zM6.742 7.346a.665.665 0 0 1 .912.228l1.121 1.868c.206.343.206.771 0 1.114l-1.12 1.869a.666.666 0 0 1-1.141-.685L7.558 10 6.514 8.258a.665.665 0 0 1 .228-.912'
const CODEX_CLOUD =
  'M7.798 1.78a4.49 4.49 0 0 1 4.14.979 4.488 4.488 0 0 1 5.301 5.3 4.487 4.487 0 0 1-1.94 7.239 4.485 4.485 0 0 1-7.238 1.94 4.486 4.486 0 0 1-5.301-5.3A4.487 4.487 0 0 1 4.7 4.7 4.49 4.49 0 0 1 7.798 1.78m3.311 2.02a3.16 3.16 0 0 0-5.17 1.385c-.111.359-.393.642-.752.753A3.16 3.16 0 0 0 3.8 11.11c.255.277.358.662.275 1.029a3.16 3.16 0 0 0 3.785 3.785L8 15.9c.323-.032.649.075.89.298a3.16 3.16 0 0 0 5.17-1.385l.05-.13c.133-.297.389-.526.704-.623a3.16 3.16 0 0 0 1.385-5.17 1.15 1.15 0 0 1-.275-1.03 3.16 3.16 0 0 0-3.785-3.785 1.15 1.15 0 0 1-1.03-.275'

export function CodexIcon(props: MarkProps) {
  const fill = () => (props.mono ? 'currentColor' : INK)
  return (
    <Mark {...props} viewBox="1.4 1.4 17.2 17.2">
      <path d={CODEX_PROMPT} fill={fill()} />
      <path d={CODEX_CLOUD} fill={fill()} fill-rule="evenodd" />
    </Mark>
  )
}

export function OpenCodeIcon(props: MarkProps) {
  const fill = () => (props.mono ? 'currentColor' : INK)
  return (
    <Mark {...props} viewBox="-45 -15 330 330">
      <path d="M180 240H60V120H180V240Z" fill={fill()} fill-opacity="0.2" />
      <path d="M180 60H60V240H180V60ZM240 300H0V0H240V300Z" fill={fill()} />
    </Mark>
  )
}

const SPRITES_EYES = 'M205.594 197.898h322.661v108.263H205.594z'
const SPRITES_SHAPE =
  'M578.582 508.799h-72.323v72.686h72.323v-72.686zm-361.614 0h-72.323v72.686h72.323v-72.686zm361.614-290.742h72.323v145.371h-72.323v72.686h-74.229 1.906v72.685H216.968v-72.685h-72.323v-72.686H72.323V218.057h72.322v-73.163h72.323V72.686h72.323v72.685h144.645V72.686h72.323v72.685h72.323v72.686zM72.323 508.799V363.428H0v145.371h72.323zm650.904 0V363.428h-72.322v145.371h72.322zM289.423 290.742h-.132.132zm-72.455-72.685h72.323v72.685h-72.323v-72.685zm216.968 0h72.323v72.685h-72.323v-72.685zM578.582 0h-72.323v72.686h72.323V0zM216.968 0h-72.323v72.686h72.323V0z'
const SPRITES_FACE =
  'M144.645 363.428V218.057h72.323v-72.686h289.291v72.686h72.323v72.685l-.001.001v72.685h-72.322v72.686h-72.323V508.8H289.291v-72.686h-72.323v-72.686h-72.323zm144.646-72.686h-72.323v-72.685h72.323v72.685zm216.968 0h-72.323v-72.685h72.323v72.685z'

export function SpritesIcon(props: MarkProps) {
  return (
    <Mark {...props} viewBox="-18 -89 760 760">
      <Show when={!props.mono} fallback={<path d={SPRITES_SHAPE} fill="currentColor" fill-rule="evenodd" />}>
        <path d={SPRITES_EYES} fill="#000" />
        <path d={SPRITES_SHAPE} fill="#ad47ff" fill-rule="evenodd" />
        <path d={SPRITES_FACE} fill="#c27bff" fill-rule="evenodd" />
      </Show>
    </Mark>
  )
}

const DAYTONA =
  'M11.213 18.712H1.575v3.282h9.638v-3.282ZM25.53 7.223H14.516v3.283H25.53V7.223ZM16.911.111 8.733 8.235l2.337 2.321 8.177-8.124-2.336-2.32ZM2.503 10.202l6.28 6.239-2.336 2.321-6.28-6.239 2.336-2.32Zm7.922 17.407 6.62-6.576-2.337-2.321-6.62 6.576 2.337 2.321Zm13.969-7.432-7.4-7.35 2.337-2.321 7.4 7.35-2.337 2.32ZM8.733 12.694V4.762H5.43v7.932h3.304ZM20.3 26.097V16.25h-3.305v9.847h3.304Z'

export function DaytonaIcon(props: MarkProps) {
  return (
    <Mark {...props} viewBox="-0.95 -0.54 28.8 28.8">
      <path d={DAYTONA} fill={props.mono ? 'currentColor' : INK} />
    </Mark>
  )
}

const E2B =
  'M24.1279 7.75171V11.7029H12.3447C12.0571 11.703 11.8232 11.9367 11.8232 12.2244V12.5027C11.8232 12.7903 12.0571 13.024 12.3447 13.0242H24.1279V16.9753H12.3447C12.0571 16.9755 11.8232 17.2092 11.8232 17.4968V17.7751C11.8233 18.0627 12.0572 18.2955 12.3447 18.2957H24.1279V22.2478H10.4717C9.03605 22.2475 7.87209 21.0829 7.87207 19.6472V10.3513C7.87229 8.91577 9.03617 7.75206 10.4717 7.75171H24.1279Z'

export function E2BIcon(props: MarkProps) {
  return (
    <Mark {...props} viewBox="6.3 5.3 19.4 19.4">
      <path d={E2B} fill={props.mono ? 'currentColor' : INK} />
    </Mark>
  )
}

const MODAL_SILHOUETTE =
  'M121.683 75.25L149.997 124L91.4816 224.75C90.3128 226.757 88.155 228 85.8174 228H32.9664C31.7976 228 30.6778 227.691 29.697 227.131C28.7161 226.57 27.8906 225.758 27.3021 224.75L0.876625 179.25C-0.292208 177.243 -0.292208 174.765 0.876625 172.75L57.512 75.25C58.0923 74.2425 58.9259 73.43 59.9068 72.8694C60.8876 72.3088 62.0074 72 63.1762 72H116.027C118.365 72 120.523 73.2431 121.692 75.25H121.683ZM299.125 172.75L242.49 75.25C241.91 74.2425 241.076 73.43 240.095 72.8694C239.114 72.3088 237.995 72 236.826 72H183.975C181.637 72 179.479 73.2431 178.311 75.25L149.997 124L208.512 224.75C209.681 226.757 211.839 228 214.177 228H267.027C268.196 228 269.316 227.691 270.297 227.131C271.278 226.57 272.103 225.758 272.692 224.75L299.117 179.25C300.286 177.243 300.286 174.765 299.117 172.75H299.125Z'

const MODAL_FACES: { d: string; fill: string | number }[] = [
  {
    d: 'M89.6018 124H150.005L121.692 75.25C120.523 73.2431 118.365 72 116.027 72H63.1763C62.0074 72 60.8876 72.3088 59.9068 72.8694L89.6018 124Z',
    fill: 0,
  },
  {
    d: 'M89.6018 124L59.9068 72.8694C58.9259 73.43 58.1005 74.2425 57.512 75.25L0.876625 172.75C-0.292208 174.765 -0.292208 177.235 0.876625 179.25L27.3021 224.75C27.8825 225.758 28.7161 226.57 29.697 227.131L89.5936 124H89.6018Z',
    fill: 1,
  },
  {
    d: 'M149.997 124H89.5936L29.697 227.131C30.6778 227.691 31.7976 228 32.9664 228H85.8174C88.155 228 90.3128 226.757 91.4816 224.75L149.997 124Z',
    fill: '#09AF58',
  },
  {
    d: 'M299.125 179.25C299.706 178.243 300 177.121 300 176H240.61L210.915 227.131C211.896 227.691 213.016 228 214.185 228H267.036C269.373 228 271.531 226.757 272.7 224.75L299.125 179.25Z',
    fill: '#09AF58',
  },
  {
    d: 'M183.975 72C182.806 72 181.686 72.3088 180.705 72.8694L240.602 176H299.992C299.992 174.879 299.698 173.758 299.117 172.75L242.49 75.25C241.321 73.2431 239.163 72 236.826 72H183.967H183.975Z',
    fill: 2,
  },
  {
    d: 'M210.907 227.131L240.602 176L180.705 72.8694C179.725 73.43 178.899 74.2425 178.311 75.25L149.997 124L208.512 224.75C209.093 225.758 209.926 226.57 210.907 227.131Z',
    fill: 3,
  },
]

const LIGHT = [
  [0, '#BFF9B4'],
  [1, '#80EE64'],
] as const
const DEEP = [
  [0, '#80EE64'],
  [0.18, '#7BEB63'],
  [0.36, '#6FE562'],
  [0.55, '#5ADA60'],
  [0.74, '#3DCA5D'],
  [0.93, '#18B759'],
  [1, '#09AF58'],
] as const

const MODAL_GRADIENTS = [
  { x1: 127.348, y1: 137, x2: 82.9561, y2: 59.6398, stops: LIGHT },
  { x1: 7.04774, y1: 214.131, x2: 81.1284, y2: 85.0556, stops: DEEP },
  { x1: 278.103, y1: 188.561, x2: 204.022, y2: 59.4863, stops: LIGHT },
  { x1: 232.804, y1: 214.569, x2: 158.724, y2: 85.4864, stops: DEEP },
]

export function ModalIcon(props: MarkProps) {
  const id = createUniqueId()
  return (
    <Mark {...props} viewBox="0 72 300 156" wide={1.25}>
      <Show
        when={!props.mono}
        fallback={
          <For each={MODAL_FACES}>
            {(f) => <path d={f.d} fill="currentColor" opacity={typeof f.fill === 'string' ? 1 : f.fill % 2 ? 0.8 : 0.55} />}
          </For>
        }
      >
        <defs>
          <For each={MODAL_GRADIENTS}>
            {(g, i) => (
              <linearGradient id={`${id}-${i()}`} x1={g.x1} y1={g.y1} x2={g.x2} y2={g.y2} gradientUnits="userSpaceOnUse">
                <For each={g.stops}>{([offset, color]) => <stop offset={offset} stop-color={color} />}</For>
              </linearGradient>
            )}
          </For>
        </defs>
        <path d={MODAL_SILHOUETTE} fill="#62DE61" />
        <For each={MODAL_FACES}>{(f) => <path d={f.d} fill={typeof f.fill === 'number' ? `url(#${id}-${f.fill})` : f.fill} />}</For>
      </Show>
    </Mark>
  )
}

export function GitHubIcon(props: { size?: number; class?: string }) {
  const s = () => props.size ?? 16
  return (
    <svg width={s()} height={s()} viewBox="0 0 16 16" fill="currentColor" class={`shrink-0 ${props.class ?? ''}`} aria-hidden="true">
      <path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27s1.36.09 2 .27c1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.01 8.01 0 0 0 16 8c0-4.42-3.58-8-8-8Z" />
    </svg>
  )
}

export function ExaIcon(props: { size?: number; class?: string }) {
  const s = () => props.size ?? 16
  return (
    <svg
      width={s()}
      height={s()}
      viewBox="0 0 554 528"
      fill="currentColor"
      class={`shrink-0 text-[#1840ED] [[data-theme='dark']_&]:text-[#5c82ff] ${props.class ?? ''}`}
      aria-hidden="true"
    >
      <path
        fill-rule="evenodd"
        d="M4,378 L26,440 L262,523 L291,523 L527,440 L549,379 L313,4 L240,4Z M108,404 L119,399 L271,346 L282,346 L442,402 L446,405 L446,416 L444,418 L283,474 L270,474 L112,419 L108,416Z M303,98 L310,96 L314,97 L471,346 L471,349 L463,358 L301,301 L301,100Z M250,98 L252,100 L252,301 L90,358 L82,349 L82,346 L239,97 L243,96Z"
      />
    </svg>
  )
}

const BRAND_ICONS: Record<string, (props: MarkProps) => JSX.Element> = {
  modal: ModalIcon,
  sprites: SpritesIcon,
  daytona: DaytonaIcon,
  e2b: E2BIcon,
}

export function ProviderIcon(props: MarkProps & { provider: string }) {
  return (
    <Show
      when={BRAND_ICONS[props.provider]}
      fallback={
        <Show when={paired(props.provider)} fallback={<Cloud size={props.size ?? 15} class={props.class} />}>
          <Laptop size={props.size ?? 15} class={props.class} />
        </Show>
      }
    >
      {(Icon) => <Dynamic component={Icon()} size={props.size} mono={props.mono} class={props.class} />}
    </Show>
  )
}

export function StatusMark(props: { status: Shown; class?: string }) {
  return (
    <span class={`relative inline-flex size-3.5 shrink-0 items-center justify-center ${props.class ?? ''}`} aria-hidden="true">
      <Show when={props.status === 'running' || props.status === 'starting'}>
        <span class="size-2 rounded-full bg-accent pulse" />
      </Show>
      <Show when={props.status === 'waiting'}>
        <span class="size-2 rounded-full bg-warn" />
      </Show>
      <Show when={props.status === 'error'}>
        <span class="size-2 rounded-full bg-bad" />
      </Show>
      <Show when={props.status === 'done'}>
        <span class="size-2 rounded-full bg-done" />
      </Show>
      <Show when={props.status === 'background'}>
        <span class="size-2 rounded-full border-[1.5px] border-mute" />
      </Show>
      <Show when={props.status === 'idle'}>
        <span class="size-1.5 rounded-full bg-faint/60" />
      </Show>
    </span>
  )
}

export const statusTone: Record<Shown, string> = {
  waiting: 'text-warn',
  error: 'text-bad',
  running: 'text-accent',
  starting: 'text-accent',
  done: 'text-done',
  background: 'text-mute',
  idle: '',
}

export const statusWord: Record<Shown, string> = {
  idle: '',
  done: 'Done',
  background: 'Waiting',
  starting: 'Starting',
  running: 'Working',
  waiting: 'Needs you',
  error: 'Failed',
}

export type BtnKind = 'primary' | 'plain' | 'ghost' | 'danger' | 'danger-ghost'

type BtnProps = {
  kind?: BtnKind
  type?: 'button' | 'submit'
  small?: boolean
  disabled?: boolean
  title?: string
  class?: string
  onClick?: (e: MouseEvent) => void
  children: JSX.Element
}

export function Btn(props: BtnProps) {
  const kind = () => props.kind ?? 'plain'
  return (
    <button
      type={props.type ?? 'button'}
      title={props.title}
      disabled={props.disabled}
      onClick={props.onClick}
      class={`inline-flex shrink-0 items-center justify-center gap-1.5 rounded-lg font-medium whitespace-nowrap transition-colors duration-100 disabled:opacity-40 ${
        props.small ? 'h-7 px-2.5 text-[12.5px]' : 'h-8 px-3 text-[13px]'
      } ${props.class ?? ''}`}
      classList={{
        'bg-ink text-bg hover:opacity-90': kind() === 'primary',
        'border border-line bg-raised hover:border-faint': kind() === 'plain',
        'text-mute hover:bg-ink/5 hover:text-ink': kind() === 'ghost',
        'border border-bad/40 text-bad hover:bg-bad/10': kind() === 'danger',
        'text-bad hover:bg-bad/10': kind() === 'danger-ghost',
      }}
    >
      {props.children}
    </button>
  )
}

export function IconBtn(props: {
  label: string
  active?: boolean
  disabled?: boolean
  onClick?: (e: MouseEvent) => void
  class?: string
  children: JSX.Element
}) {
  return (
    <button
      type="button"
      aria-label={props.label}
      title={props.label}
      disabled={props.disabled}
      onClick={props.onClick}
      class={`inline-flex size-8 shrink-0 items-center justify-center rounded-lg text-mute transition-colors duration-100 hover:bg-ink/5 hover:text-ink disabled:pointer-events-none disabled:opacity-40 ${props.class ?? ''}`}
      classList={{ 'bg-ink/5 text-ink': props.active }}
    >
      {props.children}
    </button>
  )
}

export type MenuItem =
  | {
      label: string
      hint?: string
      detail?: string
      icon?: JSX.Element
      danger?: boolean
      checked?: boolean
      disabled?: boolean
      onSelect: () => void
    }
  | 'sep'
  | 'col'
  | { heading: string }

export function escapeCloses(close: () => void) {
  return (e: KeyboardEvent) => {
    if (e.key !== 'Escape' || e.defaultPrevented) return
    e.preventDefault()
    e.stopPropagation()
    close()
  }
}

export function Menu(props: {
  items: MenuItem[]
  align?: 'start' | 'end'
  side?: 'top' | 'bottom'
  label: string
  class?: string
  children: JSX.Element
}) {
  const [open, setOpen] = createSignal(false)
  const [pos, setPos] = createSignal<{ x: number; y: number; w: number; h: number }>({ x: 0, y: 0, w: 0, h: 0 })
  let btn!: HTMLButtonElement
  const close = () => {
    setOpen(false)
    document.removeEventListener('keydown', onKey)
  }
  const onKey = escapeCloses(close)
  const columns = () => {
    const out: Exclude<MenuItem, 'col'>[][] = [[]]
    for (const it of props.items) {
      if (it === 'col') out.push([])
      else out[out.length - 1].push(it)
    }
    return out
  }
  const toggle = () => {
    if (open()) return close()
    const r = btn.getBoundingClientRect()
    setPos({ x: r.left, y: r.top, w: r.width, h: r.height })
    setOpen(true)
    document.addEventListener('keydown', onKey)
  }
  onCleanup(() => document.removeEventListener('keydown', onKey))
  const style = (): JSX.CSSProperties => {
    const p = pos()
    const s: JSX.CSSProperties = { position: 'fixed' }
    const above = p.y - 12
    const below = window.innerHeight - p.y - p.h - 12
    const want = props.side ?? 'bottom'
    const room = want === 'top' ? above : below
    const other = want === 'top' ? below : above
    const side = room < 320 && other > room ? (want === 'top' ? 'bottom' : 'top') : want
    if (side === 'bottom') s.top = `${p.y + p.h + 4}px`
    else s.bottom = `${window.innerHeight - p.y + 4}px`
    s['max-height'] = `${Math.max(120, Math.min(window.innerHeight * 0.7, side === 'top' ? above : below))}px`
    if ((props.align ?? 'start') === 'start') {
      const left = Math.min(p.x, window.innerWidth - 240)
      s.left = `${left}px`
      s['max-width'] = `${window.innerWidth - left - 8}px`
    } else {
      const right = Math.max(8, window.innerWidth - p.x - p.w)
      s.right = `${right}px`
      s['max-width'] = `${window.innerWidth - right - 8}px`
    }
    return s
  }
  return (
    <>
      <button
        ref={btn}
        type="button"
        aria-label={props.label}
        title={props.label}
        aria-haspopup="menu"
        aria-expanded={open()}
        class={props.class}
        onClick={toggle}
      >
        {props.children}
      </button>
      <Show when={open()}>
        <Portal>
          <div class="fixed inset-0 z-40" onClick={close} />
          <div
            role="menu"
            style={style()}
            class="z-50 flex min-w-44 flex-col rounded-xl border border-line bg-raised p-1 text-[13px]"
            classList={{ 'shadow-[var(--shadow)]': true }}
          >
            <div class="flex min-h-0 gap-1">
              {columns().map((items, i) => (
                <div
                  class="min-w-28 flex-auto overflow-y-auto overscroll-contain sm:min-w-36"
                  classList={{ 'border-l border-line pl-1': i > 0 }}
                >
                  {items.map((it) =>
                    it === 'sep' ? (
                      <div class="my-1 h-px bg-line" />
                    ) : 'heading' in it ? (
                      <div class="px-2.5 pt-1.5 pb-1 text-[11px] font-medium text-faint">{it.heading}</div>
                    ) : (
                      <button
                        role="menuitem"
                        disabled={it.disabled}
                        class="flex w-full items-center gap-3 rounded-lg px-2.5 py-1.5 text-left hover:bg-ink/5 disabled:opacity-40"
                        classList={{ 'text-bad': it.danger }}
                        onClick={() => {
                          close()
                          it.onSelect()
                        }}
                      >
                        <Show when={it.icon}>
                          <span class="-mr-1 flex w-5 shrink-0 justify-center text-mute">{it.icon}</span>
                        </Show>
                        <span class={it.hint ? 'shrink-0' : 'min-w-0 flex-1 truncate'}>
                          {it.label}
                          <Show when={it.detail}>
                            <span class="mt-0.5 mb-px block max-w-64 text-[11.5px] leading-snug whitespace-normal text-faint">
                              {it.detail}
                            </span>
                          </Show>
                        </span>
                        <Show when={it.hint}>
                          <span class="min-w-0 flex-1 truncate text-right text-[11.5px] text-faint">{it.hint}</span>
                        </Show>
                        <Show when={it.checked}>
                          <span class="text-accent">✓</span>
                        </Show>
                      </button>
                    ),
                  )}
                </div>
              ))}
            </div>
          </div>
        </Portal>
      </Show>
    </>
  )
}

export function Field(props: { label: string; hint?: string; children: JSX.Element }) {
  return (
    <label class="block">
      <div class="mb-1 text-[12.5px] font-medium">{props.label}</div>
      {props.children}
      <Show when={props.hint}>
        <div class="mt-1 text-[12px] text-mute">{props.hint}</div>
      </Show>
    </label>
  )
}

export const inputClass = 'h-8 min-w-0 rounded-lg border border-line bg-raised px-2.5 text-[13px] placeholder:text-faint focus:border-faint'

const [viewing, setViewing] = createSignal<string | null>(null)

export function viewPicture(src: string) {
  setViewing(src)
}

export function Picture(props: { src: string; class?: string }) {
  return (
    <img
      class={`cursor-zoom-in ${props.class ?? ''}`}
      src={props.src}
      role="button"
      tabindex="0"
      aria-label="View image"
      onClick={() => setViewing(props.src)}
      onKeyDown={(e) => e.key === 'Enter' && setViewing(props.src)}
    />
  )
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KB`
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(1)} GB`
}

export function Thumbs(props: { parts: InputPart[]; class?: string }) {
  const images = () => props.parts.filter((p) => p.type === 'image')
  const files = () => props.parts.filter((p) => p.type === 'file')
  return (
    <Show when={images().length || files().length}>
      <div class={`flex max-w-[85%] flex-wrap justify-end gap-2 ${props.class ?? ''}`}>
        <For each={images()}>
          {(p) => <Picture class="size-14 rounded-lg border border-line object-cover" src={`data:${p.media_type};base64,${p.data}`} />}
        </For>
        <For each={files()}>
          {(p) => (
            <button
              type="button"
              title={p.path}
              onClick={() => openFile({ path: p.path })}
              class="inline-flex max-w-64 items-center gap-1.5 rounded-lg border border-line bg-raised px-2.5 py-1.5 text-left text-[12.5px] hover:border-faint"
            >
              <FileIcon size={13} class="shrink-0 text-mute" />
              <span class="min-w-0 truncate font-medium">{p.name}</span>
              <span class="shrink-0 text-[11.5px] text-faint tabular-nums">{formatBytes(p.size)}</span>
            </button>
          )}
        </For>
      </div>
    </Show>
  )
}

export function PictureViewer() {
  const close = () => setViewing(null)
  createEffect(() => {
    if (!viewing()) return
    const onKey = escapeCloses(close)
    document.addEventListener('keydown', onKey)
    onCleanup(() => document.removeEventListener('keydown', onKey))
  })
  return (
    <Show when={viewing()}>
      <Portal>
        <div
          class="fixed inset-0 z-50 flex cursor-zoom-out items-center justify-center bg-black/80 p-4 sm:p-10"
          role="dialog"
          aria-label="Image"
          onClick={close}
        >
          <img class="max-h-full max-w-full rounded-lg object-contain shadow-2xl" src={viewing()!} />
          <button
            aria-label="Close"
            class="absolute top-4 right-4 flex size-9 items-center justify-center rounded-full bg-white/10 text-[18px] leading-none text-white hover:bg-white/20"
            onClick={close}
          >
            ×
          </button>
        </div>
      </Portal>
    </Show>
  )
}

const [ctx, setCtx] = createSignal<{ x: number; y: number; items: MenuItem[] } | null>(null)

export function openContextMenu(e: MouseEvent, items: MenuItem[]) {
  e.preventDefault()
  setCtx({ x: e.clientX, y: e.clientY, items })
}

export function ContextMenuHost() {
  const close = () => setCtx(null)
  createEffect(() => {
    if (!ctx()) return
    const onKey = escapeCloses(close)
    document.addEventListener('keydown', onKey)
    window.addEventListener('resize', close)
    window.addEventListener('scroll', close, true)
    onCleanup(() => {
      document.removeEventListener('keydown', onKey)
      window.removeEventListener('resize', close)
      window.removeEventListener('scroll', close, true)
    })
  })
  return (
    <Show when={ctx()}>
      {(c) => (
        <Portal>
          <div class="fixed inset-0 z-50" onPointerDown={close} onContextMenu={(e) => (e.preventDefault(), close())}>
            <div
              role="menu"
              class="absolute min-w-48 rounded-xl border border-line bg-raised p-1 shadow-[var(--shadow)]"
              style={{
                left: `${Math.min(c().x, window.innerWidth - 216)}px`,
                top: `${Math.min(c().y, window.innerHeight - 16 - c().items.length * 34)}px`,
              }}
              onPointerDown={(e) => e.stopPropagation()}
            >
              <For each={c().items}>
                {(it) =>
                  it === 'sep' || it === 'col' ? (
                    <div class="my-1 h-px bg-line" />
                  ) : 'heading' in it ? (
                    <div class="px-2.5 py-1 text-[11.5px] text-faint">{it.heading}</div>
                  ) : (
                    <button
                      role="menuitem"
                      disabled={it.disabled}
                      class="flex w-full items-center rounded-lg px-2.5 py-1.5 text-left text-[13px] hover:bg-ink/5 disabled:opacity-40 max-md:py-2.5"
                      classList={{ 'text-bad': !!it.danger }}
                      onClick={() => {
                        close()
                        it.onSelect()
                      }}
                    >
                      {it.label}
                    </button>
                  )
                }
              </For>
            </div>
          </div>
        </Portal>
      )}
    </Show>
  )
}
