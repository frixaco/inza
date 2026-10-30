/** The design system's Meter (B.6): `done` of `done + left`, drawn as `cells`
 *  cells that render as one fill. `rule` is the thin bar of a deck row. */
export function Meter({ done, left, cells, rule, label }: { done: number; left: number; cells: number; rule?: boolean; label?: string }) {
  const all = done + left
  const on = all ? Math.round((done / all) * cells) : 0
  const a11y = label ? { role: 'progressbar', 'aria-valuemin': 0, 'aria-valuemax': all, 'aria-valuenow': done, 'aria-label': label } : { 'aria-hidden': true }
  return (
    <div className={`meter${rule ? ' meter--rule' : ''}`} {...a11y}>
      {Array.from({ length: cells }, (_, i) => <i key={i} className={i < on ? 'on' : undefined} />)}
    </div>
  )
}
