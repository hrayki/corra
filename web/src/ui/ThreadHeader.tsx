import { Show } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import Ellipsis from 'lucide-solid/icons/ellipsis'
import GitBranch from 'lucide-solid/icons/git-branch'
import GitPullRequest from 'lucide-solid/icons/git-pull-request'
import { clock } from '../lib/format'
import { poppedOut, sidebarCollapsed } from '../lib/layout'
import { machineLook, threadPlace } from '../lib/machines'
import { panel, windowWidth } from '../lib/panel'
import { paired } from '../lib/catalog'
import { href } from '../lib/route'
import { liveStatus, state } from '../lib/state'
import { statusTone, toneText } from '../lib/status'
import { checkDot, type ThreadFacts } from '../lib/threadFacts'
import { Changed, PanelToggle, PopOut } from './PanelToggle'
import { ThreadUsage } from './ThreadUsage'
import { ProviderIcon } from './icons'
import { Menu, type MenuItem } from './menus'
import { StatusMark } from './status'

export function ThreadHeader(props: { facts: ThreadFacts; menu: MenuItem[] }) {
  const f = () => props.facts
  const thread = () => f().thread()!
  const project = () => state.projects[thread().project]
  const hidden = () => windowWidth() >= 768 && (poppedOut() || sidebarCollapsed())
  return (
    <header data-ui="header" class="flex h-[52px] shrink-0 items-center gap-2 border-b px-3 sm:pl-5">
      <a
        href={href({ kind: 'home' })}
        aria-label="Back to threads"
        class="-ml-1 flex size-8 items-center justify-center rounded-lg text-mute hover:bg-ink/5 md:hidden"
      >
        <ArrowLeft size={18} />
      </a>
      <div class="min-w-0 flex-1">
        <div class="flex items-center gap-2">
          <StatusMark status={liveStatus(thread())} />
          <h1 class="truncate text-[14px] font-semibold">{thread().title}</h1>
        </div>
        <div class="flex items-center gap-1.5 overflow-hidden pl-[22px] text-[12px] whitespace-nowrap text-mute [&>*]:shrink-0">
          <span class="min-w-0 shrink! truncate" title={thread().cwd}>
            {threadPlace(thread())}
          </span>
          <Show when={!f().awake()}>
            <Show
              when={f().machine()}
              fallback={
                <>
                  <span class="text-faint">·</span>
                  <span class="inline-flex items-center gap-1">
                    <ProviderIcon provider={project()?.provider ?? ''} mono size={12} />
                    No machine yet
                  </span>
                </>
              }
            >
              {(m) => (
                <>
                  <span class="text-faint">·</span>
                  <span
                    class={`inline-flex items-center gap-1 ${toneText[machineLook(m()).tone]}`}
                    title={
                      f().removed()
                        ? `${m().name} was removed from Corra`
                        : m().ephemeral && m().expires_at
                          ? `${m().name} · temporary machine until ${clock(m().expires_at!)}`
                          : m().name
                    }
                  >
                    <ProviderIcon provider={m().provider} mono size={12} />
                    {paired(m().provider) ? m().name : machineLook(m()).word}
                    <Show when={m().ephemeral}>
                      <span class="rounded-sm bg-ink/[0.07] px-1 text-[10.5px] font-medium text-mute">temp</span>
                    </Show>
                    <Show when={f().removed()}>
                      <span class="rounded-sm bg-ink/[0.07] px-1 text-[10.5px] font-medium text-mute">
                        {machineLook(m()).word.toLowerCase()}
                      </span>
                    </Show>
                  </span>
                </>
              )}
            </Show>
          </Show>
          <Show when={f().branch()}>
            {(b) => (
              <>
                <span class="text-faint max-lg:hidden">·</span>
                <span
                  class="inline-flex max-w-36 items-center gap-1 truncate font-mono text-[11.5px] text-ink/75 max-lg:hidden"
                  title={`Branch ${b()}`}
                >
                  <GitBranch size={11} class="shrink-0 text-faint" />
                  <span class="truncate">{b()}</span>
                </span>
              </>
            )}
          </Show>
          <Show when={f().pr()}>
            {(p) => (
              <a
                href={p().url}
                target="_blank"
                rel="noopener noreferrer"
                title={p().title}
                class="inline-flex shrink-0 items-center gap-1 rounded-md border border-line bg-raised px-1.5 py-px font-mono text-[11px] hover:border-faint max-md:hidden"
              >
                <GitPullRequest size={11} class="text-mute" />
                <span>#{p().number}</span>
                <span class={`size-1.5 rounded-full ${checkDot[p().tone]}`} />
              </a>
            )}
          </Show>
          <Show when={f().word()}>
            <span class="text-faint">·</span>
            <span class={statusTone[liveStatus(thread())]}>{f().word()}</span>
          </Show>
          <Show when={f().context()}>
            <span class="text-faint max-sm:hidden">·</span>
            <span class="num max-sm:hidden" title={f().context()!.hint}>
              {f().context()!.used} tokens
            </span>
          </Show>
          <ThreadUsage
            thread={thread().id}
            class="num -mx-1 shrink-0 rounded-sm px-1 hover:bg-ink/5 hover:text-ink"
            before={<span class="text-faint">·</span>}
          >
            {(cost) => cost()}
          </ThreadUsage>
        </div>
      </div>
      <PopOut thread={thread().id} />
      <Show when={hidden()}>
        <Menu
          label="Thread actions"
          align="end"
          items={props.menu}
          class="inline-flex size-8 items-center justify-center rounded-lg text-mute hover:bg-ink/5 hover:text-ink"
        >
          <Ellipsis size={16} />
        </Menu>
      </Show>
      <Show when={!panel()}>
        <PanelToggle>
          <Changed facts={f()} />
        </PanelToggle>
      </Show>
    </header>
  )
}
