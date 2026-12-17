export * from '../../src/lib/transport'

type Call = { op: string }

export function call(c: Call): Promise<unknown> {
  if (c.op === 'hub_version') return new Promise(() => {})
  if (c.op === 'sessions' || c.op === 'list_secrets') return Promise.resolve([])
  if (c.op === 'create_pairing_code') {
    return Promise.resolve({
      code: 'ABCD2345',
      expires_in: 600,
      hub_url: 'http://127.0.0.1:7830',
      command: 'corra-runner pair --hub http://127.0.0.1:7830 --code ABCD2345',
    })
  }
  return Promise.resolve({})
}
