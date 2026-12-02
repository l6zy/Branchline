// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { I18nextProvider } from 'react-i18next'
import { afterEach, expect, it, vi } from 'vitest'
import { TooltipProvider } from '../../components/tooltip'
import { createAppI18n } from '../../i18n'
import { DiffPanel } from './DiffPanel'

afterEach(() => {
  cleanup()
  localStorage.clear()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

it('highlights every matching substring and distinguishes the active result', async () => {
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
  const i18n = await createAppI18n('en-US')
  const { container } = render(<I18nextProvider i18n={i18n}><TooltipProvider>
    <DiffPanel files={[{ path: 'app.ts', type: 'M', add: 1, del: 0 }]} wide={false} onWideChange={() => {}}
      fallbackChangeRows={[{ old: null, next: 1, kind: 'add', code: 'const result = "target target";' }]}/>
  </TooltipProvider></I18nextProvider>)

  fireEvent.click(screen.getByRole('button', { name: 'Search diff' }))
  fireEvent.change(screen.getByRole('search').querySelector('input')!, { target: { value: 'target' } })

  expect(container.querySelectorAll('.diff-search-highlight')).toHaveLength(2)
  expect(container.querySelectorAll('.diff-search-current-highlight')).toHaveLength(1)

  fireEvent.click(screen.getByRole('button', { name: 'Next match' }))
  const matches = container.querySelectorAll('.diff-search-highlight')
  expect(matches[0].classList.contains('diff-search-current-highlight')).toBe(true)
})
