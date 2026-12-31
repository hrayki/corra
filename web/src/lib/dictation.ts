import { createEffect, createRoot, createSignal, on } from 'solid-js'
import type { Dictated } from '../proto/Dictated'
import { errorText } from './action'
import { discarded, setDiscarded, setTalk, talk, type Page, type Phase, type Place, type Talk } from './talk'
import { askForMic, micMissing, openMic } from './mic'
import { base64, continued, joined, Spoken } from './spoken'
import { hubConnected, setState, state } from './state'
import { pushToast } from './toast'
import { call } from './transport'

const TOO_LONG_TO_WAIT = 60_000
const TOO_LONG_TO_WRITE = 45_000
const TOO_SILENT = 8_000
const FAINTEST = 1e-5
const TIME_TO_UNDO = 10_000
const MOST_TRIES = 3
const TRY_AGAIN = 400

function begin(page: Page, place: Place, context: AudioContext): Talk {
  const [phase, setPhase] = createSignal<Phase>('opening')
  const [seconds, setSeconds] = createSignal(0)
  const [trouble, setTrouble] = createSignal('')
  let end!: (whole: boolean) => void
  const ended = new Promise<boolean>((resolve) => (end = resolve))
  return {
    id: crypto.randomUUID(),
    page,
    place,
    phase,
    setPhase,
    seconds,
    setSeconds,
    trouble,
    setTrouble,
    spoken: new Spoken(),
    context,
    ended,
    end,
    text: '',
    wrote: page.before + page.after,
    caret: page.before.length,
    level: 0,
    landed: -Infinity,
    hearing: false,
    wordless: false,
    sounded: performance.now(),
    moved: performance.now(),
    turn: 0,
    tries: 0,
  }
}

function close(t: Talk, whole: boolean) {
  if (talk() === t) setTalk(null)
  t.mic?.stop()
  void t.screen?.release().catch((e) => console.warn("couldn't let the screen sleep again", e))
  void t.context.close().catch((e) => console.warn("couldn't close the sound", e))
  t.end(whole)
}

function fail(t: Talk, why: string) {
  if (talk() !== t) return
  close(t, false)
  t.page.fail(why)
}

function put(t: Talk, whole: string, dictated: boolean) {
  t.wrote = whole
  t.page.write(whole, dictated)
}

function keepWhatCameBack(t: Talk) {
  const now = t.page.read()
  if (now === t.wrote) return
  const wrote = t.wrote.trimEnd()
  const at = wrote ? now.indexOf(wrote) : -1
  if (at < 0) {
    t.page.before = `${now}\n\n`
    t.page.after = ''
  } else {
    t.page.before = now.slice(0, at) + t.page.before
    t.page.after += now.slice(at + wrote.length)
  }
}

function write(t: Talk) {
  const said = t.spoken.text()
  if (said === t.text) return
  keepWhatCameBack(t)
  const { before, after } = t.page
  if (said.length > t.text.length) t.landed = performance.now()
  const upto = joined(before, continued(before, said))
  t.text = said
  t.caret = upto.length
  put(t, said ? joined(upto, after) : before + after, !!said)
}

function pump(t: Talk) {
  if (!hubConnected()) return
  for (let p = t.spoken.next(); p; p = t.spoken.next()) {
    const turn = t.turn
    call({ op: 'dictate', dictation: t.id, ...t.place, from: p.from, pcm: base64(p.pcm), ...(p.last ? { last: true } : {}) }).then(
      () => {
        t.tries = 0
      },
      (e) => {
        if (talk() !== t || t.turn !== turn) return
        t.turn++
        t.spoken.again()
        if (!hubConnected()) return
        if (++t.tries > MOST_TRIES) fail(t, errorText(e))
        else setTimeout(() => talk() === t && pump(t), TRY_AGAIN)
      },
    )
  }
}

export function receive(d: Dictated) {
  const t = talk()
  if (!t || t.id !== d.dictation) return
  t.spoken.take(d)
  t.hearing = !!d.hearing
  t.wordless = !!d.wordless
  t.moved = performance.now()
  write(t)
  if (d.error) fail(t, `The rest wasn't written down: ${d.error}`)
  else if (d.done) {
    close(t, true)
    if (!t.text && t.spoken.seconds > 1) t.page.fail('No words were heard. Is the right microphone on, and not muted?')
  }
}

function modelReady(t: Talk): Promise<void> {
  return new Promise((resolve, reject) =>
    createRoot((dispose) =>
      createEffect(() => {
        const { ready, error } = state.speech ?? {}
        if (talk() === t && !ready && !error) return
        dispose()
        if (talk() === t && error) reject(new Error(`The speech model didn't arrive: ${error}`))
        else resolve()
      }),
    ),
  )
}

function troubleOf(t: Talk) {
  if (t.phase() !== 'listening') return ''
  if (t.mic?.muted() || performance.now() - t.sounded > TOO_SILENT) return 'No sound from the microphone. Is it muted?'
  return t.wordless ? 'Corra hears sound but no words. If you are talking, press Done and start again.' : ''
}

function watchSound(t: Talk) {
  t.sounded = performance.now()
  const watch = setInterval(() => {
    if (talk() !== t) return clearInterval(watch)
    if (t.context.state !== 'running') void t.context.resume().catch((e) => console.warn("couldn't wake the sound", e))
    t.setTrouble(troubleOf(t))
  }, 500)
}

async function micStopped(t: Talk) {
  if (talk() !== t || t.phase() !== 'listening') return
  await finish()
  t.page.fail('The microphone stopped, so dictation ended here.')
}

async function keepScreenOn(t: Talk) {
  try {
    t.screen = await navigator.wakeLock?.request('screen')
    if (talk() !== t) void t.screen?.release()
  } catch {
    t.screen = undefined
  }
}

export async function start(page: Page, place: Place, context?: AudioContext) {
  if (talk()) return void context?.close()
  const missing = micMissing()
  page.fail(missing)
  if (missing || !context) return void context?.close()
  const t = begin(page, place, context)
  setTalk(t)
  setDiscarded(null)
  const asked = performance.now()
  try {
    const prepared = call({ op: 'prepare_dictation', ...place }).then((speech) => setState('speech', speech))
    if (state.speech?.ready) prepared.catch((e) => console.warn("couldn't prepare the dictation", e))
    else {
      await Promise.all([askForMic(), prepared])
      if (talk() !== t) return
      if (!state.speech?.ready) t.setPhase('getting')
      await modelReady(t)
      if (talk() !== t) return
      if (document.hidden || performance.now() - asked > TOO_LONG_TO_WAIT) {
        close(t, true)
        pushToast('Dictation is ready. Tap the microphone and speak.', 'info')
        return
      }
    }
    const mic = await openMic(
      t.context,
      (pcm, loud) => {
        t.spoken.hear(pcm)
        if (loud > FAINTEST) t.sounded = performance.now()
        t.level = Math.max(0, Math.min(1, (20 * Math.log10(loud + 1e-6) + 50) / 34))
        t.setSeconds(Math.floor(t.spoken.seconds))
        pump(t)
      },
      () => void micStopped(t),
    )
    if (talk() !== t) return mic.stop()
    t.mic = mic
    t.setPhase('listening')
    watchSound(t)
    void keepScreenOn(t)
  } catch (e) {
    fail(t, errorText(e))
  }
}

export function finish(): Promise<boolean> {
  const t = talk()
  if (!t) return Promise.resolve(true)
  if (t.phase() === 'finishing') return t.ended
  if (t.phase() !== 'listening') {
    close(t, true)
    return t.ended
  }
  t.mic?.stop()
  t.level = 0
  t.spoken.finish()
  t.setPhase('finishing')
  t.moved = performance.now()
  pump(t)
  const watch = setInterval(() => {
    if (talk() !== t) return clearInterval(watch)
    if (!hubConnected()) t.moved = performance.now()
    if (performance.now() - t.moved > TOO_LONG_TO_WRITE) fail(t, "The last words weren't written down: the hub took too long.")
  }, 1000)
  return t.ended
}

export function cancel() {
  const t = talk()
  if (!t) return
  close(t, false)
  if (t.phase() === 'listening' || t.phase() === 'finishing')
    call({ op: 'cancel_dictation', dictation: t.id }).catch((e) => console.warn("couldn't tell the hub to stop listening", e))
  if (!t.text) return
  keepWhatCameBack(t)
  const { before, after } = t.page
  const said = joined(joined(before, continued(before, t.text)), after)
  t.page.write(before + after, false)
  const gone = {
    key: t.page.key,
    undo: () => {
      setDiscarded(null)
      t.page.write(said, true)
    },
  }
  setDiscarded(gone)
  setTimeout(() => discarded() === gone && setDiscarded(null), TIME_TO_UNDO)
}

createRoot(() =>
  createEffect(
    on(hubConnected, (up) => {
      const t = talk()
      if (!t || (t.phase() !== 'listening' && t.phase() !== 'finishing')) return
      t.turn++
      t.spoken.again()
      if (up) pump(t)
    }),
  ),
)

if (typeof document !== 'undefined')
  document.addEventListener('visibilitychange', () => {
    const phone = matchMedia('(pointer: coarse)').matches
    if (document.hidden && phone && talk()?.phase() === 'listening') void finish()
  })
