import type { RepositoryPosterSource } from '../../../repository'
import { buildPosterProfile, type PosterProfile } from './posterProfile'
import { parsePosterHistory } from './posterSource'

export type PosterDataRequest = RepositoryPosterSource & { timeZone: string }
export type PosterDataReply = { type: 'profile'; value: PosterProfile } | { type: 'empty' | 'error' }

self.onmessage = ({ data }: MessageEvent<PosterDataRequest>) => {
  try {
    const commits = parsePosterHistory(data.history)
    const reply: PosterDataReply = commits.length
      ? { type: 'profile', value: buildPosterProfile(commits, data.shallowMerges, data.timeZone, data.tree, data.content) }
      : { type: 'empty' }
    self.postMessage(reply)
  } catch {
    self.postMessage({ type: 'error' } satisfies PosterDataReply)
  }
}
