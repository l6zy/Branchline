// @vitest-environment jsdom
import { act, cleanup, fireEvent, screen, waitFor } from '@testing-library/react'
import { I18nextProvider } from 'react-i18next'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { TooltipProvider } from './components/tooltip'
import { LocaleProvider } from './i18n/LocaleProvider'
import { renderLocalized } from './test/renderLocalized'
import App from './App'
import { checkoutRepositoryReference, isTauriRuntime, loadRepositoryPosterData, loadRepositoryStashFiles, type RepositorySnapshot } from './repository'
import type { RecentRepository } from './features/repository/repositoryPersistence'

vi.mock('./repository', async (importOriginal) => ({
  ...await importOriginal<typeof import('./repository')>(),
  isTauriRuntime: vi.fn().mockReturnValue(false),
  loadRepositoryPosterData: vi.fn(),
  loadRepositoryStashFiles: vi.fn().mockResolvedValue([{ path: 'saved-change.txt', type: 'M', add: 1, del: 0, staged: false, unstaged: false, incoming: false }]),
  checkoutRepositoryReference: vi.fn(),
}))

const { repositoryFixture, startupFixture } = vi.hoisted(() => ({
  startupFixture: { repository: null as RepositorySnapshot | null, openingRepository: false, restoringRepository: null as RecentRepository | null },
  repositoryFixture: {
    path: 'C:/repo', name: 'Project 原名', branch: 'feature/原名', commits: [], files: [], branches: ['main', 'feature/search', 'bugfix/parser'], remoteBranches: [], branchTracking: {}, worktrees: [], submodules: [], tags: [], stashes: [], ahead: 0, behind: 0, worktreeCount: 0, submoduleCount: 0,
  },
}))

vi.mock('./features/repository/useRepositoryWorkspace', () => ({ useRepositoryWorkspace: () => ({
  repository: startupFixture.repository,
  structureRepository: null, parentRepository: null, recentRepositories: [], favoriteRepositories: [],
  openingRepository: startupFixture.openingRepository, restoringRepository: startupFixture.restoringRepository, fetching: false, repositoryNotice: null,
  applySnapshot: vi.fn(), setRepositoryNotice: vi.fn(), autoFetchEnabled: false,
}) }))
beforeEach(() => {
  startupFixture.repository = repositoryFixture
  startupFixture.openingRepository = false
  startupFixture.restoringRepository = null
  Object.assign(repositoryFixture, {
    path: 'C:/repo', name: 'Project 原名', branch: 'feature/原名', commits: [], files: [], branches: ['main', 'feature/search', 'bugfix/parser'], remoteBranches: [], branchTracking: {}, worktrees: [], submodules: [], tags: [], stashes: [], ahead: 0, behind: 0, submoduleCount: 0,
  })
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} })
  Object.defineProperty(HTMLElement.prototype, 'scrollTo', { configurable: true, value: () => undefined })
})
afterEach(() => { cleanup(); localStorage.clear(); vi.unstubAllGlobals(); vi.mocked(isTauriRuntime).mockReturnValue(false) })

it('opens the current repository poster from the workspace sidebar footer', async () => {
  vi.mocked(isTauriRuntime).mockReturnValue(true)
  vi.mocked(loadRepositoryPosterData).mockRejectedValue({ code: 'poster.empty', params: {} })
  await renderLocalized(<LocaleProvider><App/></LocaleProvider>, 'en-US')

  const open = screen.getByRole('button', { name: 'Repository posters' })
  expect(open.closest('.sidebar-footer')).toBeTruthy()
  fireEvent.click(open)
  const dialog = await screen.findByRole('dialog', { name: 'Repository posters' })
  expect(dialog.textContent).toContain(repositoryFixture.name)
  fireEvent.keyDown(dialog, { key: '?' })
  expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(1)
  await waitFor(() => expect(loadRepositoryPosterData).toHaveBeenCalledWith(repositoryFixture.path))
  fireEvent.keyDown(dialog, { key: 'Escape' })
  await waitFor(() => expect(document.activeElement).toBe(open))
})

it('uses the rounded workbench default instead of the legacy preference', async () => {
  localStorage.setItem('branchline.rounded.v1', 'false')
  await renderLocalized(<LocaleProvider><App/></LocaleProvider>, 'en-US')

  expect(document.querySelector('.app-shell')?.classList.contains('theme-rounded')).toBe(true)
})

it('checks out a commit from its graph context menu', async () => {
  Object.assign(repositoryFixture, { commits: [{ id: 'abc123', fullHash: 'a'.repeat(40), title: 'Selected commit', author: 'Me', email: 'me@example.test', time: '2025-01-01', parents: [], lane: 0, color: '#123456', avatar: '', files: 1, additions: 1, deletions: 0 }] })
  vi.mocked(checkoutRepositoryReference).mockResolvedValue({ ...repositoryFixture, branch: '' } as RepositorySnapshot)
  await renderLocalized(<LocaleProvider><App/></LocaleProvider>, 'en-US')

  fireEvent.contextMenu(document.querySelector('[data-commit-id="abc123"]')!)
  fireEvent.click(screen.getByRole('button', { name: 'Check out this commit (detached HEAD)' }))
  await act(async () => { await new Promise((resolve) => window.setTimeout(resolve, 125)) })

  await waitFor(() => expect(checkoutRepositoryReference).toHaveBeenCalledWith(repositoryFixture.path, 'a'.repeat(40)))
})

it('shows repository switching feedback only after the startup splash hands off', async () => {
  startupFixture.repository = null
  startupFixture.openingRepository = true
  startupFixture.restoringRepository = { path: repositoryFixture.path, name: repositoryFixture.name, branch: repositoryFixture.branch, openedAt: 1 }
  const onStartupReady = vi.fn()
  const app = () => <LocaleProvider><App onStartupReady={onStartupReady}/></LocaleProvider>
  const { container, i18n, rerender } = await renderLocalized(app(), 'en-US')
  const update = () => rerender(<I18nextProvider i18n={i18n}><TooltipProvider>{app()}</TooltipProvider></I18nextProvider>)

  expect(container.querySelector('.workspace-empty')).toBeNull()
  expect(screen.queryByText('Loading repository')).toBeNull()
  expect(onStartupReady).not.toHaveBeenCalled()

  startupFixture.repository = repositoryFixture
  startupFixture.restoringRepository = null
  startupFixture.openingRepository = false
  update()
  expect(onStartupReady).toHaveBeenCalledOnce()

  startupFixture.openingRepository = true
  update()
  expect(screen.getByText('Loading repository').closest('[role="status"]')).not.toBeNull()
  expect(container.querySelector('.repository-loading-card')).not.toBeNull()
  expect(container.querySelector('.repository-loading-progress > span')).not.toBeNull()
})

it('updates a large commit graph jump during the native scroll event', async () => {
  const commits = Array.from({ length: 1000 }, (_, index) => ({
    id: `commit-${index}`, fullHash: `hash-${index}`, title: `Commit ${index}`, author: 'Me', email: 'me@example.test',
    time: '2025-01-01', parents: index < 999 ? [`hash-${index + 1}`] : [], lane: 0, color: '#123456', avatar: '', files: 0, additions: 0, deletions: 0,
  }))
  Object.assign(repositoryFixture, { commits })
  const height = vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(320)
  try {
    const { container } = await renderLocalized(<LocaleProvider><App/></LocaleProvider>, 'en-US')
    const list = container.querySelector<HTMLElement>('.commit-list')!
    vi.stubGlobal('requestAnimationFrame', vi.fn(() => 1))

    act(() => {
      list.scrollTop = 16_000
      fireEvent.scroll(list)
      expect(list.querySelector('[data-commit-id="commit-500"]')).toBeTruthy()
      expect(list.querySelector('[data-commit-id="commit-508"]')).toBeTruthy()
    })
  } finally {
    height.mockRestore()
  }
})

it('opens an older stash in the commit graph with its details visible', async () => {
  Object.assign(repositoryFixture, {
    commits: [{ id: 'oldstash', fullHash: 'old-stash-hash', title: 'older saved work', message: 'older saved work', author: 'Me', committer: 'Me', authorTime: '2025-01-01', commitTime: '2025-01-01', parents: ['base-hash'], branches: ['stash@{2}'], status: 'stash', files: 0, additions: 0, deletions: 0 }],
    stashes: [{ reference: 'stash@{2}', hash: 'old-stash-hash', message: 'older saved work', author: 'Me', time: '2025-01-01' }],
  })
  await renderLocalized(<LocaleProvider><App/></LocaleProvider>, 'en-US')

  fireEvent.click(screen.getByRole('button', { name: 'Stashes' }))
  await screen.findByRole('button', { name: 'View in commit graph' }, { timeout: 5000 })
  fireEvent.click(screen.getByRole('button', { name: 'View in commit graph' }))

  expect(screen.getByRole('button', { name: /older saved work/ }).classList.contains('selected')).toBe(true)
  expect(document.querySelector('.inspector-pane')).not.toBeNull()
  expect(document.querySelector('.motion-page[aria-hidden="false"] > .workspace-grid')?.classList.contains('inspector-collapsed')).toBe(false)
  expect(document.querySelector('.stash-page')?.closest('.motion-page')?.getAttribute('aria-hidden')).toBe('true')
  await waitFor(() => expect(document.querySelector('.changed-files-list')?.textContent).toContain('saved-change.txt'))
  expect(loadRepositoryStashFiles).toHaveBeenCalledWith('C:/repo', 'stash@{2}')
})

it('keeps the commit inspector mounted and inert while it closes', async () => {
  localStorage.setItem('branchline.inspectorCollapsed.v2', 'false')
  await renderLocalized(<LocaleProvider><App/></LocaleProvider>, 'en-US')

  const panel = document.querySelector('.inspector-pane')
  expect(panel).not.toBeNull()
  fireEvent.click(screen.getByRole('button', { name: 'Close details panel' }))

  expect(document.querySelector('.inspector-pane')).toBe(panel)
  expect(panel?.hasAttribute('inert')).toBe(true)
  expect(screen.queryByRole('button', { name: 'Close details panel' })).toBeNull()
  await waitFor(() => expect(document.querySelector('.inspector-pane')).toBeNull())
})

it('places repository switching and the single manager entry in the titlebar', async () => {
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} })
  await renderLocalized(<LocaleProvider><App/></LocaleProvider>, 'en-US')
  const titlebar = document.querySelector('.app-titlebar')
  expect(titlebar?.querySelector('.repo-switcher')).toBeTruthy()
  expect(screen.getAllByRole('button', { name: 'Repository manager' })).toHaveLength(1)
  expect(screen.queryByRole('button', { name: 'Repositories' })).toBeNull()

  fireEvent.click(screen.getByRole('button', { name: 'Repository manager' }))
  expect(await screen.findByRole('region', { name: 'Repository manager' })).toBeTruthy()
  expect(titlebar?.querySelector('.repo-switcher')).toBeNull()
})

it('keeps the sidebar toggle in the shared toolbar in both states', async () => {
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} })
  await renderLocalized(<LocaleProvider><App/></LocaleProvider>, 'en-US')

  const workbench = document.querySelector('.workbench')
  const sidebar = document.querySelector('.sidebar-shell')
  const topbar = document.querySelector('.topbar')
  expect(topbar?.parentElement).toBe(workbench)
  expect(document.querySelector('.sidebar-topbar')).toBeNull()

  const collapse = screen.getByRole('button', { name: 'Collapse left panel' })
  expect(collapse.closest('.topbar')).toBe(topbar)

  fireEvent.click(collapse)
  expect(sidebar?.hasAttribute('inert')).toBe(true)
  expect(screen.queryByRole('separator', { name: 'Resize left panel' })).toBeNull()
  const expand = screen.getByRole('button', { name: 'Expand left panel' })
  expect(expand.closest('.topbar')).toBe(topbar)

  fireEvent.click(expand)
  expect(sidebar?.hasAttribute('inert')).toBe(false)
  expect(screen.getByRole('separator', { name: 'Resize left panel' })).toBeTruthy()
  expect(screen.getByRole('button', { name: 'Collapse left panel' }).closest('.topbar')).toBe(topbar)
})

it('keeps workspace navigation in the content tabs and avoids duplicate status entries', async () => {
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} })
  await renderLocalized(<LocaleProvider><App/></LocaleProvider>, 'en-US')

  expect(document.querySelector('.sidebar .quick-nav')).toBeNull()
  expect(screen.getAllByRole('button', { name: 'Command log' })).toHaveLength(1)
  expect(document.querySelector('.branch-context strong')).toBeNull()
})

it('groups low-frequency global actions under the topbar overflow menu', async () => {
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} })
  await renderLocalized(<LocaleProvider><App/></LocaleProvider>, 'en-US')

  expect(screen.getByRole('button', { name: 'More options' })).toBeTruthy()
  expect(screen.queryByRole('button', { name: 'View keyboard shortcuts' })).toBeNull()
  expect(screen.queryByRole('button', { name: 'View notifications' })).toBeNull()
  fireEvent.click(screen.getByRole('button', { name: 'More options' }))
  expect(screen.getByRole('button', { name: 'View keyboard shortcuts' })).toBeTruthy()
  expect(screen.getByRole('button', { name: 'Switch dark / light theme' })).toBeTruthy()
  expect(screen.getByRole('button', { name: 'View notifications' })).toBeTruthy()
})

it('filters branch names in the repository sidebar', async () => {
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} })
  await renderLocalized(<LocaleProvider><App/></LocaleProvider>, 'en-US')

  const filter = document.querySelector<HTMLInputElement>('.branch-filter input')
  expect(filter).not.toBeNull()
  fireEvent.change(filter!, { target: { value: 'search' } })

  const localBranches = () => Array.from(document.querySelectorAll('.branch-tree .tree-row:not(.group)')).map((row) => row.textContent)
  expect(localBranches()).toContain('main')
  await waitFor(() => expect(localBranches()).not.toContain('main'))
  expect(localBranches()).toContain('search')
  expect(Array.from(document.querySelectorAll('.branch-tree .tree-row.group')).some((row) => row.textContent?.includes('feature'))).toBe(true)
  fireEvent.click(screen.getByRole('button', { name: 'Clear branch filter' }))
  expect(localBranches()).toContain('main')
})

it('exposes the sidebar splitter as a keyboard-operable separator', async () => {
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} })
  await renderLocalized(<LocaleProvider><App/></LocaleProvider>, 'en-US')

  const separator = document.querySelector<HTMLElement>('.sidebar-resizer')
  const hiddenInspectorSeparator = document.querySelector<HTMLElement>('.inspector-resizer')
  expect(separator?.tabIndex).toBe(0)
  expect(separator?.getAttribute('aria-orientation')).toBe('vertical')
  expect(separator?.getAttribute('aria-valuemin')).toBe('200')
  expect(separator?.getAttribute('aria-valuemax')).toBe('360')
  const initialWidth = Number(separator?.getAttribute('aria-valuenow'))
  fireEvent.keyDown(separator!, { key: 'ArrowRight' })
  expect(Number(separator?.getAttribute('aria-valuenow'))).toBe(initialWidth + 12)
  expect(hiddenInspectorSeparator?.tabIndex).toBe(-1)
  expect(hiddenInspectorSeparator?.getAttribute('aria-hidden')).toBe('true')
})

it('switches the application shell while preserving repository identity and search', async () => {
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} })
  localStorage.setItem('branchline.locale.v1', 'zh-CN')
  await renderLocalized(<LocaleProvider><App/></LocaleProvider>)
  const search = screen.getByPlaceholderText('搜索提交信息、Hash 或提交人…') as HTMLInputElement
  fireEvent.change(search, { target: { value: 'raw query 原文' } })
  fireEvent.click(screen.getByRole('button', { name: '界面语言' }))
  await act(async () => { fireEvent.click(screen.getByRole('option', { name: 'English' })) })
  expect(screen.getByRole('button', { name: 'Minimize' })).toBeTruthy()
  expect(screen.getByPlaceholderText('Search messages, hashes or committers…')).toBe(search)
  expect(search.value).toBe('raw query 原文')
  expect(screen.getAllByText('feature/原名').length).toBeGreaterThan(0)
  expect(screen.getAllByText('Commit graph').length).toBeGreaterThan(0)
  for (const name of ['Fetch', 'Pull', 'Push', 'Undo last commit']) {
    expect(screen.getByRole('button', { name }).getAttribute('aria-label')).toBe(name)
  }
})
