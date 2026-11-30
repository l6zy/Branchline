import { describe, expect, it, vi } from 'vitest'
import { checkForUpdate } from './updateCheck'

describe('checkForUpdate', () => {
  it('returns a newer GitHub release and strips the v prefix', async () => {
    const fetchLatest = vi.fn().mockResolvedValue(new Response(JSON.stringify({
      tag_name: 'v0.8.0',
      html_url: 'https://github.com/l6zy/Branchline/releases/tag/v0.8.0',
      draft: false,
      prerelease: false,
    }), { status: 200 }))

    await expect(checkForUpdate('0.7.0', fetchLatest)).resolves.toEqual({
      version: '0.8.0',
      url: 'https://github.com/l6zy/Branchline/releases/tag/v0.8.0',
    })
    expect(fetchLatest).toHaveBeenCalledWith('https://api.github.com/repos/l6zy/Branchline/releases/latest', expect.anything())
  })

  it('returns no update when the latest release is not newer', async () => {
    const fetchLatest = vi.fn().mockResolvedValue(new Response(JSON.stringify({
      tag_name: 'v0.7.0',
      html_url: 'https://github.com/l6zy/Branchline/releases/tag/v0.7.0',
      draft: false,
      prerelease: false,
    }), { status: 200 }))

    await expect(checkForUpdate('0.7.0', fetchLatest)).resolves.toBeNull()
  })

  it('ignores malformed release data and failed requests', async () => {
    const invalidRelease = vi.fn().mockResolvedValue(new Response(JSON.stringify({
      tag_name: 'nightly',
      html_url: 'https://github.com/l6zy/Branchline/releases/tag/nightly',
      draft: false,
      prerelease: false,
    }), { status: 200 }))
    const failedRequest = vi.fn().mockRejectedValue(new Error('network unavailable'))

    await expect(checkForUpdate('0.7.0', invalidRelease)).resolves.toBeNull()
    await expect(checkForUpdate('0.7.0', failedRequest)).resolves.toBeNull()
  })

  it('ignores non-success responses, prereleases, and non-GitHub release URLs', async () => {
    const unsuccessfulResponse = vi.fn().mockResolvedValue(new Response('{}', { status: 500 }))
    const prerelease = vi.fn().mockResolvedValue(new Response(JSON.stringify({
      tag_name: 'v0.8.0-beta.1',
      html_url: 'https://github.com/l6zy/Branchline/releases/tag/v0.8.0-beta.1',
      draft: false,
      prerelease: true,
    }), { status: 200 }))
    const unexpectedUrl = vi.fn().mockResolvedValue(new Response(JSON.stringify({
      tag_name: 'v0.8.0',
      html_url: 'https://example.com/release/0.8.0',
      draft: false,
      prerelease: false,
    }), { status: 200 }))

    await expect(checkForUpdate('0.7.0', unsuccessfulResponse)).resolves.toBeNull()
    await expect(checkForUpdate('0.7.0', prerelease)).resolves.toBeNull()
    await expect(checkForUpdate('0.7.0', unexpectedUrl)).resolves.toBeNull()
  })
})
