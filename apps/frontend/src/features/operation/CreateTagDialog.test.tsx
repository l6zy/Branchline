// @vitest-environment jsdom
import { cleanup, fireEvent, screen, waitFor } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { renderLocalized } from '../../test/renderLocalized'
import { CreateTagDialog } from './CreateTagDialog'

afterEach(() => { cleanup(); localStorage.clear() })

it('shows the target commit and submits a trimmed tag name', async () => {
  const onCreate = vi.fn().mockResolvedValue(undefined)
  const onClose = vi.fn()
  await renderLocalized(<CreateTagDialog open commit={{ id: '1234567890abcdef', title: 'Release candidate' }} onClose={onClose} onCreate={onCreate}/>, 'en-US')

  expect(screen.getByRole('dialog', { name: 'Create tag' })).toBeTruthy()
  expect(document.querySelector('.cherry-pick-commit-summary code')?.textContent).toBe('1234567890abcdef')
  fireEvent.change(screen.getByRole('textbox', { name: 'Tag name' }), { target: { value: ' v1.2.0 ' } })
  fireEvent.click(screen.getByRole('button', { name: 'Create tag' }))

  await waitFor(() => expect(onCreate).toHaveBeenCalledWith('v1.2.0'))
  expect(onClose).toHaveBeenCalledOnce()
})

it('disables creation until a tag name is entered', async () => {
  await renderLocalized(<CreateTagDialog open commit={{ id: '12345678', title: 'Release candidate' }} onClose={vi.fn()} onCreate={vi.fn()}/>, 'en-US')
  expect(screen.getByRole('button', { name: 'Create tag' })).toHaveProperty('disabled', true)
})
