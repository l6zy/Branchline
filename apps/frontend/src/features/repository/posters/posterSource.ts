export type PosterCommit = {
  sha: string
  author: string
  authorEmail: string
  timestamp: string
  subject: string
  parentCount: number
}

export function parsePosterHistory(history: string): PosterCommit[] {
  const records = history.split('\0')
  const commits: PosterCommit[] = []
  for (let index = 0; index + 6 < records.length; index += 7) {
    const [separator, sha, timestamp, author, authorEmail, subject, parents] = records.slice(index, index + 7)
    if (separator !== '' || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(sha) || !Number.isFinite(Date.parse(timestamp))) continue
    commits.push({ sha, timestamp, author, authorEmail, subject, parentCount: parents ? parents.split(' ').length : 0 })
  }
  return commits.reverse()
}
