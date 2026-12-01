import { Image } from 'lucide-react'
import { useRef, useState } from 'react'
import { Button } from '../../components/Button'
import { useAppTranslation } from '../../i18n/useAppTranslation'
import { isTauriRuntime } from '../../repository'

import { RepositoryPosterDialog } from './RepositoryPosterDialog'

export function RepositoryPosterButton({ path, name, theme, sidebar = false, disabled = false }: {
  path: string
  name: string
  theme: 'light' | 'dark'
  sidebar?: boolean
  disabled?: boolean
}) {
  const { t } = useAppTranslation()
  const triggerRef = useRef<HTMLButtonElement>(null)
  const [open, setOpen] = useState(false)

  if (!isTauriRuntime()) return null

  return <>
    <Button ref={triggerRef} type="button" className={sidebar ? 'sidebar-poster-action' : undefined}
      size={sidebar ? 'compact' : undefined} disabled={disabled} aria-haspopup="dialog"
      aria-label={sidebar ? t('repository:posters.title') : undefined} onClick={() => setOpen(true)}>
      <Image size={sidebar ? 16 : 14} aria-hidden="true"/>
      <span>{t(sidebar ? 'repository:posters.shortTitle' : 'repository:posters.open')}</span>
    </Button>
    <RepositoryPosterDialog open={open} repositoryPath={path} name={name} theme={theme} triggerRef={triggerRef} onClose={() => setOpen(false)}/>
  </>
}
