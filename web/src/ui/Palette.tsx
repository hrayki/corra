import { lazy, onMount } from 'solid-js'
import { paletteOpen, setPaletteOpen, takePaletteQuery } from '../lib/dialogs'
import { closes } from '../lib/nav'
import { lazyPart } from '../lib/version'
import { givesFocusBack } from './focus'

export const CommandPalette = lazy(lazyPart(() => import('./CommandPalette').then((m) => ({ default: m.CommandPalette }))))

export function Palette() {
  let early!: HTMLInputElement
  givesFocusBack()
  closes(paletteOpen, () => setPaletteOpen(false), 'dialog')
  onMount(() => early.focus())
  const take = () => {
    early.hidden = true
    return early.value
  }
  return (
    <>
      <input ref={early} class="sr-only" autocomplete="off" value={takePaletteQuery()} />
      <CommandPalette initial={take} />
    </>
  )
}
