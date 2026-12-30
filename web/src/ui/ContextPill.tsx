import { Show, createSignal, lazy } from 'solid-js'
import { closes } from '../lib/nav'
import { endOf } from '../lib/popover'
import { threadFacts } from '../lib/threadFacts'
import { lazyPart } from '../lib/version'
import { Popup } from './Popup'
import { LazyPane } from './controls'

const ThreadCost = lazy(lazyPart(() => import('./ThreadUsage').then((m) => ({ default: m.ThreadCost }))))

const Bar = (props: { full: number; class: string }) => (
  <span class={`block overflow-hidden rounded-full bg-ink/15 ${props.class}`}>
    <span class="block h-full rounded-full bg-current" style={{ width: `${Math.max(4, Math.min(100, props.full * 100))}%` }} />
  </span>
)

export function ContextPill(props: { thread: string; class: string }) {
  const f = threadFacts(props.thread)
  const [open, setOpen] = createSignal(false)
  const [at, setAt] = createSignal(new DOMRect())
  let btn!: HTMLButtonElement
  closes(open, () => setOpen(false))
  return (
    <Show when={f.context()}>
      {(c) => (
        <>
          <button
            ref={btn}
            data-ui="button"
            type="button"
            aria-label={c().hint}
            title={c().hint}
            aria-haspopup="dialog"
            aria-expanded={open()}
            class={props.class}
            classList={{ 'text-warn': (c().full ?? 0) >= 0.8, 'bg-ink/5 text-ink': open() }}
            onPointerEnter={() => void ThreadCost.preload()}
            onClick={() => {
              setAt(btn.getBoundingClientRect())
              setOpen(!open())
            }}
          >
            {c().used}
            <Show when={c().full}>{(full) => <Bar full={full()} class="h-[5px] w-8 @max-md:hidden" />}</Show>
          </button>
          <Show when={open()}>
            <Popup label="Context and cost" style={endOf(at(), 340)} class="p-4" close={() => setOpen(false)}>
              <div class="num flex items-baseline justify-between">
                <span class="text-[15px] font-semibold">
                  {c().used}{' '}
                  <span class="text-[13px] font-normal text-mute">
                    {c().window ? `of ${c().window} tokens of context` : 'tokens of context'}
                  </span>
                </span>
                <Show when={c().full}>{(full) => <span class="text-mute">{Math.round(full() * 100)}%</span>}</Show>
              </div>
              <Show when={c().full}>
                {(full) => <Bar full={full()} class={`mt-2.5 h-1.5 w-full ${full() >= 0.8 ? 'text-warn' : 'text-ink/70'}`} />}
              </Show>
              <LazyPane what="this thread's cost">
                <ThreadCost thread={props.thread} />
              </LazyPane>
            </Popup>
          </Show>
        </>
      )}
    </Show>
  )
}
