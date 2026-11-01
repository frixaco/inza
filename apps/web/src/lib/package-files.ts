// The files of a deck package that the learner picked or dropped as a
// folder (DECK_DESIGN §1), with their paths inside the package.

import { CoreCallError } from '../core/errors'

/** The size limits of crates/deck/src/package.rs, which the CLI also
 *  checks before it reads a file: a file at most as large as the largest
 *  media file sync accepts (SYNC §10), a package at most 1 GiB. Checked
 *  here before anything is read, so a huge folder or ZIP is refused with a
 *  message instead of filling the tab's memory. */
const MiB = 2 ** 20
export const MAX_FILE_BYTES = 100 * MiB
export const MAX_PACKAGE_BYTES = 1024 * MiB

/** The import error for files the limits refuse (`package.unreadable`, as
 *  the CLI reports them). */
function tooLarge(problems: { file?: string; message: string }[]): CoreCallError {
  return new CoreCallError({
    kind: 'invalid',
    message: problems[0].message,
    problems: problems.map((p) => ({ code: 'package.unreadable', ...p })),
  })
}

/** Refuses a ZIP larger than a package may be, before it is read. */
export function checkZipSize(f: File) {
  if (f.size > MAX_PACKAGE_BYTES) throw tooLarge([{ message: `\`${f.name}\` is larger than ${MAX_PACKAGE_BYTES / MiB} MiB.` }])
}

/** A file of a package with its path from the picked or dropped folder. */
export interface PathFile {
  path: string
  file: File
}

/** The files under the package root, the folder that holds `deck.yaml`
 *  (the shallowest one). Hidden files such as `.DS_Store` are left out. */
export async function packageFiles(files: PathFile[]): Promise<Record<string, ArrayBuffer>> {
  const deck = files.map((f) => f.path).filter((p) => p === 'deck.yaml' || p.endsWith('/deck.yaml')).sort((a, b) => a.length - b.length)[0]
  const root = deck ? deck.slice(0, -'deck.yaml'.length) : ''
  const picked = files.flatMap(({ path, file }) => {
    const rel = path.slice(root.length)
    return path.startsWith(root) && !rel.split('/').some((s) => s.startsWith('.')) ? [{ rel, file }] : []
  })
  const problems: { file: string; message: string }[] = []
  let total = 0
  for (const { rel, file } of picked) {
    if (file.size > MAX_FILE_BYTES) problems.push({ file: rel, message: `\`${rel}\` is larger than ${MAX_FILE_BYTES / MiB} MiB.` })
    total += file.size
  }
  if (total > MAX_PACKAGE_BYTES) problems.push({ file: '', message: `The package is larger than ${MAX_PACKAGE_BYTES / MiB} MiB.` })
  if (problems.length) throw tooLarge(problems.map((p) => (p.file ? p : { message: p.message })))
  const out: Record<string, ArrayBuffer> = {}
  for (const { rel, file } of picked) out[rel] = await file.arrayBuffer()
  return out
}

/** Every file under a dropped folder (File System Entry API). */
export async function entryFiles(entry: FileSystemEntry, prefix = ''): Promise<PathFile[]> {
  if (entry.isFile) {
    const file = await new Promise<File>((ok, fail) => (entry as FileSystemFileEntry).file(ok, fail))
    return [{ path: prefix + entry.name, file }]
  }
  const reader = (entry as FileSystemDirectoryEntry).createReader()
  const out: PathFile[] = []
  // readEntries returns at most about 100 entries per call.
  for (;;) {
    const batch = await new Promise<FileSystemEntry[]>((ok, fail) => reader.readEntries(ok, fail))
    if (!batch.length) return out
    for (const e of batch) out.push(...(await entryFiles(e, `${prefix}${entry.name}/`)))
  }
}
