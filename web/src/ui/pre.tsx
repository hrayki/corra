import { copies } from './rightclick'

export function Pre(props: { text: string; copy?: string; error?: boolean }) {
  const text = () => (props.text.length > 30000 ? props.text.slice(0, 30000) + '\n…' : props.text)
  return (
    <pre
      data-ui="code-block"
      ref={(el) => copies(el, 'Copy', () => props.copy ?? props.text)}
      class="max-h-72 overflow-auto rounded-lg border border-line px-3 py-2 font-mono text-[12px] leading-[1.5] whitespace-pre-wrap"
      classList={{ 'text-bad': props.error }}
    >
      {text()}
    </pre>
  )
}
