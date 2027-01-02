import type { McpServerInfo } from '../../src/proto/McpServerInfo'

const server = (id: string, name: string, more: Partial<McpServerInfo> = {}): McpServerInfo => ({
  id,
  name,
  url: `https://${name}.test/mcp`,
  sign_in: 'browser',
  signed_in_at: 1,
  answered_at: 2,
  state: { kind: 'fine' },
  projects: [],
  threads: [],
  tools: [],
  ...more,
})

export const servers = () => [
  server('s1', 'tideboard', {
    projects: ['p1'],
    tools: [
      { name: 'read_note', about: 'Reads one', reads: true, on: true },
      { name: 'delete_note', about: 'Deletes one', reads: false, on: true },
    ],
  }),
  server('s2', 'ledger', { state: { kind: 'sign_in', since: 5 }, projects: ['p1'] }),
  server('s3', 'quarry', { sign_in: 'token', state: { kind: 'token', since: 5 } }),
  server('s4', 'lanternfish', { sign_in: 'none', state: { kind: 'away', since: 5, why: 'the server answered HTTP 502' } }),
]
