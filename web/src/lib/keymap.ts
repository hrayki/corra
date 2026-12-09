import { createEffect, onCleanup } from 'solid-js'

export const MAC = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform)

type Chord = { key: string; mod: boolean; ctrl: boolean; shift: boolean; alt: boolean }

function parse(chord: string): Chord {
  const parts = chord.toLowerCase().split('+')
  return {
    key: parts.at(-1) ?? '',
    mod: parts.includes('mod'),
    ctrl: parts.includes('ctrl'),
    shift: parts.includes('shift'),
    alt: parts.includes('alt'),
  }
}

export function pressed(e: KeyboardEvent, chord: string): boolean {
  const c = parse(chord)
  const ctrl = c.ctrl || (c.mod && !MAC)
  const meta = c.mod && MAC
  return e.key.toLowerCase() === c.key && e.ctrlKey === ctrl && e.metaKey === meta && e.shiftKey === c.shift && e.altKey === c.alt
}

const NAMES: Record<string, string> = { enter: 'Enter', escape: 'Esc', ' ': 'Space' }

export function keyLabel(chord: string): string {
  const c = parse(chord)
  const key = NAMES[c.key] ?? c.key.toUpperCase()
  if (MAC) return `${c.ctrl ? '⌃' : ''}${c.alt ? '⌥' : ''}${c.shift ? '⇧' : ''}${c.mod ? '⌘' : ''}${key}`
  return [c.ctrl || c.mod ? 'Ctrl' : '', c.alt ? 'Alt' : '', c.shift ? 'Shift' : '', key].filter(Boolean).join('+')
}

export type Layer = 'global' | 'dialog' | 'menu' | 'approval' | 'composer'

const MODAL: Layer[] = ['dialog', 'menu']
const ORDER: Layer[] = ['dialog', 'menu', 'approval', 'composer']

type Binding = { handle: (e: KeyboardEvent) => boolean | void; yields: boolean }

const layers: Record<Layer, Binding[]> = { global: [], dialog: [], menu: [], approval: [], composer: [] }
const watchers = new Set<(e: KeyboardEvent) => void>()

export function bind(layer: Layer, handle: (e: KeyboardEvent) => boolean | void, opts: { yields?: boolean } = {}): () => void {
  const b: Binding = { handle, yields: opts.yields ?? layer !== 'global' }
  layers[layer].push(b)
  return () => {
    const i = layers[layer].indexOf(b)
    if (i >= 0) layers[layer].splice(i, 1)
  }
}

export function useKeys(layer: Layer, handle: (e: KeyboardEvent) => boolean | void, opts: { yields?: boolean; when?: () => unknown } = {}) {
  const when = opts.when
  if (!when) return onCleanup(bind(layer, handle, opts))
  createEffect(() => {
    if (when()) onCleanup(bind(layer, handle, opts))
  })
}

export function escapeCloses(when: () => unknown, close: () => void, layer: Layer = 'menu') {
  useKeys(
    layer,
    (e) => {
      if (e.key !== 'Escape') return false
      close()
      return true
    },
    { when },
  )
}

export function watchKeys(f: (e: KeyboardEvent) => void): () => void {
  watchers.add(f)
  return () => watchers.delete(f)
}

function run(list: Binding[], e: KeyboardEvent): boolean {
  for (let i = list.length - 1; i >= 0; i--) {
    const b = list[i]
    if (b.yields && e.defaultPrevented) continue
    if (b.handle(e)) {
      e.preventDefault()
      e.stopPropagation()
      return true
    }
  }
  return false
}

export function dispatch(e: KeyboardEvent) {
  if (e.isComposing) return
  if (run(layers.global, e)) return
  for (const layer of ORDER) {
    if (run(layers[layer], e)) return
    if (MODAL.includes(layer) && layers[layer].length) return
  }
}

if (typeof window !== 'undefined') {
  window.addEventListener('keydown', (e) => watchers.forEach((f) => f(e)), true)
  window.addEventListener('keydown', dispatch)
}
