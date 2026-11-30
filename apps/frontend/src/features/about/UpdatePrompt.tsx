import { ArrowUpCircle, ExternalLink, X } from 'lucide-react'
import { openUrl } from '@tauri-apps/plugin-opener'
import { Button } from '../../components/Button'
import { AnimatedModal, isMotionBackdropTarget } from '../../components/motion/Motion'
import { useAppTranslation } from '../../i18n/useAppTranslation'
import type { AvailableUpdate } from '../../updateCheck'

type UpdatePromptProps = {
  open: boolean
  update: AvailableUpdate
  onClose: () => void
  onIgnore: () => void
}

export function UpdatePrompt({ open, update, onClose, onIgnore }: UpdatePromptProps) {
  const { t } = useAppTranslation()

  return <AnimatedModal open={open} className="modal-backdrop update-prompt-backdrop" onPointerDown={(event) => { if (isMotionBackdropTarget(event)) onClose() }}>
    {open && <section className="update-prompt-dialog" role="dialog" aria-modal="true" aria-labelledby="update-prompt-title" onPointerDown={(event) => event.stopPropagation()}>
      <header className="update-prompt-heading">
        <span className="update-prompt-icon"><ArrowUpCircle size={22}/></span>
        <div>
          <span className="eyebrow">{t('about:updatePromptEyebrow')}</span>
          <h2 id="update-prompt-title">{t('about:updatePromptTitle')}</h2>
        </div>
        <Button variant="icon" onClick={onClose} tooltip={t('about:close')} aria-label={t('about:close')}><X size={17}/></Button>
      </header>
      <div className="update-prompt-body">
        <p>{t('about:updatePromptDescription', { version: update.version })}</p>
        <div className="update-prompt-version"><span>{t('about:version')}</span><code>{update.version}</code></div>
        <div className="update-prompt-actions">
          <Button variant="secondary" onClick={onIgnore}>{t('about:updatePromptIgnore')}</Button>
          <Button variant="primary" onClick={() => { void openUrl(update.url).catch(() => undefined) }}><ExternalLink size={14}/>{t('about:updatePromptRelease')}</Button>
        </div>
      </div>
    </section>}
  </AnimatedModal>
}
