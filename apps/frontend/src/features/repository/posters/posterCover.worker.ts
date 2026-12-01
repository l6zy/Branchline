import { drawPosterCover } from './posterCover'
import type { PosterRenderRequest } from './renderPosterCover'

self.onmessage = async ({ data: { cover, dimensions } }: MessageEvent<PosterRenderRequest>) => {
  try {
    const canvas = new OffscreenCanvas(dimensions.width, dimensions.height)
    drawPosterCover(canvas, cover)
    const bytes = await (await canvas.convertToBlob({ type: 'image/png' })).arrayBuffer()
    self.postMessage(bytes, { transfer: [bytes] })
  } catch {
    self.postMessage(null)
  }
}
