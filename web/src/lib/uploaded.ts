export type Uploaded = { name: string; path: string; size: number; media_type?: string; hub_copy?: string }
export type Outgoing = { name: string; blob: Blob; media_type?: string }

export class UploadCancelled extends Error {
  constructor() {
    super('Upload cancelled')
  }
}
