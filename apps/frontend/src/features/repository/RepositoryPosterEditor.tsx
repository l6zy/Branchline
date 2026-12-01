import { CalendarDays, ChevronDown, CircleDot, Clock3, Download, GitCommitHorizontal, LoaderCircle, Mountain, Shuffle, Sparkles } from 'lucide-react'
import { useIsPresent } from 'motion/react'
import { useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import { Button } from '../../components/Button'
import { CompactSelect } from '../../components/CompactSelect'
import { errorMessage, message, renderMessage, type UiMessage } from '../../i18n/messages'
import { useAppTranslation } from '../../i18n/useAppTranslation'
import { saveRepositoryPoster } from '../../repository'
import { coverPalettes, drawPosterCover, posterStyles, prepareArtCover, preparePosterCover, type CoverPalette, type PosterStyle } from './posters/posterCover'
import { posterSizes, renderPosterCover, type PosterSize } from './posters/renderPosterCover'
import { usePosterData } from './posters/usePosterData'

const styleIcons = { rhythm: CircleDot, calendar: CalendarDays, contributors: GitCommitHorizontal, terrain: Mountain, weekly: Clock3, art: Sparkles }

export function RepositoryPosterEditor({ repositoryPath, name, theme, loadingPreview }: {
  repositoryPath: string
  name: string
  theme: 'light' | 'dark'
  loadingPreview: ReactNode
}) {
  const { t, i18n } = useAppTranslation()
  const locale = i18n.resolvedLanguage ?? i18n.language
  const optionsId = useId()
  const styleGroup = useId()
  const isPresent = useIsPresent()
  const [style, setStyle] = useState<PosterStyle>('rhythm')
  const [artVariant, setArtVariant] = useState(0)
  const [palette, setPalette] = useState<CoverPalette>('auto')
  const [settingsOpen, setSettingsOpen] = useState(false)
  const [customTitle, setCustomTitle] = useState('')
  const [size, setSize] = useState<PosterSize>('print')
  const [saving, setSaving] = useState(false)
  const [saved, setSaved] = useState(false)
  const [saveError, setSaveError] = useState<UiMessage | null>(null)
  const [previewError, setPreviewError] = useState<UiMessage | null>(null)
  const { profile, retry } = usePosterData(repositoryPath)
  const pendingSave = useRef(false)
  const active = useRef(false)
  const canvasRef = useRef<HTMLCanvasElement>(null)
  const edition = palette === 'auto' ? (theme === 'dark' ? 'ink' : 'paper') : palette
  const title = (style === 'art' ? '' : customTitle.trim()) || name
  const emptyHistory = profile.status === 'error' && (
    (profile.error.kind === 'error' && profile.error.error.code === 'poster.empty') ||
    (profile.error.kind === 'translated' && profile.error.key === 'errors:poster.empty')
  )
  const dimensions = posterSizes[size]
  const sizeLabel = (value: PosterSize) => {
    const { width, height } = posterSizes[value]
    return `${width} × ${height} px`
  }

  const cover = useMemo(() => {
    if (style === 'art') {
      if (profile.status === 'ready') return prepareArtCover(profile.value, edition, artVariant, t)
      return emptyHistory ? prepareArtCover(null, edition, artVariant, t) : null
    }
    return profile.status === 'ready' ? preparePosterCover(profile.value, title, style, edition, locale, t) : null
  }, [profile, emptyHistory, title, style, edition, locale, artVariant, t])

  useLayoutEffect(() => {
    active.current = isPresent
    return () => { active.current = false }
  }, [isPresent])

  useLayoutEffect(() => {
    if (!cover || !canvasRef.current) return
    try {
      drawPosterCover(canvasRef.current, cover)
      setPreviewError(null)
    } catch {
      setPreviewError(message('errors:poster.renderFailed'))
    }
  }, [cover])

  const update = (apply: () => void) => {
    apply()
    setSaved(false)
    setSaveError(null)
  }

  const exportPoster = async () => {
    if (!cover || previewError || pendingSave.current) return
    pendingSave.current = true
    setSaving(true)
    setSaved(false)
    setSaveError(null)
    try {
      const bytes = await renderPosterCover(cover, dimensions)
      if (!active.current) return
      const didSave = await saveRepositoryPoster(bytes, `${name}-${style}.png`)
      if (active.current) setSaved(didSave)
    } catch (error) {
      if (active.current) setSaveError(errorMessage(error))
    } finally {
      pendingSave.current = false
      if (active.current) setSaving(false)
    }
  }

  const error = profile.status === 'error' && !cover ? profile.error : previewError

  return <>
    <div className="repository-poster-stage">
      {cover && <div className="repository-poster-sheet repository-poster-preview" hidden={Boolean(error)}>
        <canvas width="660" height="880" ref={canvasRef} role="img"
          aria-label={t('repository:posters.preview', { name: title, style: cover.copy.title })}/>
      </div>}
      {error ? <div className="repository-poster-state">
        <p role="alert">{renderMessage(error, t)}</p>
        {profile.status === 'error' && !cover && <Button onClick={retry}>{t('repository:retry')}</Button>}
      </div> : !cover && loadingPreview}
    </div>
    <aside className="repository-poster-controls">
      <div className="repository-poster-control-body">
        <fieldset className="repository-poster-styles" disabled={saving}>
          <legend>{t('repository:posters.template')}</legend>
          <div className="repository-poster-style-grid">
            {posterStyles.map(id => {
              const Icon = styleIcons[id]
              return <label key={id} className="repository-poster-style">
                <input type="radio" name={styleGroup} value={id} checked={style === id}
                  onChange={() => update(() => setStyle(id))}/>
                <span className="repository-poster-style-icon"><Icon size={17} aria-hidden="true"/></span>
                <strong>{t(`repository:posters.styles.${id}.name`)}</strong>
              </label>
            })}
          </div>
          <p className="repository-poster-style-description">{t(`repository:posters.styles.${style}.description`)}</p>
        </fieldset>
        {style === 'art' && <Button disabled={!cover || saving} onClick={() => update(() => setArtVariant(value => value + 1))}>
          <Shuffle size={15} aria-hidden="true"/>{t('repository:posters.newComposition')}
        </Button>}
        <div className="repository-poster-field">
          <span>{t('repository:posters.palette')}</span>
          <CompactSelect value={palette} ariaLabel={t('repository:posters.palette')} disabled={saving}
            options={coverPalettes.map(value => ({ value, label: t(`repository:posters.palettes.${value}`) }))}
            onChange={value => update(() => setPalette(value))}/>
        </div>
        <div className="repository-poster-options">
          <button type="button" className="repository-poster-options-toggle" aria-expanded={settingsOpen} aria-controls={optionsId}
            onClick={() => setSettingsOpen(value => !value)}>
            {t('repository:posters.settings')}<ChevronDown size={15} aria-hidden="true"/>
          </button>
          <div className="repository-poster-settings" id={optionsId} hidden={!settingsOpen}>
            {style !== 'art' && <label className="repository-poster-field">
              {t('repository:posters.customTitle')}
              <input type="text" value={customTitle} placeholder={name} maxLength={100} disabled={saving}
                onChange={event => update(() => setCustomTitle(event.currentTarget.value))}/>
            </label>}
            <div className="repository-poster-field">
              <span>{t('repository:posters.size')}</span>
              <CompactSelect value={size} ariaLabel={t('repository:posters.size')} disabled={saving}
                options={(Object.keys(posterSizes) as PosterSize[]).map(value => ({
                  value, label: `${t(`repository:posters.sizes.${value}`)} · ${sizeLabel(value)}`,
                }))}
                onChange={value => update(() => setSize(value))}/>
            </div>
          </div>
        </div>
      </div>
      <div className="repository-poster-export">
        {saveError && <p role="alert">{t('repository:posters.saveFailed')} {renderMessage(saveError, t)}</p>}
        {saved && <p role="status">{t('repository:posters.saved')}</p>}
        <Button variant="primary" disabled={!cover || Boolean(error) || saving} onClick={() => void exportPoster()}>
          {saving ? <LoaderCircle size={16} className="spin"/> : <Download size={16}/>}
          {t(saving ? 'repository:posters.saving' : 'repository:posters.export')}
        </Button>
        <span>{sizeLabel(size)}</span>
      </div>
    </aside>
  </>
}
