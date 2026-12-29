import { createEffect } from 'solid-js'

export function LogBox(props: { text: string; top?: boolean; class?: string }) {
  let box!: HTMLPreElement
  createEffect(() => {
    box.textContent = props.text
    box.scrollTop = props.top ? 0 : box.scrollHeight
  })
  return (
    <pre
      ref={box}
      tabindex="0"
      class={`relative max-h-64 overflow-auto rounded-lg border border-line bg-raised px-3 py-2 font-mono text-[11.5px] leading-relaxed wrap-anywhere whitespace-pre-wrap text-mute ${props.class ?? ''}`}
    />
  )
}
