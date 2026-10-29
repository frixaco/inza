// Media blobs on this device as object URLs, and sequential playback.
// Blobs that are not on this device show a placeholder (SYNC §10); on-demand
// download through /v1/media is not wired in the web client yet.

import { useEffect, useState } from 'react'
import { core } from '../core/client'
import type { MediaInfo, PlayItem } from '../core/types'

const MIME: Record<string, string> = {
  mp3: 'audio/mpeg', m4a: 'audio/mp4', aac: 'audio/aac', ogg: 'audio/ogg', oga: 'audio/ogg', opus: 'audio/ogg', wav: 'audio/wav', flac: 'audio/flac',
  mp4: 'video/mp4', webm: 'video/webm', mov: 'video/quicktime',
  png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', svg: 'image/svg+xml', avif: 'image/avif',
}

const cache = new Map<string, Promise<string | null>>()

function blobUrl(sha256: string, path: string): Promise<string | null> {
  let p = cache.get(sha256)
  if (!p) {
    p = core.run<ArrayBuffer | null>('media', { sha256 }).then(
      (buf) => {
        if (!buf) return null
        const ext = path.split('.').pop()?.toLowerCase() ?? ''
        return URL.createObjectURL(new Blob([buf], { type: MIME[ext] ?? 'application/octet-stream' }))
      },
      () => null,
    )
    cache.set(sha256, p)
  }
  return p
}

/** Asset path → object URL, for the available media of a shown card. */
export function useMediaUrls(media: Record<string, MediaInfo> | undefined): Record<string, string> {
  const [urls, setUrls] = useState<Record<string, string>>({})
  const key = media ? Object.entries(media).map(([k, v]) => `${k}=${v.sha256}:${v.available}`).join('|') : ''
  useEffect(() => {
    if (!media) return
    let live = true
    Promise.all(
      Object.entries(media)
        .filter(([, v]) => v.available)
        .map(async ([path, v]) => [path, await blobUrl(v.sha256, path)] as const),
    ).then((pairs) => {
      if (!live) return
      const out: Record<string, string> = {}
      for (const [p, u] of pairs) if (u) out[p] = u
      setUrls(out)
    })
    return () => {
      live = false
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key])
  return urls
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
