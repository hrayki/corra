import type { McpServerInfo } from '../../src/proto/McpServerInfo'

const server = (id: string, name: string, more: Partial<McpServerInfo> = {}): McpServerInfo => ({
  id,
  name,
  url: `https://${name}.test/mcp`,
  sign_in: 'browser',
  signed_in_at: 1,
  answered_at: 2,
  state: { kind: 'fine' },
  signing_in: false,
  url_hidden: false,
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
  server('s5', 'parcel', { sign_in: 'none', signed_in_at: undefined, state: { kind: 'sign_in', since: 5 } }),
  server('s6', 'soundings', {
    url: 'https://soundings.test/mcp?key=[hidden]',
    url_hidden: true,
    wants_more: { since: 5, scopes: ['write'] },
  }),
]
