import { For, Show, createEffect, createSignal, type JSX } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import { createKept } from '../../lib/kept'
import { call } from '../../lib/transport'
import { setState } from '../../lib/state'
import { errorText, useAction } from '../../lib/action'
import { goUp, replaceRoute, route } from '../../lib/nav'
import { href } from '../../lib/route'
import {
  MAX_BYTES,
  MAX_TOTAL_BYTES,
  checkSkillSize,
  checkTotalSize,
  editText,
  filesBytes,
  filePath,
  readSkills,
  sizeText,
  sortFiles,
  textFile,
  toSkillFile,
  viewFiles,
  type SkillFileView,
  type SkillUpload,
} from '../../lib/skills'
import { AddLabel, AddRow, Btn, InlineConfirm, addRowClass, inputClass, takesFocus } from '../controls'
import { Card, Line, Problem, Section } from '../kit'
import { Menu } from '../menus'
import { TextBox, moveUnsaved } from '../SetupFields'
import { counted, shared } from './shared'

const LIST = { kind: 'settings', page: 'agents' } as const

const skillHref = (skill: string, file?: string) => href({ ...LIST, skill, file })

const startSkill = (name: string) => `---\nname:${name ? ` ${name}` : ''}\ndescription:\n---\n`

const usedBytes = () => shared().skills.reduce((n, s) => n + s.bytes, 0)

export function Skills() {
  const { run, busy, error, fail, clear } = useAction()
  const [adding, setAdding] = createSignal(false)
  const [newName, setNewName] = createSignal('')
  const [newBody, setNewBody] = createSignal(startSkill(''))
  const [bodyEdited, setBodyEdited] = createSignal(false)
  let folder: HTMLInputElement | undefined
  const changeName = (value: string) => {
    setNewName(value)
    if (!bodyEdited()) setNewBody(startSkill(value))
  }
  const closeAdding = () => {
    setAdding(false)
    setNewName('')
    setNewBody(startSkill(''))
    setBodyEdited(false)
    clear()
  }
  const upload = async (files: FileList | null) => {
    if (!files?.length) return
    let skills: SkillUpload[]
    try {
      skills = await readSkills(Array.from(files))
    } catch (e) {
      fail(errorText(e))
      return
    }
    await run(async () => {
      const current = shared().skills
      let total = usedBytes()
      for (const s of skills) {
        const old = current.find((x) => x.name === s.name)?.bytes ?? 0
        total = total - old + filesBytes(s.files)
        checkTotalSize(total)
      }
      for (const s of skills) setState('settings', await call({ op: 'set_skill', name: s.name, files: s.files }))
    })
  }
  const create = async () => {
    const name = newName().trim()
    if (!name) return
    await run(async () => {
      if (shared().skills.some((s) => s.name === name)) throw new Error(`A skill named ${name} already exists.`)
      const file = textFile('SKILL.md', newBody())
      checkSkillSize(name, file.size)
      checkTotalSize(usedBytes() + file.size)
      setState('settings', await call({ op: 'set_skill', name, files: [toSkillFile(file)] }))
      closeAdding()
    })
  }
  return (
    <Section
      title="Skills"
      hint="Folders with a SKILL.md that agents load when a task needs them."
      note={
        shared().skills.length
          ? `${sizeText(usedBytes())} of ${sizeText(MAX_TOTAL_BYTES)} used, up to ${sizeText(MAX_BYTES)} each. A paired computer gets them only while it applies Corra's setup.`
          : undefined
      }
    >
      <Card>
        <For each={shared().skills}>
          {(s) => <Line name={s.name} mono detail={s.description} value={counted(s.files, 'file')} href={skillHref(s.name)} />}
        </For>
        <Show
          when={adding()}
          fallback={
            <Menu
              label="Add a skill"
              class={addRowClass}
              disabled={busy()}
              items={[
                { label: 'Write one here', onSelect: () => setAdding(true) },
                {
                  label: 'Choose a folder',
                  detail: 'Replaces a skill with the same name.',
                  onSelect: () => folder?.click(),
                },
              ]}
            >
              <AddLabel label={busy() ? 'Adding…' : 'Add a skill'} />
            </Menu>
          }
        >
          <div class="flex flex-col gap-2 bg-panel px-4 py-3">
            <input
              data-ui="input"
              class={`${inputClass} max-md:h-10`}
              aria-label="Skill name"
              placeholder="Name, like code-review"
              ref={takesFocus}
              spellcheck={false}
              value={newName()}
              onInput={(e) => changeName(e.currentTarget.value)}
            />
            <textarea
              data-ui="input"
              aria-label="SKILL.md"
              rows={8}
              spellcheck={false}
              class="block w-full resize-y rounded-lg border border-line bg-raised px-2.5 py-2 font-mono text-[12.5px] leading-relaxed placeholder:font-sans placeholder:text-faint focus:border-faint"
              placeholder="# What this skill does"
              value={newBody()}
              onInput={(e) => {
                setBodyEdited(true)
                setNewBody(e.currentTarget.value)
              }}
            />
            <div class="flex items-center gap-2">
              <Btn small kind="primary" class="max-md:h-10" disabled={!newName().trim() || busy()} onClick={() => void create()}>
                Add
              </Btn>
              <Btn small kind="ghost" class="max-md:h-10" onClick={closeAdding}>
                Cancel
              </Btn>
            </div>
          </div>
        </Show>
      </Card>
      <input
        data-ui="input"
        ref={(el) => {
          folder = el
          el.webkitdirectory = true
        }}
        type="file"
        multiple
        class="hidden"
        aria-label="Skill folder"
        onChange={(e) => {
          const input = e.currentTarget
          void upload(input.files).finally(() => (input.value = ''))
        }}
      />
      <Problem text={error()} />
    </Section>
  )
}

function Header(props: { back: string; to: string; title: string; about?: string; children?: JSX.Element }) {
  return (
    <header>
      <a
        href={props.to}
        data-nav="up"
        class="-ml-1 inline-flex items-center gap-1.5 rounded-lg px-1 py-1 text-[13px] text-mute hover:text-ink max-md:min-h-10"
      >
        <ArrowLeft size={14} />
        {props.back}
      </a>
      <div class="mt-1.5 flex flex-wrap items-start justify-between gap-x-4 gap-y-2">
        <h1 class="min-w-0 font-mono text-[18px] font-semibold tracking-tight [overflow-wrap:anywhere]">{props.title}</h1>
        <div class="flex items-center gap-1">{props.children}</div>
      </div>
      <Show when={props.about}>
        <p class="mt-1.5 max-w-prose text-[13px] text-mute">{props.about}</p>
      </Show>
    </header>
  )
}

export function SkillPage(props: { name: string }) {
  const { run, busy: acting, error } = useAction()
  const busy = () => acting() || detail.asking()
  const detail = createKept(
    'skill',
    () => ({ name: props.name }),
    (a) => call({ op: 'get_skill', name: a.name }),
  )
  const [files, setFiles] = createSignal<SkillFileView[] | null>(null)
  const [adding, setAdding] = createSignal(false)
  const [newPath, setNewPath] = createSignal('')
  createEffect(() => {
    const d = detail.value()
    if (d) setFiles(viewFiles(d.files))
  })
  const summary = () => shared().skills.find((s) => s.name === props.name)
  const selected = () => {
    const r = route()
    const path = r.kind === 'settings' ? r.file : undefined
    return path ? files()?.find((f) => f.path === path) : undefined
  }
  const write = async (next: SkillFileView[]) => {
    const unread = detail.error()
    if (unread) throw unread
    const total = next.reduce((n, f) => n + f.size, 0)
    checkSkillSize(props.name, total)
    checkTotalSize(usedBytes() - (summary()?.bytes ?? 0) + total)
    setState('settings', await call({ op: 'set_skill', name: props.name, files: next.map(toSkillFile) }))
    setFiles(sortFiles(next))
    void detail.ask()
  }
  const save = (path: string, text: string) => {
    const current = files()
    return current ? run(() => write(current.map((f) => (f.path === path ? editText(f, text) : f)))) : Promise.resolve(false)
  }
  const rename = (from: string, to: string) =>
    run(async () => {
      const current = files() ?? []
      const path = filePath(to, current, from)
      moveUnsaved(draftScope(props.name, from), draftScope(props.name, path))
      try {
        await write(current.map((f) => (f.path === from ? { ...f, path } : f)))
      } catch (e) {
        moveUnsaved(draftScope(props.name, path), draftScope(props.name, from))
        throw e
      }
      replaceRoute({ ...LIST, skill: props.name, file: path })
    })
  const removeFile = (path: string) =>
    run(async () => {
      await write((files() ?? []).filter((f) => f.path !== path))
      goUp({ ...LIST, skill: props.name })
    })
  const closeAdd = () => {
    setAdding(false)
    setNewPath('')
  }
  const addFile = () =>
    run(async () => {
      const current = files() ?? []
      const path = filePath(newPath(), current)
      await write([...current, textFile(path, '')])
      closeAdd()
    })
  const removeSkill = () =>
    run(async () => {
      setState('settings', await call({ op: 'delete_skill', name: props.name }))
      goUp(LIST)
    })
  return (
    <Show
      when={selected()}
      fallback={
        <div class="space-y-6">
          <Header back="Agents" to={href(LIST)} title={props.name} about={summary()?.description ?? undefined}>
            <InlineConfirm
              label="Remove skill"
              danger
              kind="danger-ghost"
              class="max-md:h-10"
              disabled={busy()}
              detail={`Deletes ${props.name} and its files. Agents will no longer load it.`}
              onConfirm={removeSkill}
            />
          </Header>
          <div>
            <Card>
              <Show
                when={files()}
                fallback={
                  <p class="px-4 py-3 text-[13px] text-mute">
                    {detail.error() ? `Couldn't load this skill. ${errorText(detail.error())}` : 'Loading…'}
                  </p>
                }
              >
                {(list) => (
                  <>
                    <For each={list()}>
                      {(f) => <Line name={f.path} mono value={sizeText(f.size)} href={skillHref(props.name, f.path)} />}
                    </For>
                    <Show when={adding()} fallback={<AddRow label="Add a file" disabled={busy()} onClick={() => setAdding(true)} />}>
                      <PathForm
                        path={newPath()}
                        action="Add"
                        busy={busy()}
                        onInput={setNewPath}
                        onSave={() => void addFile()}
                        onCancel={closeAdd}
                      />
                    </Show>
                  </>
                )}
              </Show>
            </Card>
            <Problem text={error()} />
          </div>
        </div>
      }
    >
      {(file) => (
        <FilePage
          skill={props.name}
          file={file()}
          busy={busy()}
          error={error()}
          onSave={(text) => save(file().path, text)}
          onRename={(to) => rename(file().path, to)}
          onRemove={() => removeFile(file().path)}
        />
      )}
    </Show>
  )
}

function PathForm(props: {
  path: string
  action: string
  busy: boolean
  onInput: (path: string) => void
  onSave: () => void
  onCancel: () => void
}) {
  const ready = () => !!props.path.trim() && !props.busy
  return (
    <div class="flex flex-wrap items-center gap-2 bg-panel px-4 py-3">
      <input
        data-ui="input"
        class={`${inputClass} min-w-48 flex-1 font-mono text-[12.5px] max-md:h-10`}
        aria-label="File path"
        placeholder="Path, like notes.md"
        ref={takesFocus}
        spellcheck={false}
        value={props.path}
        onInput={(e) => props.onInput(e.currentTarget.value)}
        onKeyDown={(e) => e.key === 'Enter' && ready() && props.onSave()}
      />
      <Btn small kind="primary" class="max-md:h-10" disabled={!ready()} onClick={props.onSave}>
        {props.action}
      </Btn>
      <Btn small kind="ghost" class="max-md:h-10" disabled={props.busy} onClick={props.onCancel}>
        Cancel
      </Btn>
    </div>
  )
}

const draftScope = (skill: string, path: string) => `skill:${skill}:${path}`

function FilePage(props: {
  skill: string
  file: SkillFileView
  busy: boolean
  error: string
  onSave: (text: string) => Promise<boolean>
  onRename: (to: string) => Promise<boolean>
  onRemove: () => Promise<boolean>
}) {
  const [renaming, setRenaming] = createSignal<string | null>(null)
  const rename = async () => {
    const to = renaming()
    if (to !== null && (await props.onRename(to))) setRenaming(null)
  }
  return (
    <div class="space-y-4">
      <Header back={props.skill} to={skillHref(props.skill)} title={props.file.path}>
        <Show when={props.file.path !== 'SKILL.md'}>
          <Btn small kind="ghost" class="max-md:h-10" disabled={props.busy} onClick={() => setRenaming(props.file.path)}>
            Rename
          </Btn>
          <InlineConfirm
            label="Remove file"
            danger
            kind="danger-ghost"
            class="max-md:h-10"
            disabled={props.busy}
            detail={`Removes ${props.file.path} from this skill. The skill keeps its other files.`}
            onConfirm={props.onRemove}
          />
        </Show>
      </Header>
      <Show when={renaming() !== null}>
        <Card>
          <PathForm
            path={renaming() ?? ''}
            action="Rename"
            busy={props.busy}
            onInput={setRenaming}
            onSave={() => void rename()}
            onCancel={() => setRenaming(null)}
          />
        </Card>
      </Show>
      <Show
        when={props.file.text !== null}
        fallback={<p class="text-[13px] text-mute">This is a binary file of {sizeText(props.file.size)}, so it can't be edited here.</p>}
      >
        <TextBox
          label={props.file.path}
          mono
          rows={Math.min(32, Math.max(12, (props.file.text ?? '').split('\n').length + 2))}
          scope={draftScope(props.skill, props.file.path)}
          value={props.file.text ?? ''}
          placeholder=""
          busy={props.busy}
          onSave={props.onSave}
        />
      </Show>
      <Problem text={props.error} />
    </div>
  )
}
