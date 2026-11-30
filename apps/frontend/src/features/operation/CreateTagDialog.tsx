import { useEffect, useRef, useState } from 'react'
import { Tag, X } from 'lucide-react'
import { Button } from '../../components/Button'
import { AnimatedModal, isMotionBackdropTarget } from '../../components/motion/Motion'
import { useAppTranslation } from '../../i18n/useAppTranslation'

type CreateTagDialogProps = {
  open: boolean
  commit: { id: string; title: string }
  onClose: () => void
  onCreate: (name: string) => Promise<void>
}

export function CreateTagDialog({ open, commit, onClose, onCreate }: CreateTagDialogProps) {
  const { t } = useAppTranslation()
  const [name, setName] = useState('')
  const [submitting, setSubmitting] = useState(false)
  const inputRef = useRef<HTMLInputElement>(null)

  useEffect(() => {
    if (!open) return
    setName('')
    setSubmitting(false)
    requestAnimationFrame(() => inputRef.current?.focus())
  }, [open, commit.id])

  useEffect(() => {
    if (!open) return
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape' && !submitting) onClose()
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [onClose, open, submitting])

  const submit = async () => {
    const tagName = name.trim()
    if (!tagName || submitting) return
    setSubmitting(true)
    try {
      await onCreate(tagName)
      onClose()
    } finally {
      setSubmitting(false)
    }
  }

  return <AnimatedModal open={open} className="modal-backdrop" onPointerDown={(event) => { if (isMotionBackdropTarget(event) && !submitting) onClose() }}>
    <section className="branch-dialog create-tag-dialog" role="dialog" aria-modal="true" aria-labelledby="create-tag-title" onPointerDown={(event) => event.stopPropagation()}>
      <div className="branch-dialog-heading"><span className="branch-dialog-icon"><Tag size={18}/></span><div><h2 id="create-tag-title">{t('operations:tag.title')}</h2><p>{t('operations:tag.description')}</p></div><Button variant="icon" onClick={onClose} disabled={submitting} tooltip={t('operations:close')} aria-label={t('operations:close')}><X size={17}/></Button></div>
      <form onSubmit={(event) => { event.preventDefault(); void submit() }}>
        <div className="cherry-pick-commit-summary"><strong>{commit.title}</strong><code>{commit.id}</code></div>
        <label htmlFor="new-tag-name">{t('operations:tag.name')}</label>
        <div className="branch-name-input"><Tag size={15}/><input ref={inputRef} id="new-tag-name" value={name} onChange={(event) => setName(event.target.value)} placeholder={t('operations:tag.placeholder')} autoComplete="off" spellCheck={false}/></div>
        <div className="branch-dialog-hint">{t('operations:tag.hint')}</div>
        <div className="branch-dialog-actions"><Button type="button" variant="secondary" onClick={onClose} disabled={submitting}>{t('common:cancel')}</Button><Button type="submit" variant="primary" disabled={!name.trim() || submitting}><Tag size={14}/>{submitting ? t('operations:tag.creating') : t('operations:tag.create')}</Button></div>
      </form>
    </section>
  </AnimatedModal>
}
