import { For, Show } from 'solid-js'
import { useAction } from '../../lib/action'
import { updateSettings } from '../../lib/hub'
import { setState, state } from '../../lib/state'
import type { SpeechModel } from '../../proto/SpeechModel'
import type { SpeechSize } from '../../proto/SpeechSize'
import { Btn, Pick } from '../controls'
import { Card, Problem, Section, Setting } from '../kit'
import { call } from '../../lib/transport'

const MODELS: Record<SpeechModel, { name: string; note: string }> = {
  nano: { name: 'Nano', note: 'Quick on any server.' },
  large: { name: 'Large', note: 'A little more accurate, and slower.' },
  qwen: { name: 'Qwen', note: 'Best with names: it knows the words you use. A little less accurate with the rest.' },
}

const LANGUAGES: [string, string][] = [
  ['ar', 'Arabic'],
  ['zh', 'Chinese'],
  ['nl', 'Dutch'],
  ['en', 'English'],
  ['fr', 'French'],
  ['de', 'German'],
  ['el', 'Greek'],
  ['it', 'Italian'],
  ['ja', 'Japanese'],
  ['ko', 'Korean'],
  ['pl', 'Polish'],
  ['pt', 'Portuguese'],
  ['es', 'Spanish'],
  ['vi', 'Vietnamese'],
]

const size = (bytes: number) => (bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.round(bytes / 1e6)} MB`)

export function Dictation() {
  const { run, busy, error, fail } = useAction()
  const speech = () => state.speech
  const chosen = () => state.settings?.speech_model ?? 'nano'
  const language = () => state.settings?.speech_language ?? null
  const spoken = () => LANGUAGES.find(([code]) => code === language())?.[1] ?? 'Automatic'
  const choose = async (model: SpeechModel, radio: HTMLInputElement) => {
    if (await run(() => updateSettings({ speech_model: model }))) return
    const kept = radio.closest('[role="radiogroup"]')?.querySelector<HTMLInputElement>(`input[value="${chosen()}"]`)
    if (kept) kept.checked = true
  }
  const progress = (model: SpeechModel) => {
    const got = speech()?.getting
    return got?.model === model ? `${Math.floor((got.got / got.size) * 100)}%` : ''
  }
  const note = (m: SpeechSize) => {
    if (!m.fits) return `${MODELS[m.model].note} ${size(m.size)}. This server has too little memory for it.`
    const gets = m.model === chosen() && speech()?.ready !== m.model && !speech()?.getting ? ' Downloads the first time you dictate.' : ''
    const meanwhile =
      speech()?.getting?.model === m.model && speech()?.ready ? ` ${MODELS[speech()!.ready!].name} is used until it's here.` : ''
    return `${MODELS[m.model].note} ${size(m.size)}.${gets}${meanwhile}`
  }
  const again = () => run(() => call({ op: 'prepare_dictation' }).then((s) => setState('speech', s)))
  return (
    <Show when={speech()}>
      {(s) => (
        <Section title="Dictation" note={s().cannot ? `Not available: ${s().cannot}.` : undefined}>
          <Show when={!s().cannot}>
            <Card>
              <div role="radiogroup" aria-label="Speech model" class="divide-y divide-line">
                <For each={s().models}>
                  {(m) => (
                    <label
                      class="flex min-h-12 items-center gap-3 px-4 py-2"
                      classList={{ 'cursor-pointer': m.fits, 'opacity-50': !m.fits }}
                    >
                      <input
                        data-ui="input"
                        type="radio"
                        name="speech-model"
                        value={m.model}
                        class="size-4 shrink-0 accent-[var(--accent)]"
                        checked={chosen() === m.model}
                        disabled={busy() || !m.fits}
                        onChange={(e) => void choose(m.model, e.currentTarget)}
                      />
                      <span class="min-w-0 flex-1">
                        <span class="block text-[13.5px] font-medium">{MODELS[m.model].name}</span>
                        <span class="block text-[12.5px] text-mute">{note(m)}</span>
                      </span>
                      <span class="num shrink-0 text-[12.5px] text-mute">{progress(m.model)}</span>
                    </label>
                  )}
                </For>
              </div>
              <Setting name="Language" note="Corra works out what you speak. Pick one if it guesses wrong.">
                <Pick
                  label="Language"
                  shown={spoken()}
                  choices={[{ label: 'Automatic', value: null }, ...LANGUAGES.map(([value, label]) => ({ label, value }))]}
                  save={(value: string | null) => updateSettings({ speech_language: value })}
                  onError={fail}
                />
              </Setting>
              <Show when={s().error}>
                <Setting name="The speech model didn't download" note={s().error}>
                  <Btn small disabled={busy()} onClick={() => void again()}>
                    Try again
                  </Btn>
                </Setting>
              </Show>
            </Card>
          </Show>
          <Problem text={error()} />
        </Section>
      )}
    </Show>
  )
}
