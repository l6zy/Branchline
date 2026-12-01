import { expect, it } from 'vitest'
import { buildPosterProfile } from './posterProfile'
import type { PosterCommit } from './posterSource'

const commit = (timestamp: string, subject = '', parentCount = 1, author = 'Ada'): PosterCommit => ({
  sha: '', timestamp, author, authorEmail: '', subject, parentCount,
})

it('keeps the quiet intervals and distinguishes features, fixes, and actual merge commits', () => {
  const profile = buildPosterProfile([
    commit('2024-01-04T00:00:00Z', 'Merge in release', 1, 'Lin'),
    commit('2024-01-01T01:00:00+01:00', 'FEAT(core)!: new renderer', 1),
    commit('2024-01-01T04:00:00+01:00', 'fix: focus', 2),
    commit('2024-01-04T02:00:00Z', 'fix: overflow'),
  ], [], 'UTC')

  expect(profile.totals).toEqual({ feature: 1, fix: 1, merge: 1, other: 1 })
  expect(profile.activity[0]).toEqual({ feature: 1, fix: 0, merge: 1, other: 0 })
  expect(profile.activity[1]).toEqual({ feature: 0, fix: 0, merge: 0, other: 0 })
  expect(profile.activity[profile.activity.length - 1]).toEqual({ feature: 0, fix: 1, merge: 0, other: 1 })
  expect(profile).toMatchObject({ commits: 4, contributors: 2, activeDays: 2 })
})

it('handles same-day histories and excludes the extra commit used to detect the history limit', () => {
  const shared = commit('2024-01-02T08:00:00Z', 'docs: release')
  const profile = buildPosterProfile([commit('2024-01-01T23:59:00Z', 'feat: old'), ...Array<PosterCommit>(20_000).fill(shared)], [], 'UTC')
  expect(profile).toMatchObject({ commits: 20_000, contributors: 1, activeDays: 1, historyLimited: true })
  expect(profile.activity[0].other).toBe(20_000)
  expect(profile.totals.feature).toBe(0)
})

it('uses the latest 182 UTC days and keeps quiet days across year boundaries', () => {
  const profile = buildPosterProfile([
    commit('2023-01-01T00:00:00Z'),
    commit('2024-01-01T00:30:00+01:00'),
    commit('2024-01-02T00:00:00Z'),
    commit('2024-01-02T18:00:00Z'),
  ], [], 'UTC')
  expect(profile.calendar).toHaveLength(182)
  expect(profile.calendar.slice(-3)).toEqual([1, 0, 2])
  expect(profile.calendar.reduce((sum, day) => sum + day, 0)).toBe(3)
})

it('ranks contributor tracks and retains their active periods', () => {
  const profile = buildPosterProfile([
    commit('2024-01-01T10:00:00Z', '', 1, 'Lin'),
    commit('2024-01-06T10:00:00Z', '', 1, 'Ada'),
    commit('2024-01-06T11:00:00Z', '', 1, 'Ada'),
    commit('2024-01-09T20:00:00Z', '', 1, 'Lin'),
    commit('2024-01-09T22:00:00Z', '', 1, 'Ada'),
  ], [], 'UTC')
  expect(profile.tracks).toEqual([
    { author: 'Ada', total: 3, buckets: [0, 0, 0, 0, 0, 2, 0, 0, 1] },
    { author: 'Lin', total: 2, buckets: [1, 0, 0, 0, 0, 0, 0, 0, 1] },
  ])
})

it('uses author identities to keep same-name contributors separate and group aliases', () => {
  const timestamp = '2024-01-04T00:00:00Z'
  const profile = buildPosterProfile([
    { ...commit(timestamp), authorEmail: 'first@example.org' },
    { ...commit(timestamp), authorEmail: 'second@example.org' },
    { ...commit(timestamp, '', 1, 'Ada Lovelace'), authorEmail: 'FIRST@example.org' },
  ], [], 'UTC')

  expect(profile.contributors).toBe(2)
  expect(profile.tracks.map(track => [track.author, track.total])).toEqual([['Ada Lovelace', 2], ['Ada', 1]])
})

it('groups activity by the machine time zone across a UTC week boundary', () => {
  const profile = buildPosterProfile([
    commit('2024-01-07T23:30:00Z'),
    commit('2024-01-08T00:30:00+01:00'),
    commit('2024-01-08T16:15:00Z'),
  ], [], 'Asia/Shanghai')

  expect(profile.timeZone).toBe('Asia/Shanghai')
  expect(profile.weekly).toHaveLength(7)
  expect(profile.weekly.every(row => row.length === 24)).toBe(true)
  expect(profile.weekly[0][7]).toBe(2)
  expect(profile.weekly[1][0]).toBe(1)
  expect(profile.weekly.flat().reduce((sum, count) => sum + count, 0)).toBe(3)
  expect(profile.activeDays).toBe(2)
  expect(profile.calendar.slice(-3)).toEqual([0, 2, 1])
  expect(new Date(profile.first).toISOString()).toBe('2024-01-08T00:00:00.000Z')
  expect(new Date(profile.last).toISOString()).toBe('2024-01-09T00:00:00.000Z')
})

it('uses the offset in effect at each commit when the machine observes daylight saving', () => {
  const profile = buildPosterProfile([
    commit('2024-03-10T06:30:00Z'),
    commit('2024-03-10T07:30:00Z'),
  ], [], 'America/New_York')

  expect(profile.activeDays).toBe(1)
  expect(profile.weekly[6].slice(0, 4)).toEqual([0, 1, 0, 1])
})

it('defaults to the machine time zone', () => {
  const profile = buildPosterProfile([commit('2024-01-01T00:00:00Z')])
  expect(profile.timeZone).toBe(Intl.DateTimeFormat().resolvedOptions().timeZone)
})

it('honors the real parents of a shallow boundary without counting its omitted history', () => {
  const boundary = { ...commit('2024-05-17T00:00:00Z', 'feat: squash', 0), sha: 'a'.repeat(40) }
  const profile = buildPosterProfile([boundary], [boundary.sha])
  expect(profile.totals).toEqual({ feature: 0, fix: 0, merge: 1, other: 0 })
  expect(profile.commits).toBe(1)
})
