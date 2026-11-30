// @vitest-environment jsdom
import { act, cleanup, fireEvent, render as renderUi, screen } from '@testing-library/react'
import { I18nextProvider } from 'react-i18next'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { TooltipProvider } from '../../components/tooltip'
import { createAppI18n } from '../../i18n'
import { DiffPanel } from './DiffPanel'

afterEach(() => { cleanup(); localStorage.clear() })

beforeEach(() => {
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => { callback(0); return 1 })
  vi.stubGlobal('cancelAnimationFrame', () => {})
})

function pointerEvent(type: string, pointerId: number, clientX: number) {
  const event = new Event(type, { bubbles: true })
  Object.defineProperties(event, {
    pointerId: { value: pointerId },
    clientX: { value: clientX },
  })
  return event
}

describe('DiffPanel file-list resizer', () => {
  it('updates and persists the width when dragged', async () => {
    const i18n = await createAppI18n('en-US')
    renderUi(<I18nextProvider i18n={i18n}><TooltipProvider><DiffPanel files={[]} wide={false} onWideChange={() => {}}/></TooltipProvider></I18nextProvider>)
    const separator = screen.getByRole('separator', { name: 'Resize file list' })

    fireEvent(separator, pointerEvent('pointerdown', 1, 100))
    act(() => { window.dispatchEvent(pointerEvent('pointermove', 1, 140)) })

    expect(separator.getAttribute('aria-valuenow')).toBe('245')
    expect(localStorage.getItem('branchline.diffFileListWidth.v1')).toBe('245')

    act(() => { window.dispatchEvent(pointerEvent('pointerup', 1, 140)) })
  })

  it('supports keyboard resizing and stores the updated width', async () => {
    const i18n = await createAppI18n('en-US')
    renderUi(<I18nextProvider i18n={i18n}><TooltipProvider><DiffPanel files={[]} wide={false} onWideChange={() => {}}/></TooltipProvider></I18nextProvider>)
    const separator = screen.getByRole('separator', { name: 'Resize file list' })

    fireEvent.keyDown(separator, { key: 'ArrowRight' })

    expect(separator.getAttribute('aria-valuenow')).toBe('217')
    expect(localStorage.getItem('branchline.diffFileListWidth.v1')).toBe('217')
  })
})
