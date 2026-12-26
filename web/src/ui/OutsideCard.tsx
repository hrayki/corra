import { Show } from 'solid-js'
import { areNotIn, bringThreads, bringWords, leaveThreads, progress, threadCount, toOffer } from '../lib/outside'
import { isAwake } from '../lib/machines'
import { hubConnected } from '../lib/state'
import { Btn } from './controls'
import type { Machine } from '../proto/Machine'

export function OutsideCard() {
  return (
    <Show when={hubConnected() && toOffer()}>
      {(m) => (
        <section class="shrink-0 border-t border-sidebar-border px-4 py-3" aria-label="Threads on your computer">
          <Show when={m().outside?.bringing} fallback={<Offer m={m()} />}>
            {(b) => (
              <>
                <p class="flex items-baseline gap-2 text-[13px] text-sidebar-text">
                  <span class="min-w-0 flex-1 truncate">Bringing in threads</span>
                  <span class="num shrink-0 text-[12px] text-sidebar-mute">{isAwake(m()) ? progress(m()) : 'Waiting'}</span>
                </p>
                <div
                  class="mt-2 h-1 overflow-hidden rounded-full bg-ink/[0.08]"
                  role="progressbar"
                  aria-label={`Bringing in threads from ${m().name}`}
                  aria-valuemin={0}
                  aria-valuemax={b().total}
                  aria-valuenow={b().done}
                >
                  <div
                    class="h-full origin-left rounded-full bg-accent transition-transform duration-300"
                    style={{ transform: `scaleX(${b().total ? b().done / b().total : 1})` }}
                  />
                </div>
              </>
            )}
          </Show>
        </section>
      )}
    </Show>
  )
}

function Offer(props: { m: Machine }) {
  const count = () => props.m.outside?.count ?? 0
  return (
    <>
      <p class="text-[13px] font-medium text-sidebar-text">
        {threadCount(count())} on {props.m.name} {areNotIn(count())}
      </p>
      <p class="mt-0.5 text-[12.5px] text-sidebar-mute">
        {bringWords(count())} to read and continue {count() === 1 ? 'it' : 'them'} here.
      </p>
      <div class="mt-2 flex gap-1.5">
        <Btn small kind="primary" class="max-md:h-10" onClick={() => bringThreads(props.m)}>
          {bringWords(count())}
        </Btn>
        <Btn small kind="ghost" class="max-md:h-10" onClick={() => leaveThreads(props.m)}>
          Not now
        </Btn>
      </div>
    </>
  )
}
