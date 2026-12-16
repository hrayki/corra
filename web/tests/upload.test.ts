import { test } from 'node:test'
import assert from 'node:assert/strict'
import { imageType, percent, sentOf, startUpload, uploadLabel, type Outgoing } from '../src/lib/upload.ts'

const item = (size: number, image: boolean): Outgoing => ({
  name: 'x',
  blob: new Blob([new Uint8Array(size)]),
  media_type: image ? 'image/png' : undefined,
})

test('progress counts every file finished before the one in flight', () => {
  const s = startUpload([item(100, true), item(300, true), item(600, false)])
  assert.equal(uploadLabel(s), 'Uploading 2 images and 1 file · 0%')
  assert.equal(percent(sentOf(s, 0, 50)), 5)
  assert.equal(percent(sentOf(s, 1, 0)), 10)
  assert.equal(percent(sentOf(s, 1, 300)), 40)
  assert.equal(uploadLabel(sentOf(s, 2, 300)), 'Uploading 2 images and 1 file · 70%')
  assert.equal(percent(sentOf(s, 2, 9999)), 100)
  assert.equal(percent(sentOf(s, 3, 0)), 100)
})

test('the label names what is uploading', () => {
  assert.equal(uploadLabel(startUpload([item(10, true)])), 'Uploading 1 image · 0%')
  assert.equal(uploadLabel(startUpload([item(10, true), item(10, true), item(10, true)])), 'Uploading 3 images · 0%')
  assert.equal(uploadLabel(startUpload([item(10, false), item(10, false)])), 'Uploading 2 files · 0%')
})

test('empty files finish at 100% instead of dividing by zero', () => {
  const s = startUpload([item(0, false)])
  assert.equal(percent(s), 0)
  assert.equal(percent(sentOf(s, 1, 0)), 100)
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
