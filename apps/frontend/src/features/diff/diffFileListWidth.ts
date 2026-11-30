export const DEFAULT_DIFF_FILE_LIST_WIDTH = 205
export const MIN_DIFF_FILE_LIST_WIDTH = 160
export const MAX_DIFF_FILE_LIST_WIDTH = 420

export function isDiffFileListWidth(value: unknown): value is number {
  return typeof value === 'number'
    && Number.isFinite(value)
    && value >= MIN_DIFF_FILE_LIST_WIDTH
    && value <= MAX_DIFF_FILE_LIST_WIDTH
}

export function resizeDiffFileListWidth(width: number, delta: number) {
  return Math.max(MIN_DIFF_FILE_LIST_WIDTH, Math.min(MAX_DIFF_FILE_LIST_WIDTH, width + delta))
}

export function getDiffFileListKeyboardDelta(key: string, shiftKey: boolean) {
  const direction = key === 'ArrowLeft' ? -1 : key === 'ArrowRight' ? 1 : 0
  return direction * (shiftKey ? 36 : 12)
}
