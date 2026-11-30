import semver from 'semver'

export type AvailableUpdate = {
  version: string
  url: string
}

type GitHubRelease = {
  tag_name?: unknown
  html_url?: unknown
  draft?: unknown
  prerelease?: unknown
}

const latestReleaseUrl = 'https://api.github.com/repos/l6zy/Branchline/releases/latest'
const releasePagePrefix = 'https://github.com/l6zy/Branchline/releases/'

export async function checkForUpdate(currentVersion: string, fetchLatest: typeof fetch = fetch): Promise<AvailableUpdate | null> {
  try {
    const response = await fetchLatest(latestReleaseUrl, {
      headers: { Accept: 'application/vnd.github+json' },
    })
    if (!response.ok) return null

    const release = await response.json() as GitHubRelease
    if (typeof release.tag_name !== 'string' || typeof release.html_url !== 'string') return null
    if (release.draft === true || release.prerelease === true) return null

    const version = semver.valid(release.tag_name.replace(/^v/, ''))
    if (!version || !semver.gt(version, currentVersion)) return null

    const releaseUrl = new URL(release.html_url)
    if (releaseUrl.protocol !== 'https:' || !releaseUrl.href.startsWith(releasePagePrefix)) return null

    return { version, url: releaseUrl.href }
  } catch {
    return null
  }
}
