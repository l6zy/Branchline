import { drawAbstractArt, getArtParameters } from './drawAbstractArt'
import type { AppTranslator } from '../../../i18n/useAppTranslation'
import { millisecondsPerDay, commitKinds, type PosterProfile } from './posterProfile'

export const posterStyles = ['rhythm', 'calendar', 'contributors', 'terrain', 'weekly', 'art'] as const
export type PosterStyle = typeof posterStyles[number]
type DataStyle = Exclude<PosterStyle, 'art'>

export const coverPalettes = ['auto', 'paper', 'ink'] as const
export type CoverPalette = typeof coverPalettes[number]

const palettes = {
  rhythm: {
    paper: { paper: '#efe8da', ink: '#26352d', soft: '#516056', guide: '#c8c5b6', colors: ['#337355', '#be4c31', '#65558e', '#526477'] },
    ink: { paper: '#172c29', ink: '#f6eddb', soft: '#b0c1b5', guide: '#50645d', colors: ['#b6e079', '#f99b79', '#c5adf8', '#85a9a6'] },
  },
  calendar: {
    paper: { paper: '#edf1f8', ink: '#252c55', soft: '#515e81', guide: '#cbd4e7', colors: ['#333aa5', '#a83964', '#4d619b', '#687eae'] },
    ink: { paper: '#191c37', ink: '#eef0ff', soft: '#b6bede', guide: '#404970', colors: ['#a7b9ff', '#f5a9c9', '#a7a5de', '#899ad0'] },
  },
  contributors: {
    paper: { paper: '#f9ebe2', ink: '#442a32', soft: '#6f4954', guide: '#d9bfb9', colors: ['#aa3d4d', '#3e7180', '#7761a0', '#9b522c'] },
    ink: { paper: '#2c1d26', ink: '#fff0e6', soft: '#dac0ca', guide: '#5e4658', colors: ['#ff9ba7', '#8dd2d8', '#c9b3fc', '#ffc491'] },
  },
  terrain: {
    paper: { paper: '#f6eedf', ink: '#412d2d', soft: '#6f514a', guide: '#dfcebc', colors: ['#ab503d', '#cb822a', '#71577e', '#52766d'] },
    ink: { paper: '#2b2125', ink: '#fff1d9', soft: '#dbc0ae', guide: '#564149', colors: ['#ed856e', '#fac579', '#c6a2e3', '#83bca8'] },
  },
  weekly: {
    paper: { paper: '#e6f1ec', ink: '#183a39', soft: '#3f6460', guide: '#bfd3cb', colors: ['#23776b', '#b04e3d'] },
    ink: { paper: '#142b30', ink: '#e7f4ec', soft: '#b1cac4', guide: '#3b555b', colors: ['#83d9be', '#f3ac80'] },
  },
}

export function preparePosterCover(profile: PosterProfile, name: string, style: DataStyle, palette: Exclude<CoverPalette, 'auto'>, locale: string, t: AppTranslator) {
  const numbers = new Intl.NumberFormat(locale)
  return {
    profile, name, style, palette, locale,
    copy: {
      title: t(`repository:posters.styles.${style}.name`),
      dailyTotal: t('repository:posters.calendarTotal'),
      dailyPeak: t('repository:posters.calendarPeak'),
      dailyActive: t('repository:posters.calendarActive'),
      terrainScale: t('repository:posters.terrainScale'),
      weeklyTime: t('repository:posters.weeklyTime', { timeZone: profile.timeZone }),
      weeklyPeak: t('repository:posters.weeklyPeak'),
      topContributors: profile.tracks.length === profile.contributors ? t('repository:posters.contributors', {
        count: profile.contributors, total: numbers.format(profile.contributors),
      }) : t('repository:posters.topContributors', {
        shown: numbers.format(profile.tracks.length), total: numbers.format(profile.contributors),
      }),
      noContributors: t('repository:posters.noContributors'),
      total: t('repository:posters.commits', { count: profile.commits }),
      days: t('repository:posters.activeDays', { count: profile.activeDays, total: numbers.format(profile.activeDays) }),
      contributors: t('repository:posters.contributors', { count: profile.contributors, total: numbers.format(profile.contributors) }),
      categories: commitKinds.map(kind => t(`repository:posters.kinds.${kind}`)),
      sampled: profile.historyLimited ? t('repository:posters.profileSampled') : null,
    },
  }
}

export function prepareArtCover(profile: PosterProfile | null, palette: Exclude<CoverPalette, 'auto'>, variant: number, t: AppTranslator) {
  return {
    style: 'art' as const,
    palette,
    variant,
    parameters: getArtParameters(profile),
    copy: { title: t('repository:posters.styles.art.name') },
  }
}

export type PosterCover = ReturnType<typeof preparePosterCover> | ReturnType<typeof prepareArtCover>

function paintBranchlineIcon(context: CanvasRenderingContext2D | OffscreenCanvasRenderingContext2D, x: number, y: number, size: number, background: string, foreground: string) {
  const dot = (x: number, y: number, radius: number, color: string) => {
    context.beginPath()
    context.arc(x, y, radius, 0, Math.PI * 2)
    context.fillStyle = color
    context.fill()
  }
  context.save()
  context.translate(x, y)
  context.scale(size / 512, size / 512)
  context.fillStyle = background
  context.beginPath()
  context.roundRect(0, 0, 512, 512, 112)
  context.fill()
  context.strokeStyle = foreground
  context.lineWidth = 28
  context.lineCap = 'round'
  context.lineJoin = 'round'
  context.stroke(new Path2D('M310 112v288 M166 164v58c0 54 34 82 82 82h62'))
  dot(310, 112, 31, foreground)
  dot(166, 164, 31, foreground)
  dot(310, 304, 37, foreground)
  dot(310, 304, 19, background)
  dot(310, 400, 31, foreground)
  context.restore()
}

export function drawPosterCover(canvas: HTMLCanvasElement | OffscreenCanvas, cover: PosterCover) {
  const context = canvas.getContext('2d')
  if (!context || !('fillText' in context)) throw new Error('Canvas context unavailable')
  context.setTransform(canvas.width / 660, 0, 0, canvas.height / 880, 0, 0)
  if (cover.style === 'art') {
    const { paper, ink } = drawAbstractArt(context, cover.parameters, cover.palette, cover.variant)
    paintBranchlineIcon(context, 605, 840, 19, ink, paper)
    return
  }

  const { profile, name, style, palette, locale, copy } = cover
  const { paper, ink, soft, guide, colors } = palettes[style][palette]
  const left = 46
  const right = 614
  const width = right - left
  const numbers = new Intl.NumberFormat(locale)
  const dates = new Intl.DateTimeFormat(locale, { dateStyle: 'medium', timeZone: 'UTC' })
  const dateRange = (first: number, last: number) => first === last
    ? dates.format(first)
    : `${dates.format(first)}  →  ${dates.format(last)}`

  context.fillStyle = paper
  context.fillRect(0, 0, 660, 880)

  const text = (value: string, x: number, y: number, size: number, color: string,
    { align = 'left', font = 'system-ui, sans-serif', weight = 600, maxWidth = width }: {
      align?: CanvasTextAlign; font?: string; weight?: number; maxWidth?: number
    } = {}) => {
    context.textAlign = align
    context.font = `${weight} ${size}px ${font}`
    context.fillStyle = color
    context.fillText(value, x, y, maxWidth)
  }
  const rect = (x: number, y: number, w: number, h: number, color: string) => {
    context.fillStyle = color
    context.fillRect(x, y, w, h)
  }
  const rule = (y: number) => rect(left, y, width, 1, guide)
  const dot = (x: number, y: number, radius: number, color: string) => {
    context.beginPath()
    context.arc(x, y, radius, 0, Math.PI * 2)
    context.fillStyle = color
    context.fill()
  }

  rule(43)
  text(copy.title, left, 71, 18, soft)
  const wordmark = 'Branchline'
  context.font = '700 17px system-ui, sans-serif'
  const iconX = right - context.measureText(wordmark).width - 35
  // Use the branch and node geometry from the app icon with the poster palette.
  paintBranchlineIcon(context, iconX, 52, 27, colors[0], paper)
  text(wordmark, right, 71, 17, ink, { align: 'right', weight: 700 })

  const title = Array.from(name)
  const titleFont = style === 'calendar' || style === 'weekly' ? 'system-ui, sans-serif' : 'Georgia, serif'
  const titleSize = title.length > 14 ? 70 : (style === 'calendar' ? 82 : 97)
  context.font = `700 ${titleSize}px ${titleFont}`
  let split = title.length
  while (split > 1 && context.measureText(title.slice(0, split).join('')).width > width) split--
  if (split < title.length && !/\s/.test(title[split])) {
    let lastSpace = split - 1
    while (lastSpace > 0 && !/\s/.test(title[lastSpace])) lastSpace--
    if (lastSpace > 0) split = lastSpace
  }
  text(title.slice(0, split).join('').trimEnd(), left, 169, titleSize, ink, { font: titleFont, weight: 700 })
  if (split < title.length) {
    const remainder = Array.from(title.slice(split).join('').trimStart())
    context.font = `700 53px ${titleFont}`
    let secondLine = remainder.join('')
    if (context.measureText(secondLine).width > width) {
      do {
        remainder.pop()
        secondLine = remainder.join('') + '…'
      } while (context.measureText(secondLine).width > width)
    }
    text(secondLine, left, 225, 53, ink, { font: titleFont, weight: 700 })
  }

  if (style === 'calendar') {
    const start = profile.calendarStart
    const counts = profile.calendar
    const firstWeekday = (new Date(start).getUTCDay() + 6) % 7
    const weekday = new Intl.DateTimeFormat(locale, { weekday: 'short', timeZone: 'UTC' })
    const peak = Math.max(1, ...counts)
    const chartY = 324
    const cellWidth = 40
    const rowHeight = 17
    const accent = colors[0]
    const statsX = 422

    text(dateRange(start, profile.last), left, 268, 18, soft)
    rule(282)
    for (let col = 0; col < 7; col++) {
      const x = left + col * 48 + cellWidth / 2
      text(weekday.format(Date.UTC(2024, 0, 1 + col)), x, 308, 13, soft, { align: 'center', maxWidth: 47 })
    }
    counts.forEach((count, index) => {
      const slot = firstWeekday + index
      const row = Math.floor(slot / 7)
      const x = left + slot % 7 * 48
      const y = chartY + row * rowHeight
      rect(x, y, cellWidth, 13, guide)
      if (!count) return
      context.globalAlpha = 0.3 + 0.7 * Math.sqrt(count / peak)
      rect(x, y, cellWidth, 13, accent)
      context.globalAlpha = 1
    })
    const month = new Intl.DateTimeFormat(locale, { month: 'short', timeZone: 'UTC' })
    counts.forEach((_, index) => {
      const date = new Date(start + index * millisecondsPerDay)
      if (date.getUTCDate() !== 1) return
      const row = Math.floor((firstWeekday + index) / 7)
      text(month.format(date), statsX - 11, chartY + row * rowHeight + 11, 12, soft,
        { align: 'right', maxWidth: 26 })
    })
    rect(statsX, chartY, 1, 452, guide)
    const stats = [
      [counts.reduce((sum, count) => sum + count, 0), copy.dailyTotal],
      [counts.filter(Boolean).length, copy.dailyActive],
      [peak, copy.dailyPeak],
    ] as const
    stats.forEach(([count, label], index) => {
      const y = 390 + index * 126
      text(numbers.format(count), statsX + 19, y, 52, accent, { maxWidth: 173 })
      text(label, statsX + 19, y + 25, 15, soft, { maxWidth: 173 })
    })
    const legendLevels = [0, 0.42, 0.65, 0.82, 1]
    legendLevels.forEach((alpha, index) => {
      const x = statsX + 19 + index * 33
      rect(x, 734, 25, 13, guide)
      context.globalAlpha = alpha
      rect(x, 734, 25, 13, accent)
      context.globalAlpha = 1
    })
    text('0', statsX + 19, 768, 13, soft)
    text(numbers.format(peak), statsX + 176, 768, 13, soft, { align: 'right' })
    rule(795)
    if (copy.sampled) text(copy.sampled, left, 833, 15, soft)
    return
  }

  if (style === 'contributors') {
    const { tracks } = profile
    const chartLeft = 220
    const chartRight = 539
    const top = 326
    const bottom = 730
    const step = (chartRight - chartLeft) / profile.activity.length
    const peak = Math.max(1, ...tracks.flatMap(track => track.buckets))
    const rowHeight = (bottom - top) / Math.max(tracks.length, 1)

    text(copy.topContributors, left, 265, 19, colors[0])
    rule(282)
    if (tracks.length === 1) {
      const [track] = tracks
      const plotTop = 432
      const plotBottom = 707
      const plotWidth = width
      const bucketWidth = plotWidth / track.buckets.length
      const accent = colors[0]

      text(track.author, left, 365, 56, ink, { font: 'Georgia, serif', maxWidth: 431 })
      text(numbers.format(track.total), right, 350, 39, accent, { align: 'right', maxWidth: 110 })
      text(copy.total, right, 375, 14, soft, { align: 'right', maxWidth: 110 })
      const scale = (plotBottom - plotTop) / peak
      const ticks = Math.min(4, peak)
      for (let index = 0; index <= ticks; index++) {
        const count = Math.round(peak * index / ticks)
        rule(plotBottom - count * scale)
      }
      track.buckets.forEach((count, index) => {
        if (!count) return
        const x = left + bucketWidth * (index + 0.5)
        const height = count * scale
        const barWidth = Math.min(16, bucketWidth * 0.68)
        context.globalAlpha = 0.75
        rect(x - barWidth / 2, plotBottom - height, barWidth, height, accent)
        context.globalAlpha = 1
        dot(x, plotBottom - height, Math.min(4.5, bucketWidth * 0.36), accent)
      })
    } else {
      text(copy.total, right, 312, 13, soft, { align: 'right', maxWidth: 70 })
      const shortDate = new Intl.DateTimeFormat(locale, { month: 'short', year: 'numeric', timeZone: 'UTC' })
      const shortStart = shortDate.format(profile.first)
      const shortEnd = shortDate.format(profile.last)
      text(shortStart, chartLeft, 312, 13, soft)
      if (shortEnd !== shortStart) text(shortEnd, chartRight, 312, 13, soft, { align: 'right' })
      if (!tracks.length) text(copy.noContributors, 330, 502, 20, soft, { align: 'center' })
      tracks.forEach(({ author, total, buckets }, index) => {
        const y = top + index * rowHeight
        const baseline = y + rowHeight * 0.68
        const color = colors[index % colors.length]
        if (index % 2 === 0) {
          context.globalAlpha = 0.23
          rect(left, y, width, rowHeight, guide)
          context.globalAlpha = 1
        }
        dot(left + 13, baseline - 5, 4, color)
        context.font = '600 17px system-ui, sans-serif'
        const glyphs = Array.from(author)
        let name = author
        while (context.measureText(name).width > 132 && glyphs.length) {
          glyphs.pop()
          name = glyphs.join('') + '…'
        }
        text(name, left + 26, baseline, 17, ink, { maxWidth: 132 })
        text(numbers.format(total), right - 5, baseline, 23, ink, { align: 'right', maxWidth: 60 })
        rect(chartLeft, baseline, chartRight - chartLeft, 1, guide)
        buckets.forEach((count, bucket) => {
          if (!count) return
          const x = chartLeft + step * (bucket + 0.5)
          const height = 4 + Math.sqrt(count / peak) * Math.min(rowHeight * 0.43, 60)
          rect(x - 0.75, baseline - height, 1.5, height, color)
          dot(x, baseline - height, Math.min(3.3, step * 0.43), color)
        })
      })
    }
    rule(747)
    text(dateRange(profile.first, profile.last), left, 776, 16, soft)
    rule(795)
    text(`${numbers.format(profile.commits)} ${copy.total.toLocaleLowerCase(locale)}  ·  ${copy.days}`, left, 824, 15, soft)
    if (copy.sampled) text(copy.sampled, left, 849, 13, soft)
    return
  }

  if (style === 'terrain') {
    const sums = profile.activity.map(bucket => commitKinds.reduce((sum, kind) => sum + bucket[kind], 0))
    const peak = Math.max(1, ...sums)
    const center = 493
    const scale = 352 / peak
    const step = width / sums.length
    const pointX = (index: number) => left + step * (index + 0.5)
    const lower = sums.map(total => center + total * scale / 2)

    text(dateRange(profile.first, profile.last), left, 268, 18, soft)
    for (const y of [292, 359, 426, center, 560, 627, 694]) rule(y)
    commitKinds.forEach((kind, colorIndex) => {
      const upper = lower.map((y, index) => y - profile.activity[index][kind] * scale)
      context.beginPath()
      context.moveTo(left, center)
      upper.forEach((y, index) => context.lineTo(pointX(index), y))
      context.lineTo(right, center)
      for (let index = lower.length - 1; index >= 0; index--) context.lineTo(pointX(index), lower[index])
      context.closePath()
      context.fillStyle = colors[colorIndex]
      context.fill()
      upper.forEach((y, index) => { lower[index] = y })
    })

    text(copy.terrainScale, left, 719, 14, soft)
    commitKinds.forEach((kind, index) => {
      const x = left + index * width / commitKinds.length
      rect(x, 748, 9, 9, colors[index])
      text(copy.categories[index], x + 15, 757, 13, soft, { maxWidth: 120 })
      text(numbers.format(profile.totals[kind]), x, 793, 31, ink, { font: 'Georgia, serif', maxWidth: 128 })
    })
    rule(815)
    if (copy.sampled) text(copy.sampled, left, 844, 13, soft)
    return
  }

  if (style === 'weekly') {
    const chartLeft = 113
    const chartRight = 546
    const chartTop = 337
    const rowHeight = 49
    const columnWidth = (chartRight - chartLeft) / 24
    const weekday = new Intl.DateTimeFormat(locale, { weekday: 'short', timeZone: 'UTC' })
    const weekdays = profile.weekly.map((_, index) => weekday.format(Date.UTC(2024, 0, 1 + index)))
    const counts = profile.weekly.flat()
    const peak = Math.max(...counts)
    const peakIndex = counts.indexOf(peak)
    const hour = (value: number) => String(value).padStart(2, '0') + ':00'

    text(dateRange(profile.first, profile.last), left, 268, 18, soft, { maxWidth: 314 })
    text(copy.weeklyTime, right, 268, 13, soft, { align: 'right', maxWidth: 235 })
    rule(287)
    for (const value of [0, 4, 8, 12, 16, 20]) {
      const x = chartLeft + (value + 0.5) * columnWidth
      text(hour(value), x, 315, 12, soft, { align: 'center', maxWidth: 40 })
    }
    text(copy.total, right, 315, 13, soft, { align: 'right', maxWidth: 61 })
    profile.weekly.forEach((row, day) => {
      const y = chartTop + rowHeight * day
      const total = row.reduce((sum, count) => sum + count, 0)
      rule(y - 12)
      text(weekdays[day], left, y + 16, 14, soft, { maxWidth: 58 })
      text(numbers.format(total), right, y + 17, 20, ink, { align: 'right', maxWidth: 61 })
      row.forEach((count, value) => {
        const x = chartLeft + (value + 0.5) * columnWidth
        const radius = count ? 2.5 + 5.7 * Math.sqrt(count / peak) : 1.5
        const color = count === peak ? colors[1] : count ? colors[0] : guide
        dot(x, y + 11, radius, color)
      })
    })
    rule(chartTop + rowHeight * profile.weekly.length - 12)
    text(copy.weeklyPeak, left, 724, 15, soft)
    text(`${weekdays[Math.floor(peakIndex / 24)]} · ${hour(peakIndex % 24)}`, left, 775, 38, colors[1], { maxWidth: 375 })
    text(numbers.format(peak), right, 775, 38, ink, { align: 'right', maxWidth: 150 })
    rule(805)
    if (copy.sampled) text(copy.sampled, left, 837, 13, soft)
    return
  }

  const centerX = 330
  const centerY = 458
  const inner = 99
  const chartDepth = 124
  const startAngle = Math.PI * 0.67
  const endAngle = Math.PI * 2.33
  const step = (endAngle - startAngle) / profile.activity.length
  const peak = Math.max(1, ...profile.activity.map(counts => commitKinds.reduce((sum, kind) => sum + counts[kind], 0)))
  for (const radius of [inner, inner + chartDepth / 3, inner + chartDepth * 2 / 3, inner + chartDepth]) {
    context.beginPath()
    context.arc(centerX, centerY, radius, startAngle, endAngle)
    context.strokeStyle = guide
    context.lineWidth = 1
    context.stroke()
  }
  const point = (angle: number, radius: number) => [centerX + Math.cos(angle) * radius, centerY + Math.sin(angle) * radius] as const
  for (const [index, counts] of profile.activity.entries()) {
    const angle = startAngle + step * (index + 0.5)
    const total = commitKinds.reduce((sum, kind) => sum + counts[kind], 0)
    context.beginPath()
    context.arc(...point(angle, inner - 9), 1.7, 0, Math.PI * 2)
    context.fillStyle = total ? soft : guide
    context.fill()
    if (!total) continue
    const halfWidth = Math.min(step * 0.37, 0.032)
    // Keep single-commit intervals visible when one burst dominates the history.
    const length = 12 + (chartDepth - 12) * Math.sqrt(total / peak)
    let radius = inner
    commitKinds.forEach((kind, colorIndex) => {
      if (!counts[kind]) return
      const outer = radius + length * counts[kind] / total
      context.beginPath()
      context.arc(centerX, centerY, outer, angle - halfWidth, angle + halfWidth)
      context.arc(centerX, centerY, radius, angle + halfWidth, angle - halfWidth, true)
      context.closePath()
      context.fillStyle = colors[colorIndex]
      context.fill()
      radius = outer
    })
  }

  text(numbers.format(profile.commits), centerX, centerY + 12, 51, ink, { align: 'center', font: 'Georgia, serif', maxWidth: 160 })
  text(copy.total, centerX, centerY + 43, 17, soft, { align: 'center', maxWidth: 134 })
  text(dateRange(profile.first, profile.last), centerX, 676, 17, soft, { align: 'center' })

  rule(701)
  commitKinds.forEach((kind, index) => {
    const x = left + index * width / commitKinds.length
    context.fillStyle = colors[index]
    context.fillRect(x, 723, 11, 11)
    text(copy.categories[index], x + 17, 734, 15, soft, { maxWidth: 113 })
    text(numbers.format(profile.totals[kind]), x, 771, 30, ink, { font: 'Georgia, serif', maxWidth: 128 })
  })
  rule(795)
  text(`${copy.days}  ·  ${copy.contributors}`, left, 824, 15, soft)
  if (copy.sampled) text(copy.sampled, left, 849, 13, soft)
}
