import type { BlameLine, CommandLogEntry, ConflictFileContent, FileHistoryEntry, GitUserConfig, MergeQueueSnapshot, RebasePreview, RepositoryBranchTracking, RepositoryCommitStats, RepositoryComparison, RepositoryDiffLine, RepositoryFile, RepositoryImage, RepositorySnapshot } from '@branchline/git-models'
import { invoke as tauriInvoke, type InvokeArgs, type InvokeOptions } from '@tauri-apps/api/core'
import { ApplicationError } from './errors'
export * from './errors'

export type {
  RepositoryDetails,
  RepositoryReadme,
  RepositoryRemote,
  BlameLine,
  CommandLogEntry,
  ConflictFileContent,
  FileHistoryEntry,
  GitUserConfig,
  MergeCandidate,
  MergeQueueSnapshot,
  RepositoryCommit,
  RepositoryBranchTracking,
  RepositoryCommitStats,
  RepositoryCommitTemplate,
  RepositoryDiffLine,
  RepositoryFile,
  RepositoryImage,
  RepositoryComparison,
  RepositorySnapshot,
  RepositoryOperationState,
  RepositoryOperationStep,
  RepositoryStash,
  RepositorySubmodule,
  RepositoryWorktree,
  RebasePreview,
} from '@branchline/git-models'

export async function loadGitUserConfig() {
  return invoke<GitUserConfig>('load_git_user_config', {})
}

export async function updateGitUserConfig(config: GitUserConfig) {
  return invoke<GitUserConfig>('update_git_user_config', config)
}

export async function updateRepositoryCommitTemplate(repositoryPath: string, content: string) {
  return invoke<RepositorySnapshot>('update_repository_commit_template', { repositoryPath, content })
}

export async function clearRepositoryCommitTemplate(repositoryPath: string) {
  return invoke<RepositorySnapshot>('clear_repository_commit_template', { repositoryPath })
}

export async function loadCommandLogs() {
  return invoke<CommandLogEntry[]>('load_command_logs', {})
}

export async function clearCommandLogs() {
  return invoke('clear_command_logs', {})
}

export function isTauriRuntime() {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window
}

async function invoke<T>(command: string, args: InvokeArgs, options?: InvokeOptions) {
  if (!isTauriRuntime()) {
    throw new ApplicationError({ code: 'desktop.required', params: {} })
  }
  try { return await tauriInvoke<T>(command, args, options) } catch (error) { throw new ApplicationError(error) }
}

export async function loadRepository(path: string) {
  return invoke<RepositorySnapshot>('load_repository', { path })
}

export async function pickRepositoryDirectory(title: string): Promise<string | null> {
  if (!isTauriRuntime()) throw new ApplicationError({ code: 'desktop.required', params: {} })
  const { open } = await import('@tauri-apps/plugin-dialog')
  const selected = await open({ directory: true, multiple: false, title })
  return (Array.isArray(selected) ? selected[0] : selected) ?? null
}

export async function loadRepositoryDetails(repositoryPath: string) {
  return invoke<import('@branchline/git-models').RepositoryDetails>('load_repository_details', { repositoryPath })
}

export async function loadRepositoryReadme(repositoryPath: string) {
  return invoke<import('@branchline/git-models').RepositoryReadme | null>('load_repository_readme', { repositoryPath })
}

export type PosterTreeGroup = {
  kind: 'directory' | 'files' | 'other'
  name: string
  files: number
  children: PosterTreeGroup[]
}

export type PosterContentProfile = {
  source: number
  webSource: number
  nativeSource: number
  documents: number
  media: number
  config: number
  other: number
  small: number
  medium: number
  large: number
}

export type RepositoryPosterSource = {
  tree: PosterTreeGroup[] | null
  content?: PosterContentProfile | null
  shallowMerges?: string[]
  history: string
}

export async function loadRepositoryPosterData(repositoryPath: string) {
  return invoke<RepositoryPosterSource>('load_repository_poster_data', { repositoryPath })
}

export async function saveRepositoryPoster(bytes: ArrayBuffer, filename: string) {
  const stem = filename.replace(/\.png$/i, '').replace(/[^a-zA-Z0-9._-]+/g, '-').slice(0, 100)
  return invoke<boolean>('save_repository_poster', bytes, { headers: { 'x-poster-filename': `${stem || 'repository-poster'}.png` } })
}

export async function createRepository(destination: string, source: string | null = null) {
  return invoke<import('@branchline/git-models').RepositoryDetails>('create_repository', { destination, source })
}

export async function openRepositoryInVscode(repositoryPath: string) {
  return invoke<void>('open_repository_in_vscode', { repositoryPath })
}

export async function loadRepositoryHistory(path: string, commitLimit: number) {
  return invoke<RepositorySnapshot>('load_repository_history', { path, commitLimit })
}

export async function loadRepositoryStateToken(repositoryPath: string) {
  return invoke<string>('load_repository_state_token', { repositoryPath })
}

export async function pickAndLoadRepository(title: string): Promise<RepositorySnapshot | null> {
  if (!isTauriRuntime()) {
    throw new ApplicationError({ code: 'desktop.required', params: {} })
  }
  const { open } = await import('@tauri-apps/plugin-dialog')
  const selected = await open({ directory: true, multiple: false, title })
  const path = Array.isArray(selected) ? selected[0] : selected
  return path ? loadRepository(path) : null
}

export async function loadRepositoryFileDiff(repositoryPath: string, filePath: string, showWhitespace = true) {
  return invoke<RepositoryDiffLine[]>('load_file_diff', { repositoryPath, filePath, showWhitespace })
}

export async function loadRepositoryUnstagedFileDiff(repositoryPath: string, filePath: string, showWhitespace = true) {
  return invoke<RepositoryDiffLine[]>('load_unstaged_file_diff', { repositoryPath, filePath, showWhitespace })
}

export async function loadRepositoryStagedFileDiff(repositoryPath: string, filePath: string, showWhitespace = true) {
  return invoke<RepositoryDiffLine[]>('load_staged_file_diff', { repositoryPath, filePath, showWhitespace })
}

export type RepositoryImageSource = 'worktree' | 'index' | 'commit'

export async function loadRepositoryFileImage(repositoryPath: string, filePath: string, source: RepositoryImageSource, revision?: string | null) {
  return invoke<RepositoryImage | null>('load_file_image', { repositoryPath, filePath, source, revision: revision ?? null })
}

export async function fetchRepository(repositoryPath: string) {
  return invoke<RepositorySnapshot>('fetch_repository', { repositoryPath })
}

export async function stageRepositoryFiles(repositoryPath: string, filePaths: string[], force = false) {
  return invoke<RepositoryFile[]>('stage_files', { repositoryPath, filePaths, force })
}

export async function stageRepositoryPatch(repositoryPath: string, patch: string) {
  return invoke<RepositoryFile[]>('stage_patch', { repositoryPath, patch })
}

export async function stageRepositoryNonWhitespacePatch(repositoryPath: string, patch: string) {
  return invoke<RepositoryFile[]>('stage_non_whitespace_patch', { repositoryPath, patch })
}

export async function loadUnstagedNonWhitespacePatch(repositoryPath: string, filePath: string) {
  return invoke<string>('load_unstaged_non_whitespace_patch', { repositoryPath, filePath })
}

export async function restoreRepositoryPatch(repositoryPath: string, patch: string) {
  return invoke<RepositoryFile[]>('restore_patch', { repositoryPath, patch })
}

export async function unstageRepositoryPatch(repositoryPath: string, patch: string) {
  return invoke<RepositoryFile[]>('unstage_patch', { repositoryPath, patch })
}

export async function unstageRepositoryFiles(repositoryPath: string, filePaths: string[]) {
  return invoke<RepositoryFile[]>('unstage_files', { repositoryPath, filePaths })
}

export async function discardRepositoryFiles(repositoryPath: string, filePaths: string[]) {
  return invoke<RepositoryFile[]>('discard_worktree_files', { repositoryPath, filePaths })
}

export async function loadRepositoryCommitStats(repositoryPath: string, commit: string) {
  return invoke<RepositoryCommitStats>('load_commit_stats', { repositoryPath, commit })
}

export async function loadRepositoryCommitFiles(repositoryPath: string, commit: string) {
  return invoke<RepositoryFile[]>('load_commit_files', { repositoryPath, commit })
}

export async function loadRepositoryCommitTreeFiles(repositoryPath: string, commit: string) {
  return invoke<string[]>('load_commit_tree_files', { repositoryPath, commit })
}

export async function loadRepositoryCommitFileContent(repositoryPath: string, commit: string, filePath: string) {
  return invoke<string>('load_commit_file_content', { repositoryPath, commit, filePath })
}

export async function commitRepository(repositoryPath: string, message: string, amend = false, sign = false) {
  return invoke<RepositorySnapshot>('commit_repository', { repositoryPath, message, amend, sign })
}

export async function resolveGitlinkConflictsLocal(repositoryPath: string) {
  return invoke<number>('resolve_gitlink_conflicts_local', { repositoryPath })
}

export async function loadConflictFile(repositoryPath: string, filePath: string) {
  return invoke<ConflictFileContent>('load_conflict_file', { repositoryPath, filePath })
}

export async function resolveConflictFile(repositoryPath: string, filePath: string, strategy: 'current' | 'incoming' | 'both' | 'delete' | 'result', content?: string) {
  return invoke<RepositorySnapshot>('resolve_conflict_file', { repositoryPath, filePath, strategy, content })
}

export async function resolveConflictBlock(repositoryPath: string, filePath: string, blockIndex: number, strategy: 'current' | 'incoming' | 'both') {
  return invoke<string>('resolve_conflict_block', { repositoryPath, filePath, blockIndex, strategy })
}

export async function launchConflictMergetool(repositoryPath: string, filePath: string) {
  return invoke<RepositorySnapshot>('launch_conflict_mergetool', { repositoryPath, filePath })
}

export async function continueRepositoryOperation(repositoryPath: string) {
  return invoke<RepositorySnapshot>('continue_repository_operation', { repositoryPath })
}

export async function skipRepositoryOperation(repositoryPath: string) {
  return invoke<RepositorySnapshot>('skip_repository_operation', { repositoryPath })
}

export async function abortRepositoryOperation(repositoryPath: string) {
  return invoke<RepositorySnapshot>('abort_repository_operation', { repositoryPath })
}

export async function previewRepositoryRebase(repositoryPath: string, onto: string) {
  return invoke<RebasePreview>('preview_repository_rebase', { repositoryPath, onto })
}

export async function loadFileHistory(repositoryPath: string, filePath: string) {
  return invoke<FileHistoryEntry[]>('load_file_history', { repositoryPath, filePath })
}

export async function loadFileCommitDiff(repositoryPath: string, commit: string, filePath: string, showWhitespace = true) {
  return invoke<RepositoryDiffLine[]>('load_file_commit_diff', { repositoryPath, commit, filePath, showWhitespace })
}

export async function loadFileBlame(repositoryPath: string, filePath: string, revision?: string) {
  return invoke<BlameLine[]>('load_file_blame', { repositoryPath, filePath, revision })
}

export async function loadLineHistory(repositoryPath: string, filePath: string, line: number, revision?: string) {
  return invoke<FileHistoryEntry[]>('load_line_history', { repositoryPath, filePath, line, revision })
}

export async function previewBranchPrefix(repositoryPath: string, prefix: string) {
  return invoke<string[]>('preview_branch_prefix', { repositoryPath, prefix })
}

export async function deleteBranchPrefix(repositoryPath: string, prefix: string, branches: string[]) {
  return invoke<RepositorySnapshot>('delete_branch_prefix', { repositoryPath, prefix, branches })
}

export async function switchRepositoryBranch(repositoryPath: string, branch: string) {
  return invoke<RepositorySnapshot>('switch_repository_branch', { repositoryPath, branch })
}

export async function checkoutRepositoryReference(repositoryPath: string, reference: string) {
  return invoke<RepositorySnapshot>('checkout_repository_reference', { repositoryPath, reference })
}

export async function createRepositoryBranch(repositoryPath: string, branch: string) {
  return invoke<RepositorySnapshot>('create_repository_branch', { repositoryPath, branch })
}

export async function mergeRepositoryReference(repositoryPath: string, reference: string) {
  return invoke<RepositorySnapshot>('merge_repository_reference', { repositoryPath, reference })
}

export async function cherryPickRepositoryCommit(repositoryPath: string, commit: string, mainline?: number) {
  return invoke<RepositorySnapshot>('cherry_pick_repository_commit', { repositoryPath, commit, mainline: mainline ?? null })
}

export async function pullRepositoryBranch(repositoryPath: string, branch: string) {
  return invoke<RepositorySnapshot>('pull_repository_branch', { repositoryPath, branch })
}

export async function fastForwardRepositoryBranch(repositoryPath: string, branch: string) {
  return invoke<RepositorySnapshot>('fast_forward_repository_branch', { repositoryPath, branch })
}

export async function pushRepository(repositoryPath: string) {
  return invoke<RepositorySnapshot>('push_repository', { repositoryPath })
}

export async function pushRepositoryBranch(repositoryPath: string, branch: string) {
  return invoke<RepositorySnapshot>('push_repository_branch', { repositoryPath, branch })
}

export async function pushRepositoryTag(repositoryPath: string, tag: string) {
  return invoke<RepositorySnapshot>('push_repository_tag', { repositoryPath, tag })
}

export async function pushRepositoryTags(repositoryPath: string) {
  return invoke<RepositorySnapshot>('push_repository_tags', { repositoryPath })
}

export async function resetRepositoryToCommit(repositoryPath: string, commit: string) {
  return invoke<RepositorySnapshot>('reset_repository_to_commit', { repositoryPath, commit })
}

export async function undoLastCommit(repositoryPath: string) {
  return invoke<RepositorySnapshot>('undo_last_commit', { repositoryPath })
}

export async function revertRepositoryCommit(repositoryPath: string, commit: string, mainline?: number) {
  return invoke<RepositorySnapshot>('revert_repository_commit', { repositoryPath, commit, mainline: mainline ?? null })
}

export async function rebaseRepositoryOnto(repositoryPath: string, commit: string) {
  return invoke<RepositorySnapshot>('rebase_repository_onto', { repositoryPath, commit })
}

export async function createRepositoryTag(repositoryPath: string, tag: string, commit: string) {
  return invoke<RepositorySnapshot>('create_repository_tag', { repositoryPath, tag, commit })
}

export async function deleteRepositoryBranch(repositoryPath: string, branch: string) {
  return invoke<RepositorySnapshot>('delete_repository_branch', { repositoryPath, branch })
}

export async function compareRepositoryRefs(repositoryPath: string, base: string, target: string) {
  return invoke<RepositoryComparison>('compare_repository_refs', { repositoryPath, base, target })
}

export async function loadRepositoryCompareFileDiff(repositoryPath: string, base: string, target: string, filePath: string, showWhitespace = true) {
  return invoke<RepositoryDiffLine[]>('load_compare_file_diff', { repositoryPath, base, target, filePath, showWhitespace })
}

export async function loadMergeQueue(repositoryPath: string) {
  return invoke<MergeQueueSnapshot>('load_merge_queue', { repositoryPath })
}

export async function createRepositoryWorktree(repositoryPath: string, worktreePath: string, branch: string, createBranch: boolean) {
  return invoke<RepositorySnapshot>('create_repository_worktree', { repositoryPath, worktreePath, branch, createBranch })
}

export async function removeRepositoryWorktree(repositoryPath: string, worktreePath: string) {
  return invoke<RepositorySnapshot>('remove_repository_worktree', { repositoryPath, worktreePath })
}

export async function setRepositoryWorktreeLock(repositoryPath: string, worktreePath: string, locked: boolean) {
  return invoke<RepositorySnapshot>('set_repository_worktree_lock', { repositoryPath, worktreePath, locked })
}

export async function pruneRepositoryWorktrees(repositoryPath: string) {
  return invoke<RepositorySnapshot>('prune_repository_worktrees', { repositoryPath })
}

export async function initializeRepositorySubmodule(repositoryPath: string, submodulePath: string) {
  return invoke<RepositorySnapshot>('initialize_repository_submodule', { repositoryPath, submodulePath })
}

export async function updateRepositorySubmodule(repositoryPath: string, submodulePath?: string) {
  return invoke<RepositorySnapshot>('update_repository_submodule', { repositoryPath, submodulePath })
}

export async function syncRepositorySubmodules(repositoryPath: string) {
  return invoke<RepositorySnapshot>('sync_repository_submodules', { repositoryPath })
}

export async function deinitializeRepositorySubmodule(repositoryPath: string, submodulePath: string) {
  return invoke<RepositorySnapshot>('deinitialize_repository_submodule', { repositoryPath, submodulePath })
}

export async function createRepositoryStash(repositoryPath: string, message: string, includeUntracked: boolean) {
  return invoke<RepositorySnapshot>('create_repository_stash', { repositoryPath, message, includeUntracked })
}

export async function createScopedRepositoryStash(repositoryPath: string, scope: 'staged' | 'unstaged', message: string) {
  return invoke<RepositorySnapshot>('create_scoped_repository_stash', { repositoryPath, scope, message })
}

export async function applyRepositoryStash(repositoryPath: string, reference: string, pop: boolean) {
  return invoke<RepositorySnapshot>('apply_repository_stash', { repositoryPath, reference, pop })
}

export async function dropRepositoryStash(repositoryPath: string, reference: string) {
  return invoke<RepositorySnapshot>('drop_repository_stash', { repositoryPath, reference })
}

export async function loadRepositoryStashFiles(repositoryPath: string, reference: string) {
  return invoke<import('@branchline/git-models').RepositoryFile[]>('load_stash_files', { repositoryPath, reference })
}

export async function loadRepositoryStashFileDiff(repositoryPath: string, reference: string, filePath: string, showWhitespace = true) {
  return invoke<RepositoryDiffLine[]>('load_stash_file_diff', { repositoryPath, reference, filePath, showWhitespace })
}
