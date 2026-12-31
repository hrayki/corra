import { createSignal, type Accessor } from 'solid-js'
import type { Mic } from './mic'
import type { Spoken } from './spoken'
import { hubConnected, state } from './state'

export type Phase = 'opening' | 'getting' | 'listening' | 'finishing'
export type Place = { thread?: string; project?: string }
export type Page = {
  key: string
  before: string
  after: string
  read: () => string
  write: (text: string, dictated: boolean) => void
  fail: (why: string) => void
}

export type Talk = {
  readonly id: string
  readonly page: Page
  readonly place: Place
  readonly phase: Accessor<Phase>
  readonly setPhase: (p: Phase) => void
  readonly seconds: Accessor<number>
  readonly setSeconds: (n: number) => void
  readonly trouble: Accessor<string>
  readonly setTrouble: (why: string) => void
  readonly spoken: Spoken
  readonly context: AudioContext
  readonly ended: Promise<boolean>
  readonly end: (whole: boolean) => void
  mic?: Mic
  screen?: WakeLockSentinel
  text: string
  wrote: string
  caret: number
  level: number
  landed: number
  hearing: boolean
  wordless: boolean
  sounded: number
  moved: number
  turn: number
  tries: number
}

const [talk, setTalk] = createSignal<Talk | null>(null)
export { talk, setTalk }

export type Discarded = { key: string; undo: () => void }
const [discarded, setDiscarded] = createSignal<Discarded | null>(null)
export { discarded, setDiscarded }

export const dictating = (key: string) => (talk()?.page.key === key ? talk() : null)

export const canDictate = () => hubConnected() && !!state.speech && !state.speech.cannot

const SAYS: Record<Phase, string> = {
  opening: 'Starting the microphone',
  getting: 'Getting the speech model, only this once',
  listening: 'Listening',
  finishing: 'Writing down the last words',
}

export const dictationSays = (t: Talk) => SAYS[t.phase()]
