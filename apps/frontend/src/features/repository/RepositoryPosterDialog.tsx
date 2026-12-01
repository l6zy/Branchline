import { Image, X } from 'lucide-react'
import { lazy, Suspense, useId, useLayoutEffect, useRef, type KeyboardEvent, type ReactNode, type RefObject } from 'react'
import { Button } from '../../components/Button'
import { AnimatedModal, isMotionBackdropTarget } from '../../components/motion/Motion'
import { useAppTranslation } from '../../i18n/useAppTranslation'
import './posters/posterDialog.css'

const PosterEditor = lazy(async () => ({ default: (await import('./RepositoryPosterEditor')).RepositoryPosterEditor }))

type Props = {
  open: boolean
  repositoryPath: string
  name: string
  theme: 'light' | 'dark'
  triggerRef: RefObject<HTMLButtonElement>
  onClose: () => void
}

export function RepositoryPosterDialog({ open, repositoryPath, name, theme, triggerRef, onClose }: Props) {
  const { t } = useAppTranslation()
  const loadingPreview = <div className="repository-poster-sheet repository-poster-loading" role="status">
    <div className="repository-poster-placeholder" aria-hidden="true">
      <span/><span/><span/><span/>
    </div>
    <span>{t('repository:posters.loading')}</span>
  </div>

  return <AnimatedModal open={open} onPointerDown={event => { if (isMotionBackdropTarget(event)) onClose() }}>
    <PosterDialogSurface name={name} triggerRef={triggerRef} onClose={onClose}>
      <Suspense fallback={<>
        <div className="repository-poster-stage">{loadingPreview}</div>
        <aside className="repository-poster-controls" aria-hidden="true">
          <div className="repository-poster-control-body repository-poster-controls-placeholder">
            <span/><span/><span/><span/>
          </div>
          <div className="repository-poster-export"><span/></div>
        </aside>
      </>}>
        <PosterEditor repositoryPath={repositoryPath} name={name} theme={theme} loadingPreview={loadingPreview}/>
      </Suspense>
    </PosterDialogSurface>
  </AnimatedModal>
}

function PosterDialogSurface({ name, triggerRef, onClose, children }: Pick<Props, 'name' | 'triggerRef' | 'onClose'> & { children: ReactNode }) {
  const { t } = useAppTranslation()
  const titleId = useId()
  const closeRef = useRef<HTMLButtonElement>(null)

  useLayoutEffect(() => {
    const trigger = triggerRef.current
    const shell = trigger?.closest<HTMLElement>('.app-shell')
    const wasInert = shell?.hasAttribute('inert') ?? false
    shell?.setAttribute('inert', '')
    closeRef.current?.focus()
    return () => {
      if (!wasInert) shell?.removeAttribute('inert')
      if (trigger?.isConnected) trigger.focus()
    }
  }, [triggerRef])

  const handleKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    event.stopPropagation()
    if (event.key === 'Escape') onClose()
    if (event.key !== 'Tab') return
    const controls = Array.from(event.currentTarget.querySelectorAll<HTMLElement>(
      'button:enabled:not([tabindex="-1"]), input:enabled:not([type="radio"]), input[type="radio"]:checked:enabled',
    )).filter(control => !control.closest('[hidden], [inert]'))
    const first = controls[0]
    const last = controls[controls.length - 1]
    if ((event.shiftKey && document.activeElement === first) || (!event.shiftKey && document.activeElement === last)) {
      event.preventDefault()
      const next = event.shiftKey ? last : first
      next?.focus()
    }
  }

  return <section className="repository-poster-dialog" role="dialog" aria-modal="true" aria-labelledby={titleId} onKeyDown={handleKeyDown}>
    <header className="repository-poster-heading">
      <Image size={19} aria-hidden="true"/>
      <div><h2 id={titleId}>{t('repository:posters.title')}</h2><span>{name}</span></div>
      <Button ref={closeRef} variant="icon" tooltip={t('repository:close')} aria-label={t('repository:close')} onClick={onClose}><X size={17}/></Button>
    </header>
    <div className="repository-poster-content">{children}</div>
  </section>
}
