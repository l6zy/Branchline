import { describe, expect, it } from 'vitest'
import { parsePosterHistory } from './posterSource'

describe('poster Git data', () => {
  it('reads subjects and parent counts from the lightweight history without treating them as paths', () => {
    const head = 'a'.repeat(40)
    const previous = 'b'.repeat(40)
    const peer = 'c'.repeat(40)
    const date = '2026-11-30T12:00:00+08:00'
    const history = ['', head, date, 'Ada', 'ada@example.org', 'feat: new panel', `${previous} ${peer}`, '', previous, date, '林', 'lin@example.org', '', '', ''].join('\0')
    expect(parsePosterHistory(history)).toEqual([
      { sha: previous, timestamp: date, author: '林', authorEmail: 'lin@example.org', subject: '', parentCount: 0 },
      { sha: head, timestamp: date, author: 'Ada', authorEmail: 'ada@example.org', subject: 'feat: new panel', parentCount: 2 },
    ])
  })
})
