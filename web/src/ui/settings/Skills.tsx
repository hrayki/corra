import { For, Show, createEffect, createResource, createSignal } from 'solid-js'
import ArrowLeft from 'lucide-solid/icons/arrow-left'
import FolderUp from 'lucide-solid/icons/folder-up'
import Sparkles from 'lucide-solid/icons/sparkles'
import { call } from '../../lib/transport'
import { setState, state } from '../../lib/state'
import { errorText, useAction } from '../../lib/action'
import { replaceRoute, route } from '../../lib/nav'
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
import type { HarnessInfo } from '../../proto/HarnessInfo'
import type { Reach } from '../../proto/Reach'
import type { SharedAgentSettings } from '../../proto/SharedAgentSettings'
import type { SharedReach } from '../../proto/SharedReach'
import { AddRow, Btn, InlineConfirm, inputClass } from '../controls'
import { Card, IconBox, Problem, Row, Section } from '../kit'
import { TextBox } from '../SetupFields'

const NONE: SharedAgentSettings = {
  rules: '',
  skills: [],
  git_name: '',
  git_email: '',
  memory: false,
  attribution: false,
  telemetry: false,
}

function shared(): SharedAgentSettings {
  return state.settings?.agents ?? NONE
}

function names(list: string[]): string {
  return list.length < 2 ? (list[0] ?? '') : `${list.slice(0, -1).join(', ')} and ${list[list.length - 1]}`
}

function reaching(key: keyof SharedReach, reach: Reach): { text: string; one: boolean } | undefined {
  const found = state.harnesses.filter((h: HarnessInfo) => h.shared[key] === reach).map((h) => h.name)
  return found.length ? { text: names(found), one: found.length === 1 } : undefined
}

function settingsRoute() {
  const r = route()
  return r.kind === 'settings' ? r : undefined
}

function startSkill(name: string): string {
  return `---\nname:${name ? ` ${name}` : ''}\ndescription:\n---\n`
}

export function Skills() {
  const { run, busy, error, fail, clear } = useAction()
  const [adding, setAdding] = createSignal(false)
  const [newName, setNewName] = createSignal('')
  const [newBody, setNewBody] = createSignal(startSkill(''))
  const [bodyEdited, setBodyEdited] = createSignal(false)
  const opened = () => settingsRoute()?.skill
  const active = () => settingsRoute()?.file
  const open = (name: string) => replaceRoute({ kind: 'settings', page: 'agents', skill: name })
  const back = () => replaceRoute({ kind: 'settings', page: 'agents' })
  const openFile = (name: string, file?: string) =>
    replaceRoute({ kind: 'settings', page: 'agents', skill: name, ...(file ? { file } : {}) })
  const used = () => shared().skills.reduce((n, s) => n + s.bytes, 0)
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
      let total = used()
      for (const s of skills) {
        const old = current.find((x) => x.name === s.name)?.bytes ?? 0
        total = total - old + filesBytes(s.files)
        checkTotalSize(total)
      }
      for (const s of skills) {
        const next = await call({ op: 'set_skill', name: s.name, files: s.files })
        setState('settings', next)
      }
    })
  }
  const create = async () => {
    const name = newName().trim()
    if (!name) return false
    const ok = await run(async () => {
      if (shared().skills.some((s) => s.name === name)) throw new Error(`A skill named ${name} already exists.`)
      const file = textFile('SKILL.md', newBody())
      checkSkillSize(name, file.size)
      checkTotalSize(used() + file.size)
      const next = await call({ op: 'set_skill', name, files: [toSkillFile(file)] })
      setState('settings', next)
      closeAdding()
    })
    return ok
  }
  const remove = (name: string) =>
    run(async () => {
      setState('settings', await call({ op: 'delete_skill', name }))
    })
  const note = () => {
    const files = reaching('skills', 'files')
    return files
      ? `${files.text} ${files.one ? 'reads' : 'read'} skills only from a folder in the home folder, so Corra links them there.`
      : undefined
  }
  return (
    <Show
      when={opened()}
      keyed
      fallback={
        <Section
          title="Skills"
          hint={`Folders with a SKILL.md that agents load when a task needs them, up to ${sizeText(MAX_BYTES)} each and ${sizeText(MAX_TOTAL_BYTES)} together. ${sizeText(used())} used.`}
          note={note()}
        >
          <Card>
            <For each={shared().skills} fallback={<p class="px-4 py-3 text-[13px] text-mute">No skills yet.</p>}>
              {(s) => (
                <Row
                  icon={
                    <IconBox>
                      <Sparkles size={15} />
                    </IconBox>
                  }
                  title={<span class="truncate font-mono text-[13px]">{s.name}</span>}
                  detail={
                    <>
                      <Show when={s.description}>
                        <span class="block">{s.description}</span>
                      </Show>
                      <span class="block">
                        {s.files} {s.files === 1 ? 'file' : 'files'} · {sizeText(s.bytes)}
                      </span>
                    </>
                  }
                >
                  <Btn
                    small
                    kind="plain"
                    class="min-w-[4.5rem] max-md:h-10"
                    disabled={busy()}
                    title={`Open ${s.name}`}
                    onClick={() => open(s.name)}
                  >
                    Open
                  </Btn>
                  <InlineConfirm
                    label="Remove"
                    confirmLabel="Remove skill"
                    danger
                    kind="danger-ghost"
                    class="max-md:h-10"
                    disabled={busy()}
                    detail={`Deletes the skill ${s.name} and its files. Agents will no longer load it.`}
                    onConfirm={() => remove(s.name)}
                  />
                </Row>
              )}
            </For>
            <Show when={adding()} fallback={<AddRow label="New skill" disabled={busy()} onClick={() => setAdding(true)} />}>
              <div class="flex flex-col gap-2 bg-panel px-4 py-3">
                <input
                  data-ui="input"
                  class={`${inputClass} max-md:h-10`}
                  aria-label="Skill name"
                  placeholder="Name, like code-review"
                  spellcheck={false}
                  value={newName()}
                  onInput={(e) => changeName(e.currentTarget.value)}
                />
                <textarea
                  data-ui="input"
                  aria-label="SKILL.md"
                  rows={6}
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
            <label class="flex w-full cursor-pointer items-center gap-2 px-4 py-3 text-[13px] text-mute hover:bg-ink/[0.025] hover:text-ink max-md:min-h-12">
              <FolderUp size={15} />
              {busy() ? 'Adding…' : shared().skills.length ? 'Add or replace a skill folder' : 'Add a skill folder'}
              <input
                data-ui="input"
                ref={(el) => {
                  el.webkitdirectory = true
                }}
                type="file"
                multiple
                class="sr-only"
                disabled={busy()}
                onChange={(e) => {
                  const input = e.currentTarget
                  void upload(input.files).finally(() => (input.value = ''))
                }}
              />
            </label>
          </Card>
          <Problem text={error()} />
        </Section>
      }
    >
      {(name) => <SkillDetail name={name} file={active()} onBack={back} onFile={(path) => openFile(name, path)} />}
    </Show>
  )
}

function SkillDetail(props: { name: string; file?: string; onBack: () => void; onFile: (file?: string) => void }) {
  const { run, busy, error } = useAction()
  const [detail] = createResource(
    () => props.name,
    (name) => call({ op: 'get_skill', name }),
  )
  const [files, setFiles] = createSignal<SkillFileView[] | null>(null)
  const [adding, setAdding] = createSignal(false)
  const [newPath, setNewPath] = createSignal('')
  createEffect(() => {
    const d = detail()
    if (d) setFiles(viewFiles(d.files))
  })
  const summary = () => shared().skills.find((s) => s.name === props.name)
  const selected = () => {
    const path = props.file
    return path ? files()?.find((f) => f.path === path) : undefined
  }
  const count = () => files()?.length ?? summary()?.files ?? 0
  const bytes = () => files()?.reduce((n, f) => n + f.size, 0) ?? summary()?.bytes ?? 0
  const write = async (next: SkillFileView[]) => {
    const total = next.reduce((n, f) => n + f.size, 0)
    checkSkillSize(props.name, total)
    const others = shared().skills.reduce((n, s) => n + (s.name === props.name ? 0 : s.bytes), 0)
    checkTotalSize(others + total)
    const nextSettings = await call({ op: 'set_skill', name: props.name, files: next.map(toSkillFile) })
    setState('settings', nextSettings)
    setFiles(sortFiles(next))
  }
  const saveFiles = (next: SkillFileView[]) => run(() => write(next))
  const saveText = (path: string, text: string) => {
    const current = files()
    if (!current) return Promise.resolve(false)
    return saveFiles(current.map((f) => (f.path === path ? editText(f, text) : f)))
  }
  const renameFile = (from: string, to: string) =>
    run(async () => {
      const current = files() ?? []
      const path = filePath(to, current, from)
      await write(current.map((f) => (f.path === from ? { ...f, path } : f)))
    })
  const removeFile = (path: string) => saveFiles((files() ?? []).filter((f) => f.path !== path))
  const addFile = () =>
    run(async () => {
      const current = files() ?? []
      const path = filePath(newPath(), current)
      await write([...current, textFile(path, '')])
      setAdding(false)
      setNewPath('')
    })
  const cancelAdd = () => {
    setAdding(false)
    setNewPath('')
  }
  const removeSkill = () =>
    run(async () => {
      setState('settings', await call({ op: 'delete_skill', name: props.name }))
      props.onBack()
    })
  return (
    <>
      <Section title="Skills" hint={`${count()} ${count() === 1 ? 'file' : 'files'} · ${sizeText(bytes())}`}>
        <Card>
          <Row
            icon={
              <IconBox>
                <Sparkles size={15} />
              </IconBox>
            }
            title={<span class="min-w-0 truncate font-mono text-[13px]">{props.name}</span>}
            detail={<Show when={summary()?.description}>{(description) => <span class="block">{description()}</span>}</Show>}
          >
            <Btn small kind="plain" class="max-md:h-10" onClick={props.onBack}>
              Back
            </Btn>
            <InlineConfirm
              label="Remove"
              confirmLabel="Remove skill"
              danger
              kind="danger-ghost"
              class="max-md:h-10"
              disabled={busy()}
              detail={`Deletes the skill ${props.name} and its files. Agents will no longer load it.`}
              onConfirm={removeSkill}
            />
          </Row>
          <Show when={detail.error}>
            <p class="px-4 py-3 text-[13px] text-mute">{errorText(detail.error)}</p>
          </Show>
          <Show
            when={files()}
            fallback={<p class="px-4 py-3 text-[13px] text-mute">{detail.error ? "Couldn't load this skill." : 'Loading…'}</p>}
          >
            {(list) => (
              <Show
                when={selected()}
                fallback={
                  <div>
                    <For each={list()}>
                      {(f) => (
                        <FileRow
                          file={f}
                          busy={busy()}
                          onOpen={(path) => props.onFile(path)}
                          onRename={renameFile}
                          onRemove={() => removeFile(f.path)}
                        />
                      )}
                    </For>
                    <Show when={adding()} fallback={<AddRow label="Add a file" disabled={busy()} onClick={() => setAdding(true)} />}>
                      <div class="flex flex-wrap items-center gap-2 bg-panel px-4 py-3">
                        <input
                          data-ui="input"
                          class={`${inputClass} min-w-48 flex-1 font-mono text-[12.5px] max-md:h-10`}
                          aria-label="File path"
                          placeholder="Path, like notes.md"
                          spellcheck={false}
                          value={newPath()}
                          onInput={(e) => setNewPath(e.currentTarget.value)}
                          onKeyDown={(e) => e.key === 'Enter' && newPath().trim() && void addFile()}
                        />
                        <Btn small kind="primary" class="max-md:h-10" disabled={!newPath().trim() || busy()} onClick={() => void addFile()}>
                          Add
                        </Btn>
                        <Btn small kind="ghost" class="max-md:h-10" onClick={cancelAdd}>
                          Cancel
                        </Btn>
                      </div>
                    </Show>
                  </div>
                }
              >
                {(file) => (
                  <FileEditor
                    file={file()}
                    scope={`skill:${props.name}:${file().path}`}
                    busy={busy()}
                    onBack={() => props.onFile(undefined)}
                    onSave={(text) => saveText(file().path, text)}
                  />
                )}
              </Show>
            )}
          </Show>
        </Card>
        <Problem text={error()} />
      </Section>
    </>
  )
}

function FileRow(props: {
  file: SkillFileView
  busy: boolean
  onOpen: (path: string) => void
  onRename: (from: string, to: string) => Promise<boolean>
  onRemove: () => Promise<boolean>
}) {
  const [renaming, setRenaming] = createSignal(false)
  const [path, setPath] = createSignal(props.file.path)
  const rename = async () => {
    if (!path().trim()) return
    if (await props.onRename(props.file.path, path())) setRenaming(false)
  }
  const startRename = () => {
    setPath(props.file.path)
    setRenaming(true)
  }
  return (
    <Show
      when={renaming()}
      fallback={
        <Row
          title={<span class="min-w-0 truncate font-mono text-[13px]">{props.file.path}</span>}
          detail={props.file.text === null ? `${sizeText(props.file.size)} · Binary file, can't be edited` : sizeText(props.file.size)}
        >
          <Show when={props.file.text !== null}>
            <Btn
              small
              kind="plain"
              class="min-w-[4.5rem] max-md:h-10"
              title={`Open ${props.file.path}`}
              onClick={() => props.onOpen(props.file.path)}
            >
              Open
            </Btn>
          </Show>
          <Show when={props.file.path !== 'SKILL.md'} fallback={<span class="text-[12px] text-faint">Required</span>}>
            <Btn small kind="ghost" class="max-md:h-10" disabled={props.busy} onClick={startRename}>
              Rename
            </Btn>
            <InlineConfirm
              label="Remove"
              confirmLabel="Remove file"
              danger
              kind="danger-ghost"
              class="max-md:h-10"
              disabled={props.busy}
              detail={`Removes ${props.file.path} from this skill. The skill keeps its other files.`}
              onConfirm={props.onRemove}
            />
          </Show>
        </Row>
      }
    >
      <div class="flex flex-wrap items-center gap-2 bg-panel px-4 py-3">
        <input
          data-ui="input"
          class={`${inputClass} min-w-48 flex-1 font-mono text-[12.5px] max-md:h-10`}
          aria-label="File path"
          placeholder="Path, like notes.md"
          spellcheck={false}
          value={path()}
          onInput={(e) => setPath(e.currentTarget.value)}
          onKeyDown={(e) => e.key === 'Enter' && void rename()}
        />
        <Btn small kind="primary" class="max-md:h-10" disabled={!path().trim() || props.busy} onClick={() => void rename()}>
          Save
        </Btn>
        <Btn small kind="ghost" class="max-md:h-10" disabled={props.busy} onClick={() => setRenaming(false)}>
          Cancel
        </Btn>
      </div>
    </Show>
  )
}

function FileEditor(props: {
  file: SkillFileView
  scope: string
  busy: boolean
  onBack: () => void
  onSave: (text: string) => Promise<boolean>
}) {
  return (
    <>
      <div class="flex flex-wrap items-center gap-x-3 gap-y-2 bg-panel px-4 py-3">
        <Btn small kind="plain" class="max-md:h-10" onClick={props.onBack}>
          <ArrowLeft size={14} />
          Files
        </Btn>
        <span class="min-w-0 flex-1 truncate font-mono text-[13px] font-medium">{props.file.path}</span>
        <span class="text-[12.5px] text-mute">{sizeText(props.file.size)}</span>
      </div>
      <Show
        when={props.file.text !== null}
        fallback={
          <div class="p-4">
            <p class="text-[13px] text-mute">This file is binary, so it can't be edited here.</p>
          </div>
        }
      >
        <div class="p-4">
          <TextBox
            label={props.file.path}
            mono
            rows={16}
            scope={props.scope}
            value={props.file.text ?? ''}
            placeholder=""
            busy={props.busy}
            onSave={props.onSave}
          />
        </div>
      </Show>
    </>
  )
}
