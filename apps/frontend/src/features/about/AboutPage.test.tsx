// @vitest-environment jsdom
import { cleanup, fireEvent, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { renderLocalized } from '../../test/renderLocalized'
import { AboutPage } from './AboutPage'

const { openUrl } = vi.hoisted(() => ({ openUrl: vi.fn().mockResolvedValue(undefined) }))
vi.mock('@tauri-apps/plugin-opener', () => ({ openUrl }))

afterEach(() => { cleanup(); vi.clearAllMocks() })

describe('about page', () => {
  it('shows app information and opens the project and release pages', async () => {
    await renderLocalized(<AboutPage open version="0.7.0" availableUpdate={null} updateState="idle" onClose={vi.fn()} onCheckForUpdate={vi.fn()} />, 'en-US')

    expect(screen.getByRole('dialog', { name: 'Branchline' })).toBeTruthy()
    expect(screen.getByText('Version')).toBeTruthy()
    expect(screen.getByText('0.7.0')).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: 'Project website' }))
    fireEvent.click(screen.getByRole('button', { name: 'Releases' }))

    expect(openUrl).toHaveBeenNthCalledWith(1, 'https://github.com/l6zy/Branchline')
    expect(openUrl).toHaveBeenNthCalledWith(2, 'https://github.com/l6zy/Branchline/releases')
  })

  it('runs a manual update check and opens an available release', async () => {
    const onCheckForUpdate = vi.fn()
    await renderLocalized(<AboutPage open version="0.7.0" availableUpdate={null} updateState="idle" onClose={vi.fn()} onCheckForUpdate={onCheckForUpdate} />, 'en-US')

    expect(onCheckForUpdate).toHaveBeenCalledOnce()
    fireEvent.click(screen.getByRole('button', { name: 'Check for updates' }))
    expect(onCheckForUpdate).toHaveBeenCalledTimes(2)

    cleanup()
    await renderLocalized(<AboutPage open version="0.7.0" availableUpdate={{ version: '0.8.0', url: 'https://github.com/l6zy/Branchline/releases/tag/v0.8.0' }} updateState="current" onClose={vi.fn()} onCheckForUpdate={vi.fn()} />, 'en-US')
    fireEvent.click(screen.getByRole('button', { name: 'View update' }))
    expect(openUrl).toHaveBeenCalledWith('https://github.com/l6zy/Branchline/releases/tag/v0.8.0')
  })
})
