import { sendFile, uploadAll } from '../../src/lib/upload'
import { UploadCancelled } from '../../src/lib/uploaded'

const target = { to: '/upload/t', machine: 'm' }
const files = new Map<string, File>()
const item = (name: string) => {
  const file = files.get(name) ?? new File([name.repeat(1000)], `${name}.png`)
  files.set(name, file)
  return { name: file.name, blob: file, media_type: 'image/png' }
}

declare global {
  interface Window {
    sending: { attach(name: string): void; send(names: string[], cancel?: boolean): Promise<string[]> }
  }
}

window.sending = {
  attach: (name) => void sendFile(target, item(name), undefined),
  async send(names, cancel) {
    const stop = new AbortController()
    const sent = uploadAll(target, names.map(item), undefined, () => {}, stop.signal)
    if (cancel) stop.abort()
    return sent.then(
      (all) => all.map((f) => f.path),
      (e: unknown) => [e instanceof UploadCancelled ? 'cancelled' : String(e)],
    )
  },
}
