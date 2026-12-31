import worklet from './mic.worklet.js?url'

const TO_START = 8_000

export type Heard = (pcm: Int16Array, loud: number) => void
export type Mic = { muted: () => boolean; stop: () => void }

export class NoMic extends Error {}

export function micMissing(): string {
  if (!window.isSecureContext) return 'Your browser only allows the microphone over https. Open Corra at an https address to dictate.'
  if (!navigator.mediaDevices?.getUserMedia || typeof AudioWorkletNode === 'undefined') return "This browser can't record sound."
  return ''
}

function why(e: unknown): string {
  switch (e instanceof DOMException ? e.name : '') {
    case 'NotAllowedError':
    case 'SecurityError':
      return "Corra isn't allowed to use the microphone. Allow it in this site's settings, then try again."
    case 'NotFoundError':
    case 'OverconstrainedError':
      return 'There is no microphone on this device.'
    case 'NotReadableError':
    case 'AbortError':
      return "The microphone didn't start. Another app may be using it."
    default:
      return `The microphone didn't start: ${e instanceof Error ? e.message : String(e)}`
  }
}

const letGo = (stream: MediaStream) => stream.getTracks().forEach((t) => t.stop())

function started(context: AudioContext): Promise<void> {
  return new Promise((resolve, reject) => {
    const late = setTimeout(() => reject(new Error('this device has no working sound output, which the browser needs')), TO_START)
    context
      .resume()
      .then(resolve, reject)
      .finally(() => clearTimeout(late))
  })
}

async function listenTo(): Promise<MediaStream> {
  try {
    return await navigator.mediaDevices.getUserMedia({
      audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
    })
  } catch (e) {
    throw new NoMic(why(e))
  }
}

export const askForMic = async () => letGo(await listenTo())

export async function openMic(context: AudioContext, heard: Heard, lost: () => void): Promise<Mic> {
  const stream = await listenTo()
  try {
    await context.audioWorklet.addModule(worklet)
    await started(context)
    const from = context.createMediaStreamSource(stream)
    const node = new AudioWorkletNode(context, 'corra-mic', { numberOfOutputs: 0 })
    node.port.onmessage = (e: MessageEvent<{ pcm: Int16Array; loud: number }>) => heard(e.data.pcm, e.data.loud)
    from.connect(node)
    for (const t of stream.getAudioTracks()) t.addEventListener('ended', lost)
    return {
      muted: () => stream.getAudioTracks().some((t) => t.muted),
      stop: () => {
        node.port.onmessage = null
        from.disconnect()
        letGo(stream)
      },
    }
  } catch (e) {
    letGo(stream)
    throw new NoMic(why(e))
  }
}
