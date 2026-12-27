import { Show, createEffect, lazy, on, onCleanup } from 'solid-js'
import Microphone from '~glyph/microphone'
import { finishDictation, readyToDictate, startDictation } from '../lib/dictating'
import { canDictate, dictating, type Page, type Place } from '../lib/talk'
import { state } from '../lib/state'
import { keyLabel } from '../lib/keymap'

export const DICTATE = 'mod+shift+d'

export const DictationStrip = lazy(() => import('./DictationStrip'))

function prepare() {
  readyToDictate()
  void DictationStrip.preload()
}

export function MicButton(props: { onClick: () => void }) {
  return (
    <Show when={state.speech && !state.speech.cannot}>
      <button
        data-ui="button"
        type="button"
        disabled={!canDictate()}
        aria-label="Dictate"
        title={`Dictate (${keyLabel(DICTATE)})`}
        class="flex size-8 shrink-0 items-center justify-center rounded-lg text-mute hover:bg-ink/5 hover:text-ink disabled:pointer-events-none disabled:opacity-40 max-md:size-9"
        onPointerEnter={prepare}
        onFocus={prepare}
        onClick={() => props.onClick()}
      >
        <Microphone size={17} />
      </button>
    </Show>
  )
}

export function useDictation(of: { key: () => string; page: () => Page; place: () => Place; settled: (caret: number) => void }) {
  const talk = () => dictating(of.key())
  const finish = async () => {
    const t = talk()
    if (!t) return true
    const whole = await finishDictation()
    if (whole && of.key() === t.page.key) of.settled(t.caret)
    return whole
  }
  createEffect(
    on(of.key, (now, before) => {
      if (before !== undefined && before !== now && dictating(before)) void finishDictation()
    }),
  )
  onCleanup(() => talk() && void finishDictation())
  const toggle = () => {
    if (talk()) void finish()
    else if (canDictate()) void startDictation(of.page(), of.place())
    else return false
    return true
  }
  return { talk, finish, toggle }
}
