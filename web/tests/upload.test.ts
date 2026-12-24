import { test } from 'node:test'
import assert from 'node:assert/strict'
import { imageType, percent, startUpload, uploadLabel, type Outgoing } from '../src/lib/upload.ts'

const item = (size: number, image: boolean): Outgoing => ({
  name: 'x',
  blob: new Blob([new Uint8Array(size)]),
  media_type: image ? 'image/png' : undefined,
})

test('progress adds up every file on its way', () => {
  const s = startUpload([item(100, true), item(300, true), item(600, false)])
  assert.equal(uploadLabel(s), 'Uploading 2 images and 1 file · 0%')
  assert.equal(percent({ ...s, sent: [50, 0, 0] }), 5)
  assert.equal(uploadLabel({ ...s, sent: [100, 300, 300] }), 'Uploading 2 images and 1 file · 70%')
  assert.equal(percent({ ...s, sent: [100, 300, 9999] }), 100)
})

test('the label names what is uploading', () => {
  assert.equal(uploadLabel(startUpload([item(10, true)])), 'Uploading 1 image · 0%')
  assert.equal(uploadLabel(startUpload([item(10, true), item(10, true), item(10, true)])), 'Uploading 3 images · 0%')
  assert.equal(uploadLabel(startUpload([item(10, false), item(10, false)])), 'Uploading 2 files · 0%')
})

test('empty files have a progress too', () => {
  assert.equal(percent(startUpload([item(0, false)])), 0)
})

test('a photo goes as an image even when the browser names no type for it', () => {
  assert.equal(imageType({ name: 'IMG_0001.HEIC', type: '' }), 'image/heic')
  assert.equal(imageType({ name: 'scan.tif', type: '' }), 'image/tiff')
  assert.equal(imageType({ name: 'shot.png', type: 'image/png' }), 'image/png')
  assert.equal(imageType({ name: 'pasted', type: 'image/jpeg' }), 'image/jpeg')
  assert.equal(imageType({ name: 'logo.svg', type: 'image/svg+xml' }), null)
  assert.equal(imageType({ name: 'notes.txt', type: 'text/plain' }), null)
  assert.equal(imageType({ name: 'data.png', type: 'application/octet-stream' }), null)
})
