export function Meter(props: { full: number; class: string; tone?: string }) {
  return (
    <span class={`h-1 overflow-hidden rounded-full bg-ink/10 ${props.class}`}>
      <span
        class={`block h-full rounded-full ${props.tone ?? (props.full >= 0.8 ? 'bg-warn' : 'bg-mute')}`}
        style={{ width: `${Math.min(100, props.full * 100)}%` }}
      />
    </span>
  )
}
