import { useEffect, useState } from 'react'
import { errorMessage, message, type UiMessage } from '../../../i18n/messages'
import { loadRepositoryPosterData } from '../../../repository'
import type { PosterDataReply, PosterDataRequest } from './posterData.worker'
import type { PosterProfile } from './posterProfile'

type Result = { status: 'loading' } | { status: 'ready'; value: PosterProfile } | { status: 'error'; error: UiMessage }

export function usePosterData(repositoryPath: string) {
  const [profile, setProfile] = useState<Result>({ status: 'loading' })
  const [attempt, setAttempt] = useState(0)

  useEffect(() => {
    let active = true
    let worker: Worker | undefined

    queueMicrotask(async () => {
      if (!active) return
      try {
        const source = await loadRepositoryPosterData(repositoryPath)
        if (!active) return
        worker = new Worker(new URL('./posterData.worker.ts', import.meta.url), { type: 'module' })
        worker.onerror = () => fail(message('errors:poster.renderFailed'))
        worker.onmessage = ({ data }: MessageEvent<PosterDataReply>) => {
          worker?.terminate()
          if (!active) return
          if (data.type === 'profile') setProfile({ status: 'ready', value: data.value })
          else fail(message(data.type === 'empty' ? 'errors:poster.empty' : 'errors:poster.renderFailed'))
        }
        const timeZone = Intl.DateTimeFormat().resolvedOptions().timeZone
        worker.postMessage({ ...source, timeZone } satisfies PosterDataRequest)
      } catch (error) {
        fail(errorMessage(error))
      }
    })

    function fail(error: UiMessage) {
      worker?.terminate()
      if (active) setProfile({ status: 'error', error })
    }

    return () => { active = false; worker?.terminate() }
  }, [repositoryPath, attempt])

  return {
    profile,
    retry: () => { setProfile({ status: 'loading' }); setAttempt(value => value + 1) },
  }
}
