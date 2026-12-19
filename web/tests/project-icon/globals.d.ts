interface Window {
  iconCalls: { op: string; project?: string; png?: string }[]
  icons: string[]
  setConn: (conn: 'connecting' | 'open' | 'closed') => void
}
