import ChevronDown from 'lucide-solid/icons/chevron-down'
import ChevronsUpDown from 'lucide-solid/icons/chevrons-up-down'
import Plus from 'lucide-solid/icons/plus'
import { Show } from 'solid-js'
import { makers, paired, providerLabel } from '../lib/catalog'
import { listed } from '../lib/format'
import { machineLook } from '../lib/machines'
import { managerHomes, managersIn } from '../lib/managers'
import { go } from '../lib/nav'
import { state } from '../lib/state'
import type { ManagerPlace } from '../proto/ManagerPlace'
import type { Project } from '../proto/Project'
import { quietMenu } from './controls'
import { ProviderIcon } from './icons'
import { Menu, type MenuItem } from './menus'
import { formPill } from './ProjectForm'

export type Place = { key: string; label: string; goal: string; provider: string; detail?: string; home?: Project; to: ManagerPlace }

const names = (home: Project) => listed(managersIn(home.id).map((t) => t.title))

const ownPlace = (home: Project): Place => ({
  key: home.default_machine ?? home.id,
  label: state.machines[home.default_machine ?? '']?.name ?? `This ${providerLabel(home.provider)} machine`,
  goal: '',
  provider: home.provider,
  home,
  to: { on: 'shared', project: home.id },
})

export function managerPlaces(own?: Project): Place[] {
  const homes = managerHomes().filter((h) => h.id !== own?.id && managersIn(h.id).length)
  const alone = own && managersIn(own.id).length < 2
  const fresh = makers().flatMap((p): Place[] => {
    if (p.name === 'server')
      return p.kinds.map((k) => ({
        key: `new:${p.name}:${k.name}`,
        label: `New machine on ${k.label}`,
        goal: `a new machine on ${k.label}`,
        provider: p.name,
        to: { on: 'new', provider: p.name, kind: k.name },
      }))
    return [
      {
        key: `new:${p.name}`,
        label: `New ${p.label} machine`,
        goal: `a new ${p.label} machine`,
        provider: p.name,
        to: { on: 'new', provider: p.name },
      },
    ]
  })
  return [
    ...(own && !own.default_machine ? [ownPlace(own)] : []),
    ...fresh.filter((p) => !alone || p.provider !== own.provider || (p.to.on === 'new' && p.to.kind && p.to.kind !== own.kind)),
    ...homes
      .filter((h) => !h.default_machine)
      .map((h): Place => ({
        key: h.id,
        label: `Shared with ${names(h)}`,
        goal: `${names(h)}’s machine`,
        provider: h.provider,
        home: h,
        to: { on: 'shared', project: h.id },
      })),
    ...Object.values(state.machines)
      .filter((m) => paired(m.provider) && m.status !== 'destroyed')
      .map((m): Place => {
        const home = homes.find((h) => h.default_machine === m.id)
        return {
          key: m.id,
          label: m.name,
          goal: m.name,
          provider: m.provider,
          detail:
            [m.status !== 'connected' && machineLook(m).word, home && `shared with ${names(home)}`].filter(Boolean).join(', ') || undefined,
          home,
          to: { on: 'computer', machine: m.id },
        }
      }),
  ]
}

export const placeNow = (own: Project) => managerPlaces(own).find((p) => p.key === (own.default_machine ?? own.id)) ?? ownPlace(own)

export function PlacePicker(props: { places: Place[]; place?: Place; quiet?: boolean; onPick: (place: Place) => void }) {
  const items = (): MenuItem[] => [
    ...props.places.map((p) => ({
      label: p.label,
      detail: p.detail,
      icon: <ProviderIcon provider={p.provider} size={14} />,
      checked: p.key === props.place?.key,
      onSelect: () => props.onPick(p),
    })),
    ...(props.places.length ? ['sep' as const] : []),
    { label: 'Add a cloud provider…', icon: <Plus size={14} />, onSelect: () => go({ kind: 'settings', page: 'accounts' }) },
    { label: 'Pair a computer…', icon: <Plus size={14} />, onSelect: () => go({ kind: 'settings', page: 'machines', pair: true }) },
  ]
  return (
    <Menu
      label="Runs on"
      side={props.quiet ? 'top' : 'bottom'}
      class={props.quiet ? `${quietMenu} max-w-full min-w-0` : `${formPill} max-w-full max-md:h-10`}
      items={items()}
    >
      <Show when={props.place}>
        {(p) => <ProviderIcon provider={p().provider} mono={props.quiet} size={14} class="shrink-0 text-mute" />}
      </Show>
      <span class="truncate">{props.place?.label ?? 'Pick where it runs'}</span>
      <Show when={props.quiet} fallback={<ChevronDown size={13} class="shrink-0 text-faint" />}>
        <ChevronsUpDown size={13} class="shrink-0 text-faint @max-md:hidden" />
      </Show>
    </Menu>
  )
}
