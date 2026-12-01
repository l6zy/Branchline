import { drawPosterCover, type PosterCover } from './posterCover'

export const posterSizes = {
  standard: { width: 1800, height: 2400 },
  print: { width: 3600, height: 4800 },
}

export type PosterSize = keyof typeof posterSizes
type PosterDimensions = { width: number; height: number }
export type PosterRenderRequest = { cover: PosterCover; dimensions: PosterDimensions }

function renderInWorker(request: PosterRenderRequest): Promise<ArrayBuffer> {
  return new Promise((resolve, reject) => {
    const worker = new Worker(new URL('./posterCover.worker.ts', import.meta.url), { type: 'module' })
    worker.onmessage = ({ data }: MessageEvent<ArrayBuffer | null>) => {
      worker.terminate()
      if (data) resolve(data)
      else reject(new Error('PNG encoding failed'))
    }
    worker.onerror = event => { worker.terminate(); reject(event.error ?? new Error(event.message)) }
    worker.postMessage(request)
  })
}

export async function renderPosterCover(cover: PosterCover, dimensions: PosterDimensions): Promise<ArrayBuffer> {
  if (typeof OffscreenCanvas !== 'undefined') {
    try {
      return await renderInWorker({ cover, dimensions })
    } catch {
      // A WebView may support OffscreenCanvas only on the main thread.
    }
  }
  const canvas = document.createElement('canvas')
  canvas.width = dimensions.width
  canvas.height = dimensions.height
  drawPosterCover(canvas, cover)
  return new Promise((resolve, reject) => canvas.toBlob(blob => {
    if (blob) resolve(blob.arrayBuffer())
    else reject(new Error('PNG encoding failed'))
  }, 'image/png'))
}
