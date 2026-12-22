interface Window {
  iconCalls: { op: string; project?: string; png?: string; rules?: string; trusted?: boolean }[]
  icons: string[]
  setHubConnection: (open: boolean) => void
  syncAuth: () => Promise<void>
}
