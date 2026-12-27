import { pushToast } from './toast'

export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text)
    return true
  } catch {
    pushToast("Couldn't copy it. Select the text and copy it by hand.")
    return false
  }
}
