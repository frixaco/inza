import { useNavigate } from '@tanstack/react-router'
import { useEffect, useMemo, useRef, useState } from 'react'
import { core } from '../core/client'
import type { DeckCounts, DeckView } from '../core/types'
import { fmtInt } from '../lib/format'
import { useUndoLabel } from '../core/hooks'
import { getTheme, setTheme } from '../lib/theme'

interface Cmd {
  verb: string
  deck?: string
  rest?: string
  meta: string
  run: () => void
}

/** ⌘K command palette (design system B.10). */
export function Palette({ onClose, onUndo }: { onClose: () => void; onUndo: () => void }) {
  const nav = useNavigate()
  const [q, setQ] = useState('')
  const [sel, setSel] = useState(0)
  const [decks, setDecks] = useState<{ d: DeckView; left: number; counts: string }[]>([])
  const undoLabel = useUndoLabel()
  const input = useRef<HTMLInputElement>(null)
  const last = useRef<Element | null>(null)

  useEffect(() => {
    last.current = document.activeElement
    input.current?.focus()
    let live = true
    ;(async () => {
      const [ds, all] = await Promise.all([core.call<DeckView[]>('decks'), core.call<DeckCounts[]>('deck_counts')])
      const byDeck = new Map(all.map((c) => [c.deck_id, c.counts]))
      const out = ds.filter((d) => d.status === 'live').map((d) => {
        const c = byDeck.get(d.id) ?? { new: 0, learning: 0, review: 0 }
        return { d, left: c.new + c.learning + c.review, counts: `${c.new} · ${c.learning} · ${c.review}` }
      })
      if (live) setDecks(out)
    })().catch(() => {})
    // A click on the list leaves focus on the page: Escape still closes,
    // and Tab goes back to the search field.
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose()
      else if (e.key === 'Tab') {
        e.preventDefault()
        input.current?.focus()
      }
    }
    window.addEventListener('keydown', onKey)
    return () => {
      window.removeEventListener('keydown', onKey)
      live = false
      ;(last.current as HTMLElement | null)?.focus?.()
    }
  }, [])

  const go = (f: () => void) => () => {
    onClose()
    f()
  }
  const commands: Cmd[] = useMemo(
    () => [
      ...decks.map(({ d, left }) => ({ verb: 'Study', deck: d.title, meta: `${fmtInt(left)} left`, run: go(() => nav({ to: '/study', search: { deck: d.id } })) })),
      ...decks.map(({ d, counts }) => ({ verb: 'Browse', deck: d.title, meta: counts, run: go(() => nav({ to: '/browse', search: { deck: d.id } })) })),
      ...decks.map(({ d }) => ({ verb: 'Options', deck: d.title, meta: '', run: go(() => nav({ to: '/deck/$id', params: { id: d.id } })) })),
      { verb: 'Open', deck: 'stats', meta: '', run: go(() => nav({ to: '/stats', search: { deck: undefined } })) },
      { verb: 'Import', deck: 'deck package…', meta: '', run: go(() => nav({ to: '/import' })) },
      { verb: 'Open', deck: 'sync issues', meta: '', run: go(() => nav({ to: '/conflicts' })) },
      { verb: 'Open', deck: 'settings', meta: '', run: go(() => nav({ to: '/settings' })) },
      ...(undoLabel ? [{ verb: 'Undo', deck: undoLabel.toLowerCase(), meta: '', run: go(onUndo) }] : []),
      { verb: 'Sync', deck: 'now', meta: '', run: go(() => core.syncNow()) },
      { verb: 'Switch', deck: getTheme() === 'dark' ? 'to light theme' : 'to dark theme', meta: '', run: go(() => setTheme(getTheme() === 'dark' ? 'light' : 'dark')) },
    ],
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [decks, undoLabel],
  )

  const needle = q.trim().toLowerCase()
  const items = commands.filter((c) => !needle || (c.deck ?? '').toLowerCase().includes(needle) || c.verb.toLowerCase().startsWith(needle))
  const cur = Math.min(sel, Math.max(items.length - 1, 0))

  const mark = (s: string) => {
    const at = needle ? s.toLowerCase().indexOf(needle) : -1
    if (at < 0) return s
    return <>{s.slice(0, at)}<b>{s.slice(at, at + needle.length)}</b>{s.slice(at + needle.length)}</>
  }

  return (
    <div className="scrim" onMouseDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="palette" role="dialog" aria-modal="true" aria-label="Command palette">
        <div className="palette__input">
          <input
            ref={input}
            type="text"
            spellCheck={false}
            autoComplete="off"
            placeholder="Search decks and commands"
            aria-label="Search"
            role="combobox"
            aria-expanded="true"
            aria-controls="palette-list"
            aria-activedescendant={items.length ? `palette-item-${cur}` : undefined}
            value={q}
            onChange={(e) => {
              setQ(e.target.value)
              setSel(0)
            }}
            onKeyDown={(e) => {
              e.stopPropagation()
              if (e.key === 'ArrowDown') {
                e.preventDefault()
                if (items.length) setSel((cur + 1) % items.length)
              } else if (e.key === 'ArrowUp') {
                e.preventDefault()
                if (items.length) setSel((cur - 1 + items.length) % items.length)
              } else if (e.key === 'Tab') {
                // The search field is the dialog's only control: focus stays.
                e.preventDefault()
              } else if (e.key === 'Escape') onClose()
              else if (e.key === 'Enter') items[cur]?.run()
              else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
                e.preventDefault()
                onClose()
              }
            }}
          />
          <kbd className="kbd">Esc</kbd>
        </div>
        <div className="palette__group legend">Decks and commands</div>
        <ul className="palette__list" role="listbox" id="palette-list" aria-label="Decks and commands">
          {items.length ? (
            items.map((c, i) => (
              <li
                key={`${c.verb}${c.deck}${i}`}
                id={`palette-item-${i}`}
                className="palette__item"
                role="option"
                aria-selected={i === cur}
                onMouseMove={() => i !== cur && setSel(i)}
                onClick={c.run}
              >
                <span>{c.verb} {mark(c.deck ?? '')}{c.rest}</span>
                <span className="t-meta">{c.meta}</span>
                <kbd className="kbd">↵</kbd>
              </li>
            ))
          ) : (
            <li className="palette__empty" role="presentation">No deck or command matches “{q}”.</li>
          )}
        </ul>
        <div className="palette__foot">
          <span><kbd className="kbd">↑</kbd><kbd className="kbd">↓</kbd> move</span>
          <span><kbd className="kbd">↵</kbd> run</span>
          <span><kbd className="kbd">Esc</kbd> close</span>
        </div>
      </div>
    </div>
  )
}
