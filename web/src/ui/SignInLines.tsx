import { For, Show } from 'solid-js'
import { useAction } from '../lib/action'
import { mcpTrouble } from '../lib/mcp'
import { signInPage } from '../lib/mcpsignin'
import type { McpServerInfo } from '../proto/McpServerInfo'
import { FixServer } from './Mcp'

export function SignInLines(props: { servers: McpServerInfo[] }) {
  return (
    <div class="mt-3 divide-y divide-warn/20 rounded-xl bg-warn/10">
      <For each={props.servers}>{(s) => <SignInLine s={s} />}</For>
    </div>
  )
}

function SignInLine(props: { s: McpServerInfo }) {
  const act = useAction()
  const words = () => {
    if (signInPage(props.s)) return 'waits for you to finish signing in'
    return `${props.s.state.kind === 'sign_in' ? 'is ' : ''}${mcpTrouble(props.s)?.toLowerCase()}`
  }
  return (
    <div class="flex min-h-11 flex-wrap items-center gap-x-3 gap-y-1.5 px-3.5 py-2 text-[13px]">
      <span class="min-w-0 flex-1 wrap-anywhere">
        <span class="font-medium">{props.s.name}</span> <span class="text-mute">{words()}</span>
        <Show when={!signInPage(props.s) && props.s.sign_in_failed}>
          {(why) => <span class="block text-[12.5px] text-mute">The last sign-in didn’t work: {why()}</span>}
        </Show>
      </span>
      <FixServer s={props.s} act={act} />
      <Show when={act.error()}>
        <p role="alert" class="w-full text-[12.5px] text-bad">
          {act.error()}
        </p>
      </Show>
    </div>
  )
}
