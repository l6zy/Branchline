import { ExternalLink, Github, RefreshCw, X } from 'lucide-react'
import { openUrl } from '@tauri-apps/plugin-opener'
import { useEffect, useRef } from 'react'
import { Button } from '../../components/Button'
import { AnimatedModal, isMotionBackdropTarget } from '../../components/motion/Motion'
import type { AvailableUpdate } from '../../updateCheck'
import { useAppTranslation } from '../../i18n/useAppTranslation'

const projectUrl = 'https://github.com/l6zy/Branchline'
const releasesUrl = `${projectUrl}/releases`

export type AboutUpdateState = 'idle' | 'checking' | 'current' | 'error'

type AboutPageProps = {
  open: boolean
  version: string
  availableUpdate: AvailableUpdate | null
  updateState: AboutUpdateState
  onClose: () => void
  onCheckForUpdate: () => void
}

export function AboutPage({ open, version, availableUpdate, updateState, onClose, onCheckForUpdate }: AboutPageProps) {
  const { t } = useAppTranslation()
  const wasOpen = useRef(false)
  useEffect(() => {
    if (open && !wasOpen.current) onCheckForUpdate()
    wasOpen.current = open
  }, [onCheckForUpdate, open])

  const updateStatus = updateState === 'checking'
    ? t('about:checking')
    : availableUpdate
      ? t('about:updateAvailable', { version: availableUpdate.version })
      : updateState === 'current'
        ? t('about:latest')
        : updateState === 'error'
          ? t('about:checkFailed')
          : t('about:notChecked')

  return <AnimatedModal open={open} className="modal-backdrop about-backdrop" onPointerDown={(event) => { if (isMotionBackdropTarget(event)) onClose() }}>
    {open && <section className="about-dialog" role="dialog" aria-modal="true" aria-labelledby="about-title" onPointerDown={(event) => event.stopPropagation()}>
      <header className="about-dialog-heading">
        <span className="about-dialog-icon"><img src="/app-icon.svg" alt="" aria-hidden="true" /></span>
        <div>
          <span className="eyebrow">{t('about:eyebrow')}</span>
          <h2 id="about-title">{t('about:name')}</h2>
        </div>
        <Button variant="icon" onClick={onClose} tooltip={t('about:close')} aria-label={t('about:close')}><X size={17}/></Button>
      </header>
      <div className="about-dialog-body">
        <p className="about-dialog-description">{t('about:description')}</p>
        <div className="about-dialog-version"><span>{t('about:version')}</span><code>{version || '—'}</code></div>
        <div className="about-dialog-update">
          <div className="about-dialog-update-copy"><strong>{t('about:update')}</strong><span className={updateState === 'error' ? 'error' : availableUpdate ? 'available' : ''}>{availableUpdate && <i aria-hidden="true"/>}{updateStatus}</span></div>
          <div className="about-dialog-update-actions">
            {availableUpdate && <Button variant="icon" onClick={() => { void openUrl(availableUpdate.url).catch(() => undefined) }} tooltip={t('about:viewUpdate')} aria-label={t('about:viewUpdate')}><ExternalLink size={15}/></Button>}
            <Button variant="icon" onClick={onCheckForUpdate} disabled={updateState === 'checking'} tooltip={t('about:refresh')} aria-label={t('about:refresh')}><RefreshCw size={15} className={updateState === 'checking' ? 'spin' : ''}/></Button>
          </div>
        </div>
        <div className="about-dialog-actions">
          <Button variant="secondary" onClick={() => { void openUrl(projectUrl).catch(() => undefined) }}><Github size={14}/>{t('about:project')}</Button>
          <Button variant="secondary" onClick={() => { void openUrl(releasesUrl).catch(() => undefined) }}><ExternalLink size={14}/>{t('about:releases')}</Button>
        </div>
      </div>
    </section>}
  </AnimatedModal>
}
