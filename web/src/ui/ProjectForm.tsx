import { Show, createSignal } from 'solid-js'
import ChevronDown from 'lucide-solid/icons/chevron-down'
import { state } from '../lib/state'
import { cpuLabel, diskRange, fitDisk, fitSize, makers, paired, parseSize } from '../lib/catalog'
import type { KindInfo } from '../proto/KindInfo'
import type { SizeLimits } from '../proto/SizeLimits'
import { Menu } from './menus'
import { ProviderIcon } from './icons'
import { Segmented } from './controls'

export type ProjectPlace = { key: string; label: string; provider: string }

export const MAIN_POLICY = [
  { value: false, label: 'Wait for you', hint: 'Pushing to the default branch or a tag, and merging, wait for your yes.' },
  { value: true, label: 'On its own', hint: 'It pushes to the default branch and tags, and merges, on its own.' },
]

export const formPill = 'inline-flex h-8 items-center gap-1.5 rounded-lg border border-line bg-raised px-2.5 text-[13px] hover:border-faint'
const placePill = `${formPill} max-md:h-10`

export function limitTip(provider?: string) {
  switch (provider) {
    case 'modal':
      return 'Starts small and grows on demand up to this. Billed per second for what it uses: about $0.14 per CPU-hour and $0.024 per GB-hour.'
    case 'agent37':
      return 'Made at this size and disk, and billed on them while awake; while stopped only its disk is billed. A bigger disk grows at its next wake; a smaller one applies to its next machine.'
    case 'daytona':
      return 'Boots with this CPU, memory and disk, and is billed while it runs. Its disk can only grow, at its next wake.'
    case 'sprites':
      return 'Runs at its fixed size with its 100 GB disk, billed only while awake; while paused only its disk storage is billed.'
    case 'e2b':
      return 'Runs at its template size, billed per second while it runs; pausing keeps its memory and disk.'
    default:
      return 'Made at this size, and billed at it while awake.'
  }
}

export function projectPlaces(): ProjectPlace[] {
  const out: ProjectPlace[] = makers().map((p) => ({ key: p.name, label: p.label, provider: p.name }))
  for (const m of Object.values(state.machines)) {
    if (paired(m.provider) && m.status !== 'destroyed') out.push({ key: `machine:${m.id}`, label: m.name, provider: m.provider })
  }
  return out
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
  const current = () => props.places.find((x) => x.key === props.selectedPlace)
  const currentLabel = () => current()?.label ?? props.fallbackLabel ?? ''
  return (
    <>
      <Show when={props.places.length}>
        <Menu
          label="Runs on"
          class={placePill}
          items={props.places.map((x) => ({
            label: x.label,
            icon: <ProviderIcon provider={x.provider} size={14} />,
            checked: x.key === props.selectedPlace,
            onSelect: () => props.onSelectPlace(x.key),
          }))}
        >
          <Show when={current()}>{(c) => <ProviderIcon provider={c().provider} size={14} class="text-mute" />}</Show>
          <span>{currentLabel()}</span>
          <ChevronDown size={13} class="text-faint" />
        </Menu>
      </Show>
      <Show when={props.kinds.length > 1}>
        <Menu
          label="Kind"
          class={placePill}
          items={props.kinds.map((k) => ({
            label: k.label,
            checked: k.name === props.selectedKind?.name,
            onSelect: () => props.onSelectKind(k.name),
          }))}
        >
          <span>{props.selectedKind?.label}</span>
          <ChevronDown size={13} class="text-faint" />
        </Menu>
      </Show>
    </>
  )
}

export function LimitPicker(props: {
  limits: SizeLimits
  size: string
  onChange: (size: string) => void
  pill?: string
  diskGb?: number
  onDiskChange?: (diskGb: number) => void
  provider?: string
}) {
  const tip = () => limitTip(props.provider)
  const [open, setOpen] = createSignal(false)
  const current = () => fitSize(props.limits, props.size)
  const cur = () => parseSize(current())
  const pill = () => props.pill ?? placePill
  const sizes = () => props.limits.sizes ?? []
  const range = () => (props.onDiskChange ? diskRange(props.limits, current()) : undefined)
  const disk = () => fitDisk(props.limits, current(), props.diskGb)
  const sizeLabel = (size: string) => {
    const s = parseSize(size)
    return `${cpuLabel(s.cpu)}, ${s.memory_gb} GB`
  }
  return (
    <>
      <span class="inline-flex flex-wrap items-center gap-1.5">
        <button
          data-ui="button"
          type="button"
          data-tip={tip()}
          aria-expanded={open()}
          class="-mx-1 inline-flex h-8 items-center rounded-md px-1 text-[13px] text-mute underline decoration-faint decoration-dotted underline-offset-4 hover:text-ink max-md:h-10"
          onClick={() => setOpen(!open())}
        >
          Limit:
        </button>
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
              label: sizeLabel(size),
              checked: size === current(),
              onSelect: () => props.onChange(size),
            }))}
          >
            <span class="num">{sizeLabel(current())}</span>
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
                  if (fitted !== undefined) {
                    e.currentTarget.value = String(fitted)
                    if (fitted !== props.diskGb) props.onDiskChange?.(fitted)
                  }
                }}
              />
              <span>GB</span>
            </span>
          )}
        </Show>
      </span>
      <Show when={open()}>
        <p class="basis-full text-[12.5px] text-mute">{tip()}</p>
      </Show>
    </>
  )
}

export function MainAndTagsPicker(props: { value: boolean; onChange: (allowMain: boolean) => void }) {
  return (
    <div>
      <Segmented label="Main and tags" value={props.value} options={MAIN_POLICY} onChange={props.onChange} />
      <p class="mt-1.5 text-[12.5px] text-mute">{MAIN_POLICY.find((m) => m.value === props.value)?.hint}</p>
    </div>
  )
}
