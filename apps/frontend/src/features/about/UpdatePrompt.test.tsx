// @vitest-environment jsdom
import { cleanup, fireEvent, screen } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { renderLocalized } from '../../test/renderLocalized'
import { UpdatePrompt } from './UpdatePrompt'

const { openUrl } = vi.hoisted(() => ({ openUrl: vi.fn().mockResolvedValue(undefined) }))
vi.mock('@tauri-apps/plugin-opener', () => ({ openUrl }))

afterEach(() => { cleanup(); vi.clearAllMocks() })

describe('update prompt', () => {
  it('offers the release page and lets the user ignore the available version', async () => {
    const onClose = vi.fn()
    const onIgnore = vi.fn()
    await renderLocalized(<UpdatePrompt open update={{ version: '0.8.0', url: 'https://github.com/l6zy/Branchline/releases/tag/v0.8.0' }} onClose={onClose} onIgnore={onIgnore} />, 'en-US')

    expect(screen.getByRole('dialog', { name: 'A new version is available' })).toBeTruthy()
    expect(screen.getByText('Branchline 0.8.0 is ready to download.')).toBeTruthy()
    fireEvent.click(screen.getByRole('button', { name: 'View release' }))
    fireEvent.click(screen.getByRole('button', { name: 'Ignore this update' }))

    expect(openUrl).toHaveBeenCalledWith('https://github.com/l6zy/Branchline/releases/tag/v0.8.0')
    expect(onIgnore).toHaveBeenCalledOnce()
  })
})
