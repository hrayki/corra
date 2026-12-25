import { test } from 'node:test'
import assert from 'node:assert/strict'
import { imageType } from '../src/lib/upload.ts'

test('a photo goes as an image even when the browser names no type for it', () => {
  assert.equal(imageType({ name: 'IMG_0001.HEIC', type: '' }), 'image/heic')
  assert.equal(imageType({ name: 'scan.tif', type: '' }), 'image/tiff')
  assert.equal(imageType({ name: 'shot.png', type: 'image/png' }), 'image/png')
  assert.equal(imageType({ name: 'pasted', type: 'image/jpeg' }), 'image/jpeg')
  assert.equal(imageType({ name: 'logo.svg', type: 'image/svg+xml' }), null)
  assert.equal(imageType({ name: 'notes.txt', type: 'text/plain' }), null)
  assert.equal(imageType({ name: 'data.png', type: 'application/octet-stream' }), null)
})
