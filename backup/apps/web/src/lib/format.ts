import type { Schedule } from '../core/types'

/** A duration as on the grade buttons: 45s, 10m, 3h, 5d, 3.2mo, 1.4y. */
export function fmtSecs(secs: number): string {
  const s = Math.max(0, Math.round(secs))
  if (s < 60) return `${s}s`
  const m = s / 60
  if (m < 60) return `${Math.round(m)}m`
  const h = m / 60
  if (h < 24) return `${Math.round(h)}h`
  const d = h / 24
  if (d < 30) return `${Math.round(d)}d`
  const mo = d / 30.4375
  if (mo < 12) return `${trim(mo)}mo`
  return `${trim(d / 365.25)}y`
}

const trim = (x: number) => (x < 10 ? x.toFixed(1).replace(/\.0$/, '') : String(Math.round(x)))

/** The interval a grade gives, for the button label. */
export function fmtNext(s: Schedule, now = Date.now()): string {
  if (s.due.kind === 'at') return fmtSecs((s.due.ms - now) / 1000)
  if (s.interval_days > 0) return fmtSecs(s.interval_days * 86400)
  if (s.step_secs > 0) return fmtSecs(s.step_secs)
  return '—'
}

export const fmtInt = (n: number) => n.toLocaleString('en-US')

export function fmtBytes(n: number): string {
  if (n < 1024) return `${n} B`
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`
  return `${(n / 1024 / 1024).toFixed(1)} MB`
}

export function ago(ms: number | null): string {
  if (!ms) return 'never'
  const s = (Date.now() - ms) / 1000
  if (s < 10) return 'just now'
  return `${fmtSecs(s)} ago`
}

export const isMac = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform)
export const modK = isMac ? '⌘K' : 'Ctrl K'

/** Plain text of a content value from the core (parts, strings, masks). */
export function contentText(v: unknown): string {
  if (v == null) return ''
  if (typeof v === 'string') return htmlText(v)
  if (typeof v === 'number' || typeof v === 'boolean') return String(v)
  if (Array.isArray(v)) return v.map(contentText).filter(Boolean).join('\n')
  if (typeof v === 'object') {
    const o = v as Record<string, unknown>
    if ('html' in o || 'label' in o) {
      const t = contentText(o.html)
      return o.label ? `${o.label}: ${t}` : t
    }
    if ('answer' in o) return contentText(o.answer)
    return JSON.stringify(v)
  }
  return String(v)
}

export function htmlText(html: string): string {
  if (typeof DOMParser === 'undefined') return html
  return new DOMParser().parseFromString(html, 'text/html').body.textContent ?? ''
}

/** A card by its note type and variant ID (DECK_DESIGN §9). */
export function variantName(type: string, variant: string): string {
  if (type === 'prompt_response') return variant === 'reverse' ? 'Reverse card' : 'Forward card'
  return type === 'cloze' ? `Cloze ${variant}` : `Mask ${variant}`
}

/** The undo button for a core undo label: "Answer" → "Undo answer". */
export const undoText = (label: string) => `Undo ${label.charAt(0).toLowerCase()}${label.slice(1)}`

/** The calendar date of a day number (crates/sched day.rs: local calendar
 *  days since 1970-01-01), such as "Nov 4"; the year only when it is not
 *  the year of `now`. */
export function dayDate(day: number, now = new Date()): string {
  const d = new Date(day * 86_400_000)
  const sameYear = d.getUTCFullYear() === now.getFullYear()
  return d.toLocaleDateString('en-US', { timeZone: 'UTC', month: 'short', day: 'numeric', ...(sameYear ? {} : { year: 'numeric' }) })
}

/** The heat class of each day (design system A.3): 0 without reviews,
 *  else the quartile (1–4) of the learner's own days with reviews that the
 *  day's count reaches: the busiest days are 4. */
export function heatLevels(counts: number[]): number[] {
  const busy = counts.filter((n) => n > 0)
  return counts.map((n) => (n === 0 ? 0 : Math.ceil((4 * busy.filter((x) => x <= n).length) / busy.length)))
}
