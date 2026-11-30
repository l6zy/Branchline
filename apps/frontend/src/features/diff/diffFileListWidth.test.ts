import { describe, expect, it } from 'vitest'
import { getDiffFileListKeyboardDelta, resizeDiffFileListWidth } from './diffFileListWidth'

describe('diff file-list width', () => {
  it('clamps a drag to the supported width range', () => {
    expect(resizeDiffFileListWidth(205, 40)).toBe(245)
    expect(resizeDiffFileListWidth(205, -80)).toBe(160)
    expect(resizeDiffFileListWidth(400, 60)).toBe(420)
  })

  it('maps horizontal arrow keys to width changes', () => {
    expect(getDiffFileListKeyboardDelta('ArrowLeft', false)).toBe(-12)
    expect(getDiffFileListKeyboardDelta('ArrowRight', false)).toBe(12)
    expect(getDiffFileListKeyboardDelta('ArrowRight', true)).toBe(36)
    expect(getDiffFileListKeyboardDelta('ArrowUp', false)).toBe(0)
  })
})
