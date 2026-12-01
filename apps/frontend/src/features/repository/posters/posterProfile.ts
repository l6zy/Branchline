import type { PosterContentProfile, PosterTreeGroup } from '../../../repository'
import type { PosterCommit } from './posterSource'

const historyLimit = 20_000
export const millisecondsPerDay = 86_400_000
export const calendarDays = 182
const trackLimit = 8

export const commitKinds = ['feature', 'fix', 'merge', 'other'] as const
type CommitKind = typeof commitKinds[number]

const emptyCounts = () => ({ feature: 0, fix: 0, merge: 0, other: 0 })

function kindOf(commit: PosterCommit): CommitKind {
  if (commit.parentCount > 1) return 'merge'
  const prefix = /^(feat|fix)(?:\([^)]+\))?!?:/i.exec(commit.subject)?.[1].toLowerCase()
  if (prefix === 'feat') return 'feature'
  if (prefix === 'fix') return 'fix'
  return 'other'
}

export function buildPosterProfile(
  commits: PosterCommit[],
  shallowMerges: readonly string[] = [],
  timeZone = Intl.DateTimeFormat().resolvedOptions().timeZone,
  tree: PosterTreeGroup[] | null = null,
  content: PosterContentProfile | null = null,
) {
  const localTime = new Intl.DateTimeFormat('en', {
    timeZone, calendar: 'gregory', numberingSystem: 'latn',
    year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', hourCycle: 'h23',
  })
  // Store local calendar dates on a UTC day axis so every chart has fixed-width days across DST.
  const calendarDate = new Date(0)
  const historyLimited = commits.length > historyLimit
  const history = historyLimited ? commits.slice(-historyLimit) : commits
  const totals = emptyCounts()
  const authors = new Map<string, { name: string; total: number; days: Map<number, number> }>()
  const boundaryMerges = new Set(shallowMerges)
  const weekly = Array.from({ length: 7 }, () => Array<number>(24).fill(0))
  const days = new Map<number, ReturnType<typeof emptyCounts>>()
  let firstDay = Infinity
  let lastDay = -Infinity

  for (const commit of history) {
    const parts = localTime.formatToParts(new Date(commit.timestamp))
    const year = Number(parts.find(part => part.type === 'year')?.value)
    const month = Number(parts.find(part => part.type === 'month')?.value)
    const dayOfMonth = Number(parts.find(part => part.type === 'day')?.value)
    const hour = Number(parts.find(part => part.type === 'hour')?.value)
    const day = calendarDate.setUTCFullYear(year, month - 1, dayOfMonth) / millisecondsPerDay
    weekly[(calendarDate.getUTCDay() + 6) % 7][hour]++
    firstDay = Math.min(firstDay, day)
    lastDay = Math.max(lastDay, day)
    if (commit.author) {
      const email = commit.authorEmail.trim().toLowerCase()
      const identity = email ? `email:${email}` : `name:${commit.author}`
      const author = authors.get(identity) ?? { name: commit.author, total: 0, days: new Map<number, number>() }
      author.name = commit.author
      author.total++
      author.days.set(day, (author.days.get(day) ?? 0) + 1)
      authors.set(identity, author)
    }
    const kind = boundaryMerges.has(commit.sha) ? 'merge' : kindOf(commit)
    totals[kind]++
    const counts = days.get(day) ?? emptyCounts()
    counts[kind]++
    days.set(day, counts)
  }

  const span = lastDay - firstDay + 1
  const bucketCount = Math.min(60, span)
  const activity = Array.from({ length: bucketCount }, emptyCounts)
  const calendar = Array<number>(history.length ? calendarDays : 0).fill(0)
  const calendarStart = lastDay - calendar.length + 1
  const bucketOf = (day: number) => Math.floor((day - firstDay) * bucketCount / span)
  for (const [day, counts] of days) {
    const bucket = activity[bucketOf(day)]
    if (day >= calendarStart) calendar[day - calendarStart] = commitKinds.reduce((sum, kind) => sum + counts[kind], 0)
    for (const kind of commitKinds) bucket[kind] += counts[kind]
  }

  const tracks = [...authors.values()]
    .sort((a, b) => b.total - a.total || a.name.localeCompare(b.name, 'en'))
    .slice(0, trackLimit)
    .map(({ name: author, total, days: authorDays }) => {
      const buckets = Array<number>(bucketCount).fill(0)
      for (const [day, count] of authorDays) buckets[bucketOf(day)] += count
      return { author, total, buckets }
    })

  return {
    activity, totals, historyLimited, tracks, weekly, timeZone, calendar, calendarStart: calendarStart * millisecondsPerDay,
    first: firstDay * millisecondsPerDay, last: lastDay * millisecondsPerDay,
    tree, content,
    commits: history.length, contributors: authors.size, activeDays: days.size,
  }
}

export type PosterProfile = ReturnType<typeof buildPosterProfile>
