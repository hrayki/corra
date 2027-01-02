import { Show, createMemo, createSignal } from 'solid-js'
import { go } from '../lib/nav'
import type { AgentSettings } from '../proto/AgentSettings'
import type { AgentKind } from '../proto/AgentKind'
import type { Choice } from '../proto/Choice'
import HandPalm from '~glyph/hand-palm'
import ShieldOff from '~glyph/shield-slash'
import { closestEffort, findModel, offered, pickerState, type Session } from '../lib/choices'
import { harnessOf, state } from '../lib/state'
import type { Offer } from '../lib/harness'
import type { HarnessInfo } from '../proto/HarnessInfo'
import type { Machine } from '../proto/Machine'
import { MAIN, seatIn, seatsOf, type Seat } from '../lib/accounts'
import { SeatIcon } from './icons'
import { Menu, type MenuItem } from './menus'

const SIZE = { w: 480, h: 352 }
const BYPASS = new Set(['bypassPermissions', 'bypassEverything'])

const quiet =
  'inline-flex h-7 items-center gap-1 whitespace-nowrap rounded-lg px-2 text-[12.5px] text-mute hover:bg-ink/5 hover:text-ink max-md:h-9'

const bypass =
  'inline-flex h-7 items-center gap-1 whitespace-nowrap rounded-lg px-2 text-[12.5px] font-medium text-warn hover:bg-warn/10 max-md:h-9'

export function SettingsPickers(props: {
  settings: AgentSettings
  onChange: (s: AgentSettings) => void
  agent?: AgentKind
  harness?: HarnessInfo
  machine?: Machine
  session?: Session
  efforts?: Choice[]
  mode?: string
  busy?: boolean
  onSwitch?: (agent: AgentKind, s: AgentSettings) => void
  offers?: Offer[]
}) {
  const agent = () => props.agent ?? state.harnesses[0]?.kind ?? 'claude'
  const harness = () => props.harness ?? harnessOf(agent())
  const list = createMemo(() => offered(state.choices, agent(), props.machine, props.session))
  const models = () => list().models ?? []
  const st = createMemo(() =>
    pickerState({
      harness: harness(),
      settings: props.settings,
      models: models(),
      modes: list().modes,
      efforts: props.efforts,
      model: list().model,
      mode: props.mode,
    }),
  )
  const seats = createMemo(() => (props.onSwitch ? seatsOf(state.harnesses, state.accounts) : []))
  const seat = createMemo(() => seatIn(seatsOf(state.harnesses, state.accounts), agent(), props.settings))
  const [looking, setLooking] = createSignal<Seat>()
  const shown = () => looking() ?? seat()
  const [steady, setSteady] = createSignal(true)
  const opens = () => {
    setLooking(undefined)
    setSteady(seats().length > 1 || !state.choices.some((c) => c.agent === agent()))
  }
  const same = () => shown().agent === agent() && shown().account === seat().account
  const there = createMemo(() => offered(state.choices, shown().agent, props.machine))
  const wanted = createMemo((): AgentSettings => {
    const to = shown().agent
    if (to === agent()) return props.settings
    const last = state.picks[to]
    const known = there().models ?? []
    const model = findModel(known, last?.model) ? last?.model : (harnessOf(to).default_model ?? there().model ?? known[0]?.id)
    return { model, effort: last?.effort ?? props.settings.effort }
  })
  const would = createMemo(() =>
    pickerState({ harness: harnessOf(shown().agent), settings: wanted(), models: there().models ?? [], model: there().model }),
  )
  const move = (change: AgentSettings) => {
    const to = shown()
    if (to.agent === agent()) props.onChange({ account: to.account, ...change })
    else props.onSwitch?.(to.agent, { account: to.account, ...change })
  }
  const offer = (agent: AgentKind) => props.offers?.find((o) => o.harness.kind === agent)
  const otherItems = (): MenuItem[] => {
    const to = shown()
    const place = offer(to.agent)
    if (!to.ready) {
      return [
        { heading: to.label, note: 'Not signed in yet.' },
        { label: 'Sign in…', onSelect: () => go({ kind: 'settings', page: 'accounts' }) },
      ]
    }
    const why =
      place && !place.ready
        ? `${place.note}.`
        : props.busy && to.agent !== agent()
          ? `You can switch once ${harnessOf(agent()).name} is done.`
          : ''
    const known = there().models ?? []
    return [
      { heading: to.label, note: why || place?.note || undefined },
      ...(known.length
        ? known.map((m) => ({
            label: m.name,
            detail: m.hint,
            checked: would().model?.id === m.id,
            soft: true,
            disabled: !!why,
            onSelect: () => move({ model: m.id, effort: closestEffort(wanted().effort, m.efforts ?? []) }),
          }))
        : [{ label: 'Default model', disabled: !!why, onSelect: () => move({}) }]),
      ...(would().efforts.length
        ? [
            'col' as const,
            { heading: 'Effort' },
            ...would().efforts.map((e) => ({
              label: e.name,
              checked: would().effort === e.id,
              soft: true,
              disabled: !!why,
              onSelect: () => move({ model: would().model?.id, effort: e.id }),
            })),
          ]
        : []),
    ]
  }
  const pickModel = (m: Choice) => {
    const effort = m.efforts && closestEffort(props.settings.effort, m.efforts)
    props.onChange({ model: m.id, ...(effort && effort !== props.settings.effort ? { effort } : {}) })
  }
  const ownItems = (): MenuItem[] => [
    { heading: seats().length ? seat().label : 'Model', note: offer(agent())?.note },
    ...(!models().length
      ? [
          {
            label: st().modelName,
            detail: `The list shows once ${harness().name} has started here.`,
            checked: true,
            onSelect: () => {},
          },
        ]
      : models().map((m) => ({
          label: m.name,
          detail: m.hint,
          checked: st().model?.id === m.id,
          onSelect: () => pickModel(m),
        }))),
    ...(st().efforts.length
      ? [
          'col' as const,
          { heading: 'Effort' },
          ...st().efforts.map((e) => ({
            label: e.name,
            checked: st().effort === e.id,
            onSelect: () => props.onChange({ effort: e.id }),
          })),
        ]
      : []),
  ]
  return {
    mode: (
      <Menu
        label="Permissions"
        side="top"
        class={`${BYPASS.has(st().mode.id) ? bypass : quiet} min-w-0`}
        items={st().modes.map((m) => ({
          label: m.name,
          detail: m.hint,
          checked: m.id === st().mode.id,
          onSelect: () => props.onChange({ permission_mode: m.id }),
        }))}
      >
        <Show when={BYPASS.has(st().mode.id)} fallback={<HandPalm size={16} class="shrink-0" />}>
          <ShieldOff size={16} class="shrink-0" />
        </Show>
        <span class="min-w-0 truncate max-md:hidden">{st().mode.name}</span>
        <span class="min-w-0 truncate md:hidden">{st().mode.id === 'bypassEverything' ? 'Bypass all' : st().mode.name.split(' ')[0]}</span>
      </Menu>
    ),
    model: (
      <Menu
        label="Model and effort"
        side="top"
        align="end"
        class={`${quiet} min-w-0`}
        onOpen={opens}
        size={steady() ? SIZE : undefined}
        rail={
          seats().length > 1
            ? seats().map((x) => ({
                label: x.label,
                icon: <SeatIcon agent={x.agent} name={x.name} size={17} />,
                shown: x.agent === shown().agent && x.account === shown().account,
                current: x.agent === agent() && x.account === seat().account,
                onSelect: () => setLooking(x),
              }))
            : undefined
        }
        items={same() ? ownItems() : otherItems()}
      >
        <Show when={props.onSwitch}>
          <span class="shrink-0" title={seat().label} classList={{ 'mr-1.5': seat().account !== MAIN, 'mr-0.5': seat().account === MAIN }}>
            <SeatIcon agent={agent()} name={seat().name} size={14} />
          </span>
        </Show>
        <Show when={props.onSwitch && seat().account !== MAIN}>
          <span class="max-w-24 shrink-0 truncate text-faint @max-xl:hidden">{seat().name}</span>
        </Show>
        <span class="min-w-0 truncate">{st().modelName}</span>
        <Show when={st().effortName}>
          <span class="shrink-0 text-faint @max-xl:hidden">{st().effortName}</span>
        </Show>
      </Menu>
    ),
  }
}
