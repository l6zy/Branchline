import type { PosterProfile } from './posterProfile'

type Context = CanvasRenderingContext2D | OffscreenCanvasRenderingContext2D
type ArtParameters = {
  density: number
  balance: number
  gesture: number
  tone: number
  composition: number
  spread: number
  mass: number
  fragmentation: number
}

const width = 588
const height = 792
const palettes = [
  { paper: ['#f6eee0', '#e8d8c4'], ink: ['#151729', '#222442'], deep: '#242b5f', cool: '#485bc1', warm: '#ec7966', gold: '#f2bc67', light: '#b8ded4' },
  { paper: ['#f0e9d9', '#dbd9c1'], ink: ['#151c1a', '#243930'], deep: '#203e36', cool: '#397b72', warm: '#d6594a', gold: '#edac5b', light: '#e7dbac' },
  { paper: ['#f4e9e5', '#e9d0c9'], ink: ['#231a2a', '#402a45'], deep: '#432644', cool: '#936097', warm: '#ec8b7e', gold: '#ecbc70', light: '#b7cbef' },
] as const
type Colors = typeof palettes[number]

export function getArtParameters(profile: PosterProfile | null): ArtParameters {
  if (!profile) {
    return { density: .35, balance: .5, gesture: .2, tone: .42, composition: 0, spread: .5, mass: .5, fragmentation: .5 }
  }

  const groups = profile.tree ?? []
  const files = groups.reduce((sum, group) => sum + group.files, 0)
  const concentration = groups.reduce((sum, group) => {
    const parts = group.children.length ? group.children : [group]
    return parts.reduce((total, part) => total + (part.files / Math.max(1, files)) ** 2, sum)
  }, 0)
  const participation = Math.log1p(profile.contributors) / Math.log(40)
  const variation = 1 - Math.max(...Object.values(profile.totals)) / Math.max(1, profile.commits)
  const density = Math.min(1, Math.log1p(profile.commits + files) / 10)
  const balance = (1 - concentration + variation + Math.min(1, participation)) / 3
  const gesture = (1 + Math.sin(6 * density + 9 * balance + 5 * participation)) / 2
  const tone = density * .31 + balance * .49 + variation * .2

  let composition = Math.floor(gesture * compositions.length)
  let spread = .5
  let mass = .5
  let fragmentation = .5
  if (profile.content) {
    const { source, webSource = 0, nativeSource = 0, documents, media, config, other, small, medium, large } = profile.content
    const files = source + documents + media + config + other
    if (files) {
      const generalSource = source - webSource - nativeSource
      const distribution = [generalSource, webSource, nativeSource, documents, media, config, other]
      const weights = [.42, .24, 2.2, 1.55, 2.55, 3.28, 2.05]
      const weightedTypes = distribution.reduce((sum, count, index) => sum + count * weights[index], 0)
      const concentration = distribution.reduce((sum, count) => sum + (count / files) ** 2, 0)
      composition = Math.floor(gesture * .65 + weightedTypes / files)
      spread = .18 + (1 - concentration) * .75 + (documents + media) / files * .19
      // Unknown sizes contribute the same neutral weight as a missing tree.
      mass += (large - small) * .5 / files
      fragmentation += (small * .5 - medium * .1 - large * .5) / files
    }
  }
  return { density, balance, gesture, tone, composition, spread, mass, fragmentation }
}

function disk(context: Context, x: number, y: number, radius: number, color: string) {
  context.fillStyle = color
  context.beginPath()
  context.arc(x, y, radius, 0, 2 * Math.PI)
  context.fill()
}

function face(context: Context, color: string, vertices: Array<[number, number]>) {
  const path = new Path2D()
  path.moveTo(...vertices[0])
  for (const vertex of vertices.slice(1)) path.lineTo(...vertex)
  path.closePath()
  context.fillStyle = color
  context.fill(path)
  return path
}

function hatch(context: Context, color: string, lines: number, space: number) {
  context.beginPath()
  for (let line = -lines; line < lines; line++) {
    const x = line * space
    context.moveTo(x - 260, -410)
    context.lineTo(x + 260, 410)
  }
  context.strokeStyle = color
  context.lineWidth = .8
  context.stroke()
}

function paintContours(context: Context, colors: Colors, art: ArtParameters) {
  const x = 418 - art.spread * 112 + art.gesture * 57
  const y = 174 + art.balance * 52
  const radius = 50 + art.mass * 70 + art.density * 20
  disk(context, x, y, radius + 12, colors.light)
  disk(context, x, y, radius, colors.gold)
  context.save()
  const sun = new Path2D()
  sun.arc(x, y, radius, 0, 2 * Math.PI)
  context.clip(sun)
  context.translate(x, y)
  context.rotate(-.56)
  context.globalAlpha = .48
  hatch(context, colors.warm, 28, 7)
  context.restore()
  if (art.fragmentation > .62) {
    disk(context, x - 100, y + 23, 20, colors.warm)
    disk(context, x - 144, y + 43, 7, colors.cool)
  }

  const layers = [colors.deep, colors.cool, colors.light, colors.warm, colors.gold, colors.cool, colors.deep, colors.warm]
  const count = 5 + Math.round(art.fragmentation * 3)
  const spacing = 42 + art.mass * 19
  const bend = 30 + art.spread * 150
  const slope = 215 + art.gesture * 100
  const start = 464 - art.mass * 98
  const crest = 300 - art.spread * 89
  const middle = 293 + art.mass * 91
  function contour(path: Path2D, depth: number, reverse = false) {
    if (reverse) {
      path.lineTo(631, slope + depth)
      path.bezierCurveTo(511, 334 + depth + bend, 448, crest + depth, middle, crest + depth)
      path.bezierCurveTo(238, crest + depth - bend, 125, start + depth + bend, -42, start + depth)
    } else {
      path.moveTo(-42, start + depth)
      path.bezierCurveTo(125, start + depth + bend, 238, crest + depth - bend, middle, crest + depth)
      path.bezierCurveTo(448, crest + depth, 511, 334 + depth + bend, 631, slope + depth)
    }
  }

  for (let index = 0; index < count; index++) {
    const depth = index * spacing
    const weight = index % 3 === 1 ? .67 + art.mass * .34 : .32 + art.mass * .7
    const thickness = spacing * weight
    const edge = new Path2D()
    contour(edge, depth)
    if (index === count - 1 && art.mass > .65) {
      edge.lineTo(631, 885)
      edge.lineTo(-42, 885)
    } else {
      contour(edge, depth + thickness, true)
    }
    edge.closePath()
    context.fillStyle = layers[index]
    context.fill(edge)
    const lines = new Path2D()
    for (let offset = 7; offset < thickness - 3; offset += 5) contour(lines, depth + offset)
    context.strokeStyle = index % 2 === 0 ? colors.gold : colors.deep
    context.lineWidth = .85
    context.globalAlpha = .46
    context.stroke(lines)
    context.globalAlpha = 1
  }
}

function paintOrbits(context: Context, colors: Colors, art: ArtParameters, dark: boolean) {
  const centerX = 252 + 94 * art.gesture
  const centerY = 386 + 92 * art.spread - 53 * art.mass
  const tilt = -.98 + .76 * art.spread
  const fine = dark ? colors.light : colors.deep
  context.save()
  context.translate(centerX, centerY)
  context.rotate(tilt)
  const loops = 9 + Math.round(art.density * 5 + art.fragmentation * 6)
  for (let index = 0; index < loops; index++) {
    const relative = index / (loops - 1)
    context.beginPath()
    context.ellipse(0, 0, 110 + art.mass * 94 + relative * 167, 40 + relative * (132 + art.spread * 98), relative * .33, -2.86, 3.11)
    context.strokeStyle = index % 6 === 0 ? colors.warm : fine
    context.globalAlpha = index % 6 === 0 ? .82 : .38
    context.lineWidth = index % 6 === 0 ? 1.9 : 1
    context.stroke()
  }
  context.restore()

  const radius = 50 + art.mass * 124 + art.density * 19
  function paintCore(x: number, y: number, radius: number, fill: string) {
    disk(context, x, y, radius + 4, colors.deep)
    disk(context, x, y, radius, fill)
    context.save()
    const core = new Path2D()
    core.arc(x, y, radius, 0, 2 * Math.PI)
    context.clip(core)
    disk(context, x + radius * .27, y - radius * .25, radius * .94, colors.light)
    disk(context, x + radius * .47, y - radius * .55, radius * .83, fill)
    context.translate(x, y)
    context.rotate(.19)
    context.globalAlpha = .53
    hatch(context, colors.deep, 26, 8)
    context.restore()
  }
  paintCore(centerX, centerY, radius, colors.cool)
  if (art.fragmentation > .58) {
    const offset = 115 + art.fragmentation * 80
    paintCore(centerX + 114, centerY - offset, radius * .68, colors.warm)
    paintCore(centerX - 123, centerY + offset, radius * .82, colors.gold)
  } else {
    disk(context, centerX + 104, centerY - 203, 32 + art.balance * 21, colors.gold)
    disk(context, centerX - 142, centerY + 144, 31, colors.warm)
  }

  disk(context, centerX + 158, centerY + 160, 10, colors.gold)
  disk(context, centerX - 169, centerY - 131, 5, fine)
}

function paintFacets(context: Context, colors: Colors, art: ArtParameters, accent: string) {
  const peak: [number, number] = [-23 + 108 * art.gesture, -241 - 40 * art.density]
  const shoulder: [number, number] = [192 + 40 * art.balance, -115 + 92 * art.gesture]
  const ridge: [number, number] = [-17 + 102 * art.balance, 27 - 83 * art.density]
  const side: [number, number] = [109 + 40 * art.gesture, 11 + 40 * art.balance]
  disk(context, 134, -136, 116, colors.light)
  disk(context, -143, 153, 102, accent)

  face(context, colors.deep, [[-238, 103], [-97, -207], peak, shoulder, [174, 181], [0, 280]])
  const back = face(context, colors.cool, [[-218, 99], [-97, -207], peak, ridge])
  face(context, colors.gold, [peak, shoulder, side, ridge])
  face(context, accent, [ridge, side, [174, 181], [0, 280], [-79, 116]])
  face(context, colors.light, [[-218, 99], ridge, [-79, 116], [0, 280]])
  face(context, colors.cool, [shoulder, [174, 181], side])

  context.save()
  context.clip(back)
  context.globalAlpha = .53
  hatch(context, colors.light, 37, 9 - art.density * 3)
  context.restore()

  context.beginPath()
  context.moveTo(...peak)
  context.lineTo(...ridge)
  context.lineTo(-79, 116)
  context.lineTo(0, 280)
  context.strokeStyle = colors.deep
  context.lineWidth = 2.4
  context.stroke()
}

function paintCollage(context: Context, colors: Colors, art: ArtParameters) {
  function fold(x: number, y: number, scale: number, angle: number, accent: string) {
    context.save()
    context.translate(x, y)
    context.rotate(angle)
    context.scale(scale, scale)
    paintFacets(context, colors, art, accent)
    context.restore()
  }

  const scale = .56 + art.mass * .57
  const x = 317 - art.spread * 85
  const turn = -.3 + art.gesture * .52
  if (art.fragmentation > .58) {
    fold(x - 70, 501, scale, turn - .29, colors.warm)
    fold(x + 109, 281 - art.spread * 83, scale * .69, turn + .78, colors.gold)
    disk(context, x + 146, 585, 23, colors.deep)
    disk(context, x - 115, 219, 11, colors.warm)
  } else {
    fold(x, 415 - art.mass * 29, scale, turn, colors.warm)
    disk(context, 457, 621, 12 + art.spread * 15, colors.gold)
  }
}

function paintArches(context: Context, colors: Colors, art: ArtParameters) {
  const scale = .79 + art.mass * .39
  const copies = 2 + Math.round(art.fragmentation * 3)
  const separation = (110 + art.spread * 64) / copies
  const inks = [colors.gold, colors.deep, colors.cool, colors.warm, colors.light]

  context.translate(width * (.45 + art.gesture * .12), height * (.55 - art.spread * .16))
  context.rotate((art.gesture - .5) * .48)
  const radius = 76 + art.mass * 66
  for (let index = 0; index < copies; index++) {
    const offset = index - (copies - 1) / 2
    context.save()
    context.translate(offset * separation * 1.6, -offset * separation * 2.05)
    context.scale(scale, scale)
    context.beginPath()
    context.moveTo(-radius, 221)
    context.lineTo(-radius, -39)
    context.arc(0, -39, radius, Math.PI, Math.PI * 2)
    context.lineTo(radius, 128 - index * 12)
    context.lineWidth = 21 + art.mass * 30
    context.strokeStyle = inks[index]
    context.stroke()
    context.translate(0, -40)
    context.beginPath()
    context.arc(0, 0, radius * .47, .15, 2 * Math.PI + .15)
    context.lineWidth = 1.3
    context.stroke()
    context.restore()
  }
  disk(context, -116, 192, 18 + art.mass * 15, colors.warm)
  disk(context, 157, 220, 7, colors.cool)
  disk(context, 157, 251, 7, colors.gold)
}

function addGrain(context: Context, variant: number, light: string, dark: string) {
  let state = variant + 1
  const sample = () => {
    state = (Math.imul(1664525, state) + 1013904223) >>> 0
    return state / 0x100000000
  }
  context.globalAlpha = .17
  for (const color of [light, dark]) {
    context.fillStyle = color
    for (let index = 0; index < 2800; index++) {
      context.fillRect(sample() * width, sample() * height, .45 + sample() * 1.2, .55 + sample())
    }
  }
  context.globalAlpha = 1
}

const compositions = [paintContours, paintOrbits, paintCollage, paintArches]

export function drawAbstractArt(context: Context, parameters: ArtParameters, palette: 'paper' | 'ink', variant: number) {
  const round = Math.floor(variant / compositions.length)
  const colors = palettes[(Math.floor(parameters.tone * palettes.length) + variant + round) % palettes.length]
  const [paper, field] = colors[palette]
  const art = { ...parameters, gesture: (parameters.gesture + variant * .381966) % 1 }
  const composition = compositions[(parameters.composition + variant) % compositions.length]

  context.fillStyle = paper
  context.fillRect(0, 0, 660, 880)
  context.save()
  context.translate(36, 36)
  context.beginPath()
  context.rect(0, 0, width, height)
  context.clip()
  context.fillStyle = field
  context.fillRect(0, 0, width, height)
  context.save()
  if (round % 2) {
    context.translate(width, 0)
    context.scale(-1, 1)
  }
  composition(context, colors, art, palette === 'ink')
  context.restore()
  addGrain(context, variant, colors.light, colors.deep)
  context.restore()
  return { paper, ink: palette === 'ink' ? colors.light : colors.deep }
}
