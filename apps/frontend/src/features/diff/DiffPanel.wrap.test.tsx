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

it('jumps to successive visual positions within the same wrapped diff line', async () => {
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
  localStorage.setItem('branchline.diffWrap.v1', 'true')
  const i18n = await createAppI18n('en-US')
  const { container } = render(<I18nextProvider i18n={i18n}><TooltipProvider>
    <DiffPanel files={[{ path: 'min.js', type: 'M', add: 1, del: 0 }]} wide={false} onWideChange={() => {}}
      fallbackChangeRows={[{ old: null, next: 1, kind: 'add', code: 'const İ = 0; let first = 1; let second = 2;' }]}/>
  </TooltipProvider></I18nextProvider>)
  const pane = container.querySelector<HTMLDivElement>('.unified-diff-pane')!
  Object.defineProperties(pane, { clientHeight: { value: 200 }, scrollHeight: { value: 1200 } })
  pane.scrollTo = vi.fn()
  const createRange = document.createRange.bind(document)
  vi.spyOn(document, 'createRange').mockImplementation(() => {
    const range = createRange()
    Object.defineProperty(range, 'getBoundingClientRect', {
      value: () => {
        expect(range.startContainer.textContent).toBe('let')
        expect(range.startOffset).toBe(0)
        const token = range.startContainer.parentElement?.closest('.token')
        const first = token?.nextSibling?.nextSibling?.textContent === 'first'
        return new DOMRect(30, (first ? 370 : 920) - pane.scrollTop, 7, 20)
      },
    })
    return range
  })

  fireEvent.click(screen.getByRole('button', { name: 'Search diff' }))
  const search = screen.getByRole('search').querySelector('input')!
  fireEvent.change(search, { target: { value: 'LET' } })
  fireEvent.keyDown(search, { key: 'Enter' })
  expect(pane.scrollTop).toBe(280)
  fireEvent.keyDown(search, { key: 'Enter' })
  expect(pane.scrollTop).toBe(830)
  fireEvent.keyDown(search, { key: 'Enter', shiftKey: true })
  expect(pane.scrollTop).toBe(280)
})

it('sizes wrapped overview markers using the rendered rows inside the scroller', async () => {
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(function (this: HTMLElement) {
    if (this.classList.contains('code-row')) return this.classList.contains('add') ? 1200 : 300
    return 0
  })
  localStorage.setItem('branchline.diffWrap.v1', 'true')
  const i18n = await createAppI18n('en-US')
  const { container } = render(<I18nextProvider i18n={i18n}><TooltipProvider>
    <DiffPanel files={[{ path: 'min.js', type: 'M', add: 1, del: 1 }]} wide={false} onWideChange={() => {}}
      fallbackChangeRows={[
        { old: 1, next: null, kind: 'del', code: 'old content' },
        { old: null, next: 1, kind: 'add', code: 'new content' },
      ]}/>
  </TooltipProvider></I18nextProvider>)

  const markerHeights = [...container.querySelectorAll<HTMLElement>('.diff-overview-marker')]
    .map((marker) => marker.style.height)
  expect(markerHeights).toEqual(['20%', '80%'])
})

it('automatically reveals an inline change farther down a wrapped row', async () => {
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
  vi.spyOn(HTMLElement.prototype, 'clientHeight', 'get').mockReturnValue(200)
  vi.spyOn(HTMLElement.prototype, 'scrollHeight', 'get').mockReturnValue(1200)
  vi.spyOn(HTMLElement.prototype, 'getClientRects').mockImplementation(function (this: HTMLElement) {
    const rects = this.classList.contains('diff-inline-change') ? [new DOMRect(0, 540, 40, 20)] : []
    return Object.assign(rects, { item: (index: number) => rects[index] ?? null })
  })
  localStorage.setItem('branchline.diffWrap.v1', 'true')
  localStorage.setItem('branchline.diffScope.v1', '"file"')
  const i18n = await createAppI18n('en-US')
  const { container } = render(<I18nextProvider i18n={i18n}><TooltipProvider>
    <DiffPanel files={[{ path: 'min.js', type: 'M', add: 1, del: 1 }]} wide={false} onWideChange={() => {}}
      fallbackChangeRows={[
        { old: 1, next: null, kind: 'del', code: 'const count = 100;' },
        { old: null, next: 1, kind: 'add', code: 'const count = 200;' },
      ]}/>
  </TooltipProvider></I18nextProvider>)

  expect(container.querySelector('.unified-diff-pane')?.scrollTop).toBe(450)
})
