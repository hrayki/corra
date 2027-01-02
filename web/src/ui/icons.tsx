import { For, Show, createUniqueId, type JSX } from 'solid-js'
import { Dynamic } from 'solid-js/web'
import type { AgentKind } from '../proto/AgentKind'
import Cloud from '~glyph/cloud'
import Laptop from '~glyph/laptop'
import Server from '~glyph/hard-drives'
import { paired } from '../lib/catalog'
import { steadyImage } from '../lib/steadyImage'
import { blobSrc } from '../lib/upload'
import type { Project } from '../proto/Project'

const CLAUDE_MARK =
  'm4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z'

const ARCH =
  'M89.7 93.7c4.67 3.5 11.67 1.17 5.25-5.25C75.7 69.78 79.78 18.45 55.87 18.45S36.03 69.78 16.78 88.45c-7 7 .59 8.75 5.25 5.25C40.12 81.45 38.95 59.86 55.87 59.86S71.62 81.45 89.7 93.7Z'

function ClaudeMark(props: { size: number }) {
  return (
    <svg width={props.size} height={props.size} viewBox="0 0 24 24" aria-hidden="true">
      <path d={CLAUDE_MARK} fill="#D97757" />
    </svg>
  )
}

function AntigravityMark(props: { size: number }) {
  const id = createUniqueId()
  return (
    <svg width={props.size} height={props.size} viewBox="12 12 88 88" aria-hidden="true">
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

const OPENAI_MARK =
  'M9.205 8.658v-2.26c0-.19.072-.333.238-.428l4.543-2.616c.619-.357 1.356-.523 2.117-.523 2.854 0 4.662 2.212 4.662 4.566 0 .167 0 .357-.024.547l-4.71-2.759a.797.797 0 00-.856 0l-5.97 3.473zm10.609 8.8V12.06c0-.333-.143-.57-.429-.737l-5.97-3.473 1.95-1.118a.433.433 0 01.476 0l4.543 2.617c1.309.76 2.189 2.378 2.189 3.948 0 1.808-1.07 3.473-2.76 4.163zM7.802 12.703l-1.95-1.142c-.167-.095-.239-.238-.239-.428V5.899c0-2.545 1.95-4.472 4.591-4.472 1 0 1.927.333 2.712.928L8.23 5.067c-.285.166-.428.404-.428.737v6.898zM12 15.128l-2.795-1.57v-3.33L12 8.658l2.795 1.57v3.33L12 15.128zm1.796 7.23c-1 0-1.927-.332-2.712-.927l4.686-2.712c.285-.166.428-.404.428-.737v-6.898l1.974 1.142c.167.095.238.238.238.428v5.233c0 2.545-1.974 4.472-4.614 4.472zm-5.637-5.303l-4.544-2.617c-1.308-.761-2.188-2.378-2.188-3.948A4.482 4.482 0 014.21 6.327v5.423c0 .333.143.571.428.738l5.947 3.449-1.95 1.118a.432.432 0 01-.476 0zm-.262 3.9c-2.688 0-4.662-2.021-4.662-4.519 0-.19.024-.38.047-.57l4.686 2.71c.286.167.571.167.856 0l5.97-3.448v2.26c0 .19-.07.333-.237.428l-4.543 2.616c-.619.357-1.356.523-2.117.523zm5.899 2.83a5.947 5.947 0 005.827-4.756C22.287 18.339 24 15.84 24 13.296c0-1.665-.713-3.282-1.998-4.448.119-.5.19-.999.19-1.498 0-3.401-2.759-5.947-5.946-5.947-.642 0-1.26.095-1.88.31A5.962 5.962 0 0010.205 0a5.947 5.947 0 00-5.827 4.757C1.713 5.447 0 7.945 0 10.49c0 1.666.713 3.283 1.998 4.448-.119.5-.19 1-.19 1.499 0 3.401 2.759 5.946 5.946 5.946.642 0 1.26-.095 1.88-.309a5.96 5.96 0 004.162 1.713z'

export function CodexIcon(props: MarkProps) {
  const fill = () => (props.mono ? 'currentColor' : INK)
  return (
    <Mark {...props} viewBox="0 0 24 24">
      <path d={OPENAI_MARK} fill={fill()} fill-rule="evenodd" />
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

const GROK_FRONT =
  'M13.374 20.5407L24.4555 12.3506C24.9988 11.9491 25.7753 12.1057 26.0342 12.7294C27.3966 16.0185 26.7879 19.9712 24.0772 22.6851C21.3666 25.3989 17.595 25.9941 14.1477 24.6386L10.3818 26.3843C15.7832 30.0806 22.3422 29.1665 26.4409 25.0601C29.692 21.8051 30.6989 17.3683 29.7574 13.3673L29.7659 13.3758C28.4006 7.49809 30.1016 5.14871 33.5859 0.344576C33.6683 0.230667 33.7508 0.116757 33.8333 0L29.2482 4.59055V4.57631L13.3712 20.5436'
const GROK_BACK =
  'M11.0867 22.5312C7.20979 18.8234 7.87821 13.0852 11.1862 9.77618C13.6323 7.3271 17.64 6.32755 21.1385 7.79698L24.8959 6.05986C24.219 5.57005 23.3514 5.04322 22.3559 4.67301C17.8562 2.81914 12.469 3.7418 8.81115 7.40114C5.29271 10.9238 4.18626 16.3402 6.08628 20.9621C7.5056 24.4164 5.17893 26.8597 2.8352 29.3259C2.00465 30.2001 1.17126 31.0744 0.5 31.9999L11.0838 22.534'

export function GrokIcon(props: MarkProps) {
  const fill = () => (props.mono ? 'currentColor' : INK)
  return (
    <Mark {...props} viewBox="0.2 -1 34 34">
      <path d={GROK_FRONT} fill={fill()} />
      <path d={GROK_BACK} fill={fill()} />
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

const AGENT37 =
  'M2 3h9v3.4H2zM7.6 6.4H11V10H7.6zM2 10.2h9v3.4H2zM7.6 13.6H11v3.6H7.6zM2 17.4h9v3.4H2zM13 3h9v3.4h-9zM17.8 6.4H21l-3.8 14.4H14l3.8-14.4z'

export function Agent37Icon(props: MarkProps) {
  return (
    <Mark {...props} viewBox="0.5 1.5 23 21">
      <path d={AGENT37} fill={props.mono ? 'currentColor' : INK} fill-rule="evenodd" />
    </Mark>
  )
}

const SAIL =
  'M165.371 0.267C158.86 13.343 119.423 89.947 61.288 148.046C60.972 148.361 61.195 148.902 61.642 148.902H165.824C166.1 148.902 166.324 148.678 166.324 148.402V0.528C166.324 -0.004 165.608 -0.209 165.371 0.528ZM87.497 49.707C81.025 58.66 40.157 114.303 0.178 148.022C-0.179 148.323 0.037 148.902 0.505 148.902H87.933C88.209 148.902 88.383 148.678 88.383 148.402L88.383 50.041C88.383 49.554 87.782 49.313 87.497 49.707Z'

export function SailIcon(props: MarkProps) {
  return (
    <Mark {...props} viewBox="-3.3 -11.5 172 172">
      <path d={SAIL} fill={props.mono ? 'currentColor' : INK} />
    </Mark>
  )
}

export function AdvinIcon(props: MarkProps) {
  const size = () => `${props.size ?? 15}px`
  return (
    <span
      aria-hidden="true"
      class={`inline-block shrink-0 ${props.class ?? ''}`}
      style={{
        width: size(),
        height: size(),
        background: props.mono ? 'currentColor' : INK,
        mask: 'url(/advin.png) center / contain no-repeat',
      }}
    />
  )
}

const DIGITALOCEAN =
  'M12.04 0C5.408-.02.005 5.37.005 11.992h4.638c0-4.923 4.882-8.731 10.064-6.855a6.95 6.95 0 014.147 4.148c1.889 5.177-1.924 10.055-6.84 10.064v-4.61H7.391v4.623h4.61V24c7.86 0 13.967-7.588 11.397-15.83-1.115-3.59-3.985-6.446-7.575-7.575A12.8 12.8 0 0012.039 0zM7.39 19.362H3.828v3.564H7.39zm-3.563 0v-2.978H.85v2.978z'

export function DigitalOceanIcon(props: MarkProps) {
  return (
    <Mark {...props} viewBox="0 0 24 24">
      <path d={DIGITALOCEAN} fill={props.mono ? 'currentColor' : '#0080FF'} />
    </Mark>
  )
}

const HETZNER =
  'M0 0v24h24V0H0zm4.602 4.025h2.244c.509 0 .716.215.716.717v5.64h8.883v-5.64c0-.509.215-.717.717-.717h2.229c.5 0 .71.23.724.717v14.516c0 .509-.215.717-.717.717h-2.23c-.51 0-.717-.215-.717-.717v-5.735H7.562v5.735c0 .516-.215.717-.716.717H4.602c-.51 0-.717-.208-.717-.717V4.742c0-.509.207-.717.717-.717z'

export function HetznerIcon(props: MarkProps) {
  return (
    <Mark {...props} viewBox="0 0 24 24">
      <path d={HETZNER} fill={props.mono ? 'currentColor' : '#D50C2D'} />
    </Mark>
  )
}

export type Provider = 'modal' | 'agent37' | 'daytona' | 'e2b' | 'sprites' | 'sail' | 'advin' | 'digitalocean' | 'hetzner' | 'existing'

const BRAND_ICONS: Record<Exclude<Provider, 'existing'>, (props: MarkProps) => JSX.Element> = {
  modal: ModalIcon,
  agent37: Agent37Icon,
  sprites: SpritesIcon,
  daytona: DaytonaIcon,
  e2b: E2BIcon,
  sail: SailIcon,
  advin: AdvinIcon,
  digitalocean: DigitalOceanIcon,
  hetzner: HetznerIcon,
}

const HUES = [255, 160, 45, 305, 205, 15, 335, 185, 275, 145]

export const hueOf = (name: string) => HUES[[...name].reduce((n, c) => (n * 31 + c.codePointAt(0)!) % 9973, 7) % HUES.length]

const firstLetter = (name: string) => (name.match(/[\p{L}\p{N}]/u)?.[0] ?? '#').toUpperCase()

export function NameTile(props: { name: string; size: number; class?: string }) {
  return (
    <span
      class={`project-tile rounded-full! ${props.class ?? ''}`}
      style={{
        width: `${props.size}px`,
        height: `${props.size}px`,
        'font-size': `${Math.round(props.size * 0.52)}px`,
        '--hue': hueOf(props.name),
      }}
      aria-hidden="true"
    >
      {firstLetter(props.name)}
    </span>
  )
}

export function ProjectIcon(props: { project?: Project; size?: number; class?: string }) {
  const size = () => props.size ?? 16
  const image = steadyImage(() => (props.project?.icon ? blobSrc(props.project.icon, 'image/png') : undefined))
  return (
    <Show
      when={image.src()}
      fallback={
        <Show when={props.project}>
          {(p) => (
            <span
              class={`project-tile ${props.class ?? ''}`}
              style={{ width: `${size()}px`, height: `${size()}px`, 'font-size': `${size() * 0.58}px`, '--hue': hueOf(p().name) }}
              aria-hidden="true"
            >
              {firstLetter(p().name)}
            </span>
          )}
        </Show>
      }
    >
      {(url) => (
        <img
          data-ui="project-icon"
          src={url()}
          alt=""
          width={size()}
          height={size()}
          draggable={false}
          class={`shrink-0 rounded-sm object-contain ${props.class ?? ''}`}
          style={{ width: `${size()}px`, height: `${size()}px` }}
          onError={image.failed}
        />
      )}
    </Show>
  )
}

export function ProviderIcon(props: MarkProps & { provider: Provider | (string & {}) }) {
  const brand = () => (BRAND_ICONS as Partial<Record<string, (props: MarkProps) => JSX.Element>>)[props.provider]
  return (
    <Show
      when={brand()}
      fallback={
        <Dynamic
          component={paired(props.provider) ? Laptop : props.provider === 'server' ? Server : Cloud}
          size={props.size ?? 15}
          class={props.class}
        />
      }
    >
      {(Icon) => <Dynamic component={Icon()} size={props.size} mono={props.mono} class={props.class} />}
    </Show>
  )
}

const AGENT_MARKS: Record<AgentKind, (props: { size: number }) => JSX.Element> = {
  claude: ClaudeMark,
  codex: CodexIcon,
  opencode: OpenCodeIcon,
  antigravity: AntigravityMark,
  grok: GrokIcon,
}

export function SeatIcon(props: { agent: AgentKind; name: string; size?: number }) {
  return (
    <span class="relative inline-flex shrink-0">
      <AgentIcon agent={props.agent} size={props.size} />
      <Show when={props.name}>
        <span
          class="absolute -right-2 -bottom-1.5 flex h-3.5 min-w-3.5 items-center justify-center rounded-full bg-ink px-0.5 text-[9px] leading-none font-semibold text-bg"
          aria-hidden="true"
        >
          {props.name.slice(0, 1).toUpperCase()}
        </span>
      </Show>
    </span>
  )
}

export function AgentIcon(props: { agent: AgentKind; size?: number; class?: string; title?: string }) {
  return (
    <span
      class={`inline-flex shrink-0 items-center justify-center ${props.class ?? ''}`}
      title={props.title}
      aria-hidden={props.title ? undefined : 'true'}
    >
      <Dynamic component={AGENT_MARKS[props.agent]} size={props.size ?? 15} />
    </span>
  )
}
