import { hear, type Call } from '../heard'

export * from '../../src/lib/transport'

const made = (c: Call) => ({
  id: 'p-new',
  name: c.name ?? '',
  repos: [],
  provider: c.provider ?? 'modal',
  kind: c.kind,
  size: c.size ?? '4x8',
  settings: {},
  rules: '',
  script: '',
  env: [],
  allow_main: false,
  trusted: false,
  created_at: 1,
})

export const call = (c: Call) =>
  hear(c, () => {
    if (c.op === 'list_env') return [{ key: 'e1', label: 'Radar', var: 'RADAR_TOKEN' }]
    return c.op === 'create_project' ? made(c) : null
  })
