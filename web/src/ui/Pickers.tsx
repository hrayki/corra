import { Show, createMemo, createSignal } from 'solid-js'
import type { AgentSettings } from '../proto/AgentSettings'
import type { AgentKind } from '../proto/AgentKind'
import type { Choice } from '../proto/Choice'
import ShieldOff from 'lucide-solid/icons/shield-off'
import { offered, pickerState, type Session } from '../lib/choices'
import { harnessOf, state } from '../lib/state'
import type { HarnessInfo } from '../proto/HarnessInfo'
import type { Machine } from '../proto/Machine'
import { MAIN, seatIn, seatsOf, type Seat } from '../lib/accounts'
import { SeatIcon } from './icons'
import { Menu, type MenuItem } from './menus'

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
  const same = () => shown().agent === agent() && shown().account === seat().account
  const elsewhere = createMemo(() => offered(state.choices, shown().agent, props.machine).models ?? [])
  const move = (model?: string) => {
    const to = shown()
    const next = { account: to.account, ...(model ? { model } : {}) }
    if (to.agent === agent()) props.onChange(next)
    else props.onSwitch?.(to.agent, next)
  }
  const otherItems = (): MenuItem[] => {
    const to = shown()
    const name = harnessOf(agent()).name
    const why = !to.ready
      ? 'Sign in under Settings › Accounts first.'
      : props.busy && to.agent !== agent()
        ? `You can switch once ${name} is done.`
        : ''
    const list = elsewhere()
    return [
      { heading: to.label, note: why || undefined },
      ...(list.length ? list : [{ id: '', name: 'Default model', hint: undefined }]).map((m) => ({
        label: m.name,
        detail: m.hint,
        disabled: !!why,
        onSelect: () => move(m.id || undefined),
      })),
    ]
  }
  const pickModel = (id: string) => props.onChange({ model: id })
  const ownItems = (): MenuItem[] => [
    { heading: seats().length ? seat().label : 'Model' },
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
          onSelect: () => pickModel(m.id),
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
        class={`${BYPASS.has(st().mode.id) ? bypass : quiet} shrink-0`}
        items={st().modes.map((m) => ({
          label: m.name,
          detail: m.hint,
          checked: m.id === st().mode.id,
          onSelect: () => props.onChange({ permission_mode: m.id }),
        }))}
      >
        <Show when={BYPASS.has(st().mode.id)}>
          <ShieldOff size={12} class="shrink-0" />
        </Show>
        <span class="max-md:hidden">{st().mode.name}</span>
        <span class="md:hidden">{st().mode.id === 'bypassEverything' ? 'Bypass all' : st().mode.name.split(' ')[0]}</span>
      </Menu>
    ),
    model: (
      <Menu
        label="Model and effort"
        side="top"
        align="end"
        class={`${quiet} min-w-0`}
        onOpen={() => setLooking(undefined)}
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
