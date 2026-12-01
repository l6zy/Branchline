import { expect, it } from 'vitest'
import type { PosterContentProfile } from '../../../repository'
import { getArtParameters } from './drawAbstractArt'
import { buildPosterProfile } from './posterProfile'

const types = { source: 95, webSource: 0, nativeSource: 0, documents: 2, media: 0, config: 2, other: 1 }
const sizes = { small: 90, medium: 8, large: 2 }

function parameters(content: PosterContentProfile | null) {
  const profile = buildPosterProfile(
    [{ sha: '', timestamp: '2024-01-01T00:00:00Z', subject: 'feat: start', author: 'Ada', authorEmail: '', parentCount: 0 }],
    [], 'UTC', [{ kind: 'files', name: '', files: 100, children: [] }], content,
  )
  return getArtParameters(profile)
}

it('changes the composition when only the file type distribution changes', () => {
  const source = parameters({ ...types, ...sizes })
  const media = parameters({ ...types, ...sizes, source: 0, media: 95 })

  expect(media.composition).not.toBe(source.composition)
  expect(media.tone).toBe(source.tone)
})

it('changes the shape and fragmentation when only file sizes change', () => {
  const light = parameters({ ...types, ...sizes })
  const heavy = parameters({ ...types, small: 2, medium: 8, large: 90 })

  expect(heavy.composition).toBe(light.composition)
  expect(heavy.tone).toBe(light.tone)
  expect(heavy.mass - light.mass).toBeGreaterThan(.8)
  expect(light.fragmentation - heavy.fragmentation).toBeGreaterThan(.8)
})

it('uses a neutral size distribution when Git cannot report blob sizes', () => {
  const unknown = parameters({ ...types, small: 0, medium: 0, large: 0 })
  const fallback = parameters(null)
  expect(unknown.mass).toBe(fallback.mass)
  expect(unknown.fragmentation).toBe(fallback.fragmentation)
})

it('keeps partial size information proportional to the files that Git can see', () => {
  const partial = parameters({ ...types, small: 2, medium: 0, large: 0 })

  expect(partial.mass).toBeCloseTo(.49)
  expect(partial.fragmentation).toBeCloseTo(.51)
})

it('differentiates source-heavy projects by their mix of source file types', () => {
  const web = parameters({ ...types, ...sizes, webSource: 93 })
  const native = parameters({ ...types, ...sizes, nativeSource: 93 })

  expect(web.composition).not.toBe(native.composition)
  expect(web.tone).toBe(native.tone)
})
