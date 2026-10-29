import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react'
import { core } from './client'
import type { SyncStatus } from './protocol'
import type { CoreError } from './types'

export interface Loaded<T> {
  data: T | undefined
  error: CoreError | null
  loading: boolean
  reload: () => void
}

/** Loads `load()` and loads it again when the core reports a change
 *  (`refresh(ops)` decides which changes matter; default: all). */
export function useCore<T>(load: () => Promise<T>, deps: unknown[], refresh: (ops: string[]) => boolean = () => true): Loaded<T> {
  const [data, setData] = useState<T>()
  const [error, setError] = useState<CoreError | null>(null)
  const [loading, setLoading] = useState(true)
  const gen = useRef(0)
  const loadRef = useRef(load)
  loadRef.current = load
  const refreshRef = useRef(refresh)
  refreshRef.current = refresh

  const reload = useCallback(() => {
    const g = ++gen.current
    setLoading(true)
    loadRef.current().then(
      (v) => {
        if (g !== gen.current) return
        setData(v)
        setError(null)
        setLoading(false)
      },
      (e) => {
        if (g !== gen.current) return
        setError(e?.core ?? { kind: 'internal', message: String(e?.message ?? e) })
        setLoading(false)
      },
    )
  }, [])

  // eslint-disable-next-line react-hooks/exhaustive-deps
  useEffect(reload, deps)
  useEffect(() => core.onChanged((ops) => refreshRef.current(ops) && reload()), [reload])
  return { data, error, loading, reload }
}

export function useSyncStatus(): SyncStatus {
  return useSyncExternalStore(
    (cb) => core.onStatus(cb),
    () => core.status,
    () => core.status,
  )
}
