// The files of a deck package that the learner picked or dropped as a
// folder (DECK_DESIGN §1), with their paths inside the package. The core
// worker reads them (`prepareFiles`), after it checked their sizes.

/** A file of a package with its path from the picked or dropped folder. */
export interface PathFile {
  path: string
  file: File
}

/** The files under the package root, the folder that holds `deck.yaml`
 *  (the shallowest one). Hidden files such as `.DS_Store` are left out. */
export function packageFiles(files: PathFile[]): Record<string, File> {
  const deck = files.map((f) => f.path).filter((p) => p === 'deck.yaml' || p.endsWith('/deck.yaml')).sort((a, b) => a.length - b.length)[0]
  const root = deck ? deck.slice(0, -'deck.yaml'.length) : ''
  const out: Record<string, File> = {}
  for (const { path, file } of files) {
    const rel = path.slice(root.length)
    if (path.startsWith(root) && !rel.split('/').some((s) => s.startsWith('.'))) out[rel] = file
  }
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
