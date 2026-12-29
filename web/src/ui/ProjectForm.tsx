import { Show } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import Plus from 'lucide-solid/icons/plus'
import { state } from '../lib/state'
import { cpuLabel, diskRange, fitDisk, fitSize, makers, paired, parseSize, providerOf, sizeLabel } from '../lib/catalog'
import { machineLook } from '../lib/machines'
import { go } from '../lib/nav'
import type { KindInfo } from '../proto/KindInfo'
import type { SizeLimits } from '../proto/SizeLimits'
import { Menu } from './menus'
import { ProviderIcon } from './icons'

export type ProjectPlace = { key: string; label: string; provider: string }

export const MAIN_POLICY = [
  { value: false, label: 'Ask me first', hint: 'Pushing to the default branch or a tag, and merging, wait for your yes.' },
  { value: true, label: 'Without asking', hint: 'Agents push to the default branch and tags, and merge, without asking.' },
]

export const formPill = 'inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-raised px-2.5 text-[13px] hover:border-faint'
const placePill = `${formPill} max-md:h-10`

export function projectPlaces(): ProjectPlace[] {
  const out: ProjectPlace[] = makers().map((p) => ({ key: p.name, label: p.label, provider: p.name }))
  for (const m of Object.values(state.machines)) {
    if (paired(m.provider) && m.status !== 'destroyed') out.push({ key: `machine:${m.id}`, label: m.name, provider: m.provider })
  }
  return out
}

function placeTrouble(place: ProjectPlace): string | undefined {
  if (!place.key.startsWith('machine:')) return providerOf(place.provider)?.connected === false ? 'Needs its key' : undefined
  const m = state.machines[place.key.slice(8)]
  return m && m.status !== 'connected' ? machineLook(m).word : undefined
}

export function PlaceAndKindPicker(props: {
  places: ProjectPlace[]
  selectedPlace?: string
  fallbackLabel?: string
  onSelectPlace: (key: string) => void
  kinds: KindInfo[]
  selectedKind?: KindInfo
  onSelectKind: (kind: string) => void
}) {
  const current = (): ProjectPlace | undefined => {
    const key = props.selectedPlace
    const listed = props.places.find((x) => x.key === key)
    if (listed || !key || !props.fallbackLabel) return listed
    return { key, label: props.fallbackLabel, provider: state.machines[key.replace(/^machine:/, '')]?.provider ?? key }
  }
  const all = () => {
    const now = current()
    return now && !props.places.some((x) => x.key === now.key) ? [now, ...props.places] : props.places
  }
  const currentLabel = () => current()?.label ?? props.fallbackLabel ?? ''
  return (
    <>
      <Show when={all().length}>
        <Menu
          label="Runs on"
          class={placePill}
          items={[
            ...all().map((x) => ({
              label: x.label,
              detail: placeTrouble(x),
              icon: <ProviderIcon provider={x.provider} size={14} />,
              checked: x.key === props.selectedPlace,
              onSelect: () => props.onSelectPlace(x.key),
            })),
            'sep' as const,
            { label: 'Add a cloud provider…', icon: <Plus size={14} />, onSelect: () => go({ kind: 'settings', page: 'accounts' }) },
            { label: 'Pair a computer…', icon: <Plus size={14} />, onSelect: () => go({ kind: 'settings', page: 'machines', pair: true }) },
          ]}
        >
          <Show when={current()}>{(c) => <ProviderIcon provider={c().provider} size={14} class="text-mute" />}</Show>
          <span>{currentLabel()}</span>
          <Show when={current() && placeTrouble(current()!)}>{(text) => <span class="text-warn">{text()}</span>}</Show>
          <ChevronDown size={13} class="text-faint" />
        </Menu>
      </Show>
      <Show when={props.kinds.length > (props.selectedKind ? 1 : 0)}>
        <Menu
          label="Kind"
          class={placePill}
          items={props.kinds.map((k) => ({
            label: k.label,
            detail: k.about || undefined,
            checked: k.name === props.selectedKind?.name,
            onSelect: () => props.onSelectKind(k.name),
          }))}
        >
          <span>{props.selectedKind?.label ?? 'Pick one'}</span>
          <ChevronDown size={13} class="text-faint" />
        </Menu>
      </Show>
    </>
  )
}

type SizeProps = {
  limits: SizeLimits
  size: string
  onChange: (size: string) => void
  pill?: string
  diskGb?: number
  onDiskChange?: (diskGb: number) => void
}

export function SizePicker(props: SizeProps) {
  const current = () => fitSize(props.limits, props.size)
  const cur = () => parseSize(current())
  const pill = () => props.pill ?? placePill
  const sizes = () => props.limits.sizes ?? []
  const range = () => (props.onDiskChange ? diskRange(props.limits, current()) : undefined)
  const disk = () => fitDisk(props.limits, current(), props.diskGb)
  return (
    <>
      <Show
        when={sizes().length}
        fallback={
          <>
            <Menu
              label="CPUs up to"
              class={pill()}
              items={props.limits.cpus.map((n) => ({
                label: cpuLabel(n),
                checked: n === cur().cpu,
                onSelect: () => props.onChange(`${n}x${cur().memory_gb}`),
              }))}
            >
              <span class="num">{cpuLabel(cur().cpu)}</span>
              <ChevronDown size={13} class="text-faint" />
            </Menu>
            <Menu
              label="Memory up to"
              class={pill()}
              items={props.limits.memory_gb.map((n) => ({
                label: `${n} GB`,
                checked: n === cur().memory_gb,
                onSelect: () => props.onChange(`${cur().cpu}x${n}`),
              }))}
            >
              <span class="num">{cur().memory_gb} GB</span>
              <ChevronDown size={13} class="text-faint" />
            </Menu>
          </>
        }
      >
        <Menu
          label="Size"
          class={pill()}
          items={sizes().map((size) => ({
            label: sizeLabel(size) ?? size,
            checked: size === current(),
            onSelect: () => props.onChange(size),
          }))}
        >
          <span class="num">{sizeLabel(current()) ?? current()}</span>
          <ChevronDown size={13} class="text-faint" />
        </Menu>
      </Show>
      <Show when={range()}>
        {(r) => (
          <span class={pill()}>
            <span>Disk</span>
            <input
              data-ui="input"
              type="number"
              aria-label="Disk in GB"
              class="num w-12 bg-transparent text-right outline-none"
              min={r().min_gb}
              max={r().max_gb}
              step={1}
              value={disk()}
              title={`${r().min_gb} to ${r().max_gb} GB`}
              onInput={(e) => {
                const n = e.currentTarget.valueAsNumber
                if (Number.isInteger(n) && n >= r().min_gb && n <= r().max_gb) props.onDiskChange?.(n)
              }}
              onBlur={(e) => {
                const n = e.currentTarget.valueAsNumber
                const fitted = fitDisk(props.limits, current(), Number.isFinite(n) ? n : undefined)
                if (fitted === undefined || n === disk()) return
                e.currentTarget.value = String(fitted)
                if (fitted !== props.diskGb) props.onDiskChange?.(fitted)
              }}
            />
            <span>GB</span>
          </span>
        )}
      </Show>
    </>
  )
}
