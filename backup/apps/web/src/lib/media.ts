// Media blobs as object URLs, and sequential playback. A blob that is not
// on this device shows a placeholder while the core downloads it on demand
// (`fetchMedia`, SYNC §10). When no device has uploaded it yet, it is tried
// again after the next sync, and on a timer: an upload brings no event.

import { useEffect, useRef, useState } from 'react'
import { core } from '../core/client'
import type { MediaInfo, PlayItem } from '../core/types'

const MIME: Record<string, string> = {
  mp3: 'audio/mpeg', m4a: 'audio/mp4', aac: 'audio/aac', ogg: 'audio/ogg', oga: 'audio/ogg', opus: 'audio/ogg', wav: 'audio/wav', flac: 'audio/flac',
  mp4: 'video/mp4', webm: 'video/webm', mov: 'video/quicktime',
  png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', svg: 'image/svg+xml', avif: 'image/avif',
}

const cache = new Map<string, Promise<string | null>>()

/** How long before missing media is tried again: 2 s, 4 s, 8 s … up to a minute. */
const retryDelayMs = (attempt: number) => Math.min(60_000, 2_000 * 2 ** attempt)

const dataUrl = (b: Blob) => new Promise<string | null>((ok) => {
  const r = new FileReader()
  r.onload = () => ok(r.result as string)
  r.onerror = () => ok(null)
  r.readAsDataURL(b)
})

function blobUrl(info: MediaInfo, path: string): Promise<string | null> {
  let p = cache.get(info.sha256)
  if (!p) {
    // Local bytes directly; else the core downloads and checks the blob.
    p = core.run<ArrayBuffer | null>(info.available ? 'media' : 'fetchMedia', { sha256: info.sha256 }).then(
      (buf) => {
        if (!buf) return null
        const ext = path.split('.').pop()?.toLowerCase() ?? ''
        const blob = new Blob([buf], { type: MIME[ext] ?? 'application/octet-stream' })
        // An SVG can hold script. A blob URL has the app's origin, so an SVG
        // opened on its own (Open image in new tab) would run it next to
        // the sign-in tokens; a data URL has no origin.
        if (blob.type === MIME.svg) return dataUrl(blob)
        return URL.createObjectURL(blob)
      },
      () => null,
    )
    // Not there yet (offline, or not uploaded): forget it, so it is tried again.
    p.then((u) => u || cache.delete(info.sha256))
    cache.set(info.sha256, p)
  }
  return p
}

/** Asset path → object URL for the media of a shown card, and whether every
 *  lookup has finished (so autoplay can wait for downloads). */
export function useMediaUrls(media: Record<string, MediaInfo> | undefined): [Record<string, string>, boolean] {
  const [urls, setUrls] = useState<Record<string, string>>({})
  const [settledKey, setSettledKey] = useState<string | null>(null)
  const [round, setRound] = useState(0)
  const attempts = useRef(0)
  const key = media ? Object.entries(media).map(([k, v]) => `${k}=${v.sha256}`).join('|') : ''
  useEffect(() => {
    attempts.current = 0
  }, [key])

  // Missing blobs may arrive with a sync (another device uploaded them).
  useEffect(() => core.onChanged((ops) => (ops.includes('sync') || ops.includes('media')) && setRound((r) => r + 1)), [])

  useEffect(() => {
    if (!media) return
    let live = true
    let timer: ReturnType<typeof setTimeout> | undefined
    Promise.all(Object.entries(media).map(async ([path, v]) => [path, await blobUrl(v, path)] as const)).then((pairs) => {
      if (!live) return
      const out: Record<string, string> = {}
      for (const [p, u] of pairs) if (u) out[p] = u
      setUrls(out)
      setSettledKey(key)
      if (pairs.some(([, u]) => !u)) timer = setTimeout(() => setRound((r) => r + 1), retryDelayMs(attempts.current++))
    })
    return () => {
      live = false
      clearTimeout(timer)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, round])
  return [urls, settledKey === key]
}

let current: HTMLMediaElement | null = null
let token = 0

/** Plays audio and video in order (video plays its sound only). */
export function playList(items: PlayItem[], urls: Record<string, string>) {
  const my = ++token
  current?.pause()
  const queue = items.filter((i) => urls[i.src])
  const step = () => {
    if (my !== token) return
    const it = queue.shift()
    if (!it) return
    const el = it.kind === 'video' ? document.createElement('video') : new Audio()
    el.src = urls[it.src]
    current = el
    el.onended = step
    el.onerror = step
    el.play().catch(() => {})
  }
  step()
}
