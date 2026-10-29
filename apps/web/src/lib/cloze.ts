/** The next unused cloze ID of a note (`c3` after `c1` and `c2`). IDs are
 *  never renumbered (DECK_DESIGN §10), so a new cloze never takes the
 *  review history of another one. */
export function nextClozeId(html: string[]): string {
  let max = 0
  for (const h of html) for (const m of h.matchAll(/data-cloze\s*=\s*["']c(\d+)["']/g)) max = Math.max(max, Number(m[1]))
  return `c${max + 1}`
}
