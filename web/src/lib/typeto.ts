import { bind } from './keymap'

const PASSIVE = new Set(['BODY', 'BUTTON', 'A', 'SUMMARY'])

const passive = (el: HTMLElement) =>
  PASSIVE.has(el.tagName) || (el.tabIndex === -1 && !el.isContentEditable && !/^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName))

const pasting = (e: KeyboardEvent) =>
  ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === 'v') ||
  (e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey && e.key === 'Insert')

function composer(): HTMLTextAreaElement | null {
  for (const ta of document.querySelectorAll<HTMLTextAreaElement>('textarea[data-composer]'))
    if (!ta.disabled && ta.offsetParent !== null) return ta
  return null
}

bind('composer', (e) => {
  const paste = pasting(e)
  if (!paste && (e.ctrlKey || e.metaKey || e.altKey || e.key.length !== 1)) return false
  const at = document.activeElement as HTMLElement | null
  if (at && !passive(at)) return false
  if (e.key === ' ' && at && at.tagName !== 'BODY') return false
  if (document.querySelector('[role="menu"], [role="dialog"]')) return false
  const ta = composer()
  if (!ta) return false
  ta.focus()
  const caret = paste ? ta.selectionEnd : ta.value.length
  ta.setSelectionRange(caret, caret)
  return false
})
