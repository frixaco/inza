// Draws the card tree (crates/render/src/tree.rs) as DOM. The tree is
// already sanitized and structured by the Rust core; this painter only maps
// nodes to elements. Web is the visual reference for the native painters.
// Math uses the browser's MathML from the tree's sanitized MathML source.

// The card font (--font-card), only where cards are drawn: its CSS is most
// of the app's CSS (styles.css).
import '@fontsource/zen-kaku-gothic-new/400.css'
import '@fontsource/zen-kaku-gothic-new/500.css'
import '@fontsource/zen-kaku-gothic-new/700.css'
import { Fragment, type ReactNode, useState } from 'react'
import type {
  Block, CardTree, Inline, MediaInfo, MediaSlot, OcclusionNode, PartNode, Section, Style, TableCell, TableRow, TypedComparison,
} from '../core/types'

export interface CardViewProps {
  tree: CardTree
  media: Record<string, MediaInfo>
  /** Typed answers by slot (front: inputs; back: comparisons). */
  typed: Record<number, string>
  onTyped: (slot: number, value: string) => void
  results: Record<number, TypedComparison>
  /** Object URLs of media blobs that are on this device. */
  urls: Record<string, string>
  onPlay: (slot: MediaSlot) => void
}

export function CardFace(p: CardViewProps & { front: CardTree }) {
  // `front` is the front tree; the back tree keeps the same front area.
  const size = p.front.front_size ?? 'normal'
  return (
    <div className={`cf cf--${size}`} lang={p.tree.lang}>
      <div className="cf-front">{p.tree.front.map((s, i) => <SectionView key={i} s={s} {...p} />)}</div>
      {p.tree.note_media?.length ? <MediaRow slots={p.tree.note_media} {...p} /> : null}
    </div>
  )
}

export function CardBack(p: CardViewProps) {
  const answer = p.tree.answer ?? []
  return (
    <div className="cf cf-back" lang={p.tree.lang}>
      {answer.map((s, i) => <SectionView key={i} s={s} {...p} back roles={i === 0 ? backRoles(s, p.tree.lang) : undefined} />)}
      {p.tree.personal?.length ? (
        <div className="cf-personal">
          {p.tree.personal.map((part) => <PartView key={part.key} part={part} {...p} />)}
        </div>
      ) : null}
    </div>
  )
}

/** How each part of the answer looks (design system B.2): the first part
 *  is the answer; a later short part in the card's language is an example
 *  sentence, and a part in another language right after one is its gloss. */
type Role = 'sentence' | 'gloss' | undefined

function backRoles(s: Section, lang?: string): Role[] {
  if (s.type !== 'content') return []
  const roles: Role[] = []
  s.parts.forEach((part, i) => {
    if (i === 0 || isLong(part) || part.label || !part.blocks?.length) roles.push(undefined)
    else if (lang && part.lang === lang) roles.push('sentence')
    else roles.push(roles[i - 1] === 'sentence' && part.lang !== lang ? 'gloss' : undefined)
  })
  return roles
}

function SectionView({ s, back, roles, ...p }: { s: Section; back?: boolean; roles?: Role[] } & CardViewProps) {
  switch (s.type) {
    case 'content': {
      const parts = s.parts.map((part, i) => (
        <PartView key={part.key} part={part} long={back && isLong(part)} role={roles?.[i]} {...p} />
      ))
      if (s.collapsed) return <Hint>{parts}</Hint>
      return <>{parts}</>
    }
    case 'occlusion':
      return <Occlusion node={s.occlusion} {...p} />
    case 'typed_input':
      return (
        <input
          className="typed-input"
          aria-label="Type the answer"
          placeholder="Type the answer"
          autoFocus
          autoComplete="off"
          spellCheck={false}
          value={p.typed[s.slot] ?? ''}
          onChange={(e) => p.onTyped(s.slot, e.target.value)}
          data-typed
        />
      )
    case 'typed_results':
      return <>{s.slots.map((slot) => <TypedResult key={slot} r={p.results[slot]} />)}</>
  }
}

function Hint({ children }: { children: ReactNode }) {
  const [open, setOpen] = useState(false)
  return (
    <details className="cf-hint" open={open} onToggle={(e) => setOpen((e.target as HTMLDetailsElement).open)}>
      <summary><span className="btn btn--ghost btn--sm">{open ? 'Hide hint' : 'Show hint'}</span></summary>
      {children}
    </details>
  )
}

function TypedResult({ r }: { r?: TypedComparison }) {
  if (!r) return null
  return (
    <div className="typed-result">
      <span className={r.correct ? 'c-good' : undefined}>
        {r.typed === '' ? <span className="t-meta">Nothing typed</span> : r.segments.map((seg, i) => (
          <span key={i} className={seg.kind === 'same' ? undefined : `seg-${seg.kind}`}>{seg.text}</span>
        ))}
      </span>
      {!r.correct ? <span className="t-meta">Expected: {r.expected}</span> : null}
    </div>
  )
}

/** A long answer part (several blocks, or lists, tables, code) uses body size. */
function isLong(part: PartNode): boolean {
  const b = part.blocks ?? []
  return b.length > 1 || b.some((x) => x.type !== 'paragraph')
}

function PartView({ part, long, role, ...p }: { part: PartNode; long?: boolean; role?: Role } & CardViewProps) {
  const beside = part.media?.filter((m) => m.placement === 'beside_text') ?? []
  const below = part.media?.filter((m) => m.placement === 'below_text') ?? []
  const standalone = part.media?.filter((m) => m.placement === 'standalone') ?? []
  return (
    <div className={`cf-part${long ? ' cf-part--long' : ''}${role ? ` cf-part--${role}` : ''}`} lang={part.lang} dir={part.dir}>
      {part.label ? <span className="legend">{part.label}</span> : null}
      {part.blocks?.length ? (
        <div className="cf-blocks">
          {part.blocks.map((b, i) => {
            const last = i === part.blocks!.length - 1
            return <BlockView key={i} b={b} tail={last && beside.length ? <MediaBeside slots={beside} {...p} /> : null} {...p} />
          })}
        </div>
      ) : beside.length ? <MediaBeside slots={beside} {...p} /> : null}
      {below.length ? <div className="cf-media-below">{below.map((m) => <Media key={m.key} m={m} {...p} />)}</div> : null}
      {standalone.length ? <div className="cf-media-below">{standalone.map((m) => <Media key={m.key} m={m} {...p} />)}</div> : null}
    </div>
  )
}

function MediaBeside({ slots, ...p }: { slots: MediaSlot[] } & CardViewProps) {
  return <span className="cf-media-beside">{slots.map((m) => <Media key={m.key} m={m} {...p} />)}</span>
}

function MediaRow({ slots, ...p }: { slots: MediaSlot[] } & CardViewProps) {
  return <div className="cf-media-row">{slots.map((m) => <Media key={m.key} m={m} {...p} />)}</div>
}

function Media({ m, ...p }: { m: MediaSlot } & CardViewProps) {
  const url = p.urls[m.src]
  if (m.kind === 'image') {
    const ratio = m.width && m.height ? { aspectRatio: `${m.width} / ${m.height}`, width: Math.min(m.width, 480) } : {}
    if (url) return <img className="cf-img" src={url} alt={m.alt ?? ''} style={ratio} />
    return (
      <span className="cf-placeholder" role="img" aria-label={m.alt ?? 'Image'} style={ratio}>
        {m.alt ?? 'Image'} · not downloaded
      </span>
    )
  }
  const label = m.label ?? (m.kind === 'audio' ? 'Play' : 'Play video')
  return (
    <button
      type="button"
      className="btn btn--sm play"
      onClick={() => p.onPlay(m)}
      title={url ? label : `${label} (not downloaded)`}
      aria-label={label}
    >
      <svg viewBox="0 0 10 10" aria-hidden="true"><path d="M1 0.5 9.5 5 1 9.5z" fill="currentColor" /></svg>
      {m.label ?? (m.kind === 'audio' ? 'Audio' : 'Video')}
    </button>
  )
}

function Occlusion({ node, ...p }: { node: OcclusionNode } & CardViewProps) {
  const url = p.urls[node.src]
  const w = Math.min(node.width, 600)
  return (
    <div className="occlusion" style={{ width: w, aspectRatio: `${node.width} / ${node.height}` }}>
      {url ? (
        <img className="cf-img" src={url} alt={node.alt} style={{ width: '100%', maxHeight: 'none' }} />
      ) : (
        <span className="cf-placeholder" style={{ width: '100%', height: '100%' }} role="img" aria-label={node.alt}>{node.alt}</span>
      )}
      <svg viewBox={`0 0 ${node.width} ${node.height}`} aria-hidden="true">
        {node.masks.map((mask) =>
          mask.shapes.map((s, i) => {
            const cls = mask.state === 'covered' ? 'mask-covered' : mask.state === 'active' ? 'mask-active' : mask.active ? 'mask-outline' : null
            if (!cls) return null
            const key = `${mask.id}-${i}`
            if (s.kind === 'rect') return <rect key={key} className={cls} x={s.x} y={s.y} width={s.w} height={s.h} rx={4} />
            if (s.kind === 'ellipse') return <ellipse key={key} className={cls} cx={s.x + s.w / 2} cy={s.y + s.h / 2} rx={s.w / 2} ry={s.h / 2} />
            return <polygon key={key} className={cls} points={s.points.map((pt) => `${pt.x},${pt.y}`).join(' ')} />
          }),
        )}
      </svg>
    </div>
  )
}

// ---- blocks ----

function BlockView({ b, tail, ...p }: { b: Block; tail?: ReactNode } & CardViewProps): ReactNode {
  const a = 'attrs' in b ? b.attrs : undefined
  const attrs = { lang: a?.lang, dir: a?.dir, title: a?.title }
  switch (b.type) {
    case 'paragraph':
      return <p {...attrs}><Inlines xs={b.inlines} {...p} />{tail}</p>
    case 'heading': {
      const H = `h${Math.min(6, Math.max(1, b.level))}` as 'h1'
      return <H {...attrs}><Inlines xs={b.inlines} {...p} />{tail}</H>
    }
    case 'blockquote':
      return <blockquote {...attrs}><Blocks bs={b.blocks} {...p} />{tail}</blockquote>
    case 'div':
      return <div {...attrs} className="cf-blocks"><Blocks bs={b.blocks} {...p} />{tail}</div>
    case 'code_block':
      return <><pre {...attrs}><code data-language={b.language}><Inlines xs={b.inlines} {...p} /></code></pre>{tail}</>
    case 'list': {
      const L = b.ordered ? 'ol' : 'ul'
      return (
        <>
          <L {...attrs}>
            {b.items.map((it, i) => (
              <li key={i} className="cf-li" lang={it.attrs?.lang} dir={it.attrs?.dir}>
                {it.marker ? <span className="cf-li__marker" aria-hidden="true">{it.marker}</span> : null}
                <div className="cf-li__body"><Blocks bs={it.blocks} {...p} /></div>
              </li>
            ))}
          </L>
          {tail}
        </>
      )
    }
    case 'definition_list':
      return (
        <>
          <dl {...attrs}>
            {b.entries.map((e, i) => {
              const D = e.kind === 'term' ? 'dt' : 'dd'
              return <D key={i}><Blocks bs={e.blocks} {...p} /></D>
            })}
          </dl>
          {tail}
        </>
      )
    case 'table': {
      const span = colspans(b)
      return (
        <>
          <table {...attrs}>
            {b.caption?.length ? <caption><Blocks bs={b.caption} {...p} /></caption> : null}
            {b.head?.length ? <thead>{b.head.map((r, i) => <Row key={i} r={r} span={span} {...p} />)}</thead> : null}
            {b.body?.length ? <tbody>{b.body.map((r, i) => <Row key={i} r={r} span={span} {...p} />)}</tbody> : null}
            {b.foot?.length ? <tfoot>{b.foot.map((r, i) => <Row key={i} r={r} span={span} {...p} />)}</tfoot> : null}
          </table>
          {tail}
        </>
      )
    }
    case 'math':
      return <><span className={styleClass(b.style)}><MathML src={b.mathml} block /></span>{tail}</>
    case 'rule':
      return <hr />
  }
}

function Blocks({ bs, ...p }: { bs: Block[] } & CardViewProps) {
  return <>{bs.map((b, i) => <BlockView key={i} b={b} {...p} />)}</>
}

/** Grid columns a browser lays out quickly; colspan alone allows 1000 per
 *  cell, so a note of a few hundred KB can name millions (the tab then
 *  freezes for many seconds). */
const MAX_COLUMNS = 1_000

/** The colspan of each cell. A grid wider than `MAX_COLUMNS` keeps only the
 *  columns where a cell starts or ends, as the CLI painter does: no cell
 *  moves against another, and the empty columns between go. */
function colspans(b: Extract<Block, { type: 'table' }>): (c: TableCell) => number {
  if (b.columns <= MAX_COLUMNS) return (c) => c.colspan
  const rows = [...(b.head ?? []), ...(b.body ?? []), ...(b.foot ?? [])]
  const edges = [...new Set(rows.flatMap((r) => r.cells.flatMap((c) => [c.column, c.column + c.colspan])))].sort((x, y) => x - y)
  const at = new Map(edges.map((e, i) => [e, i]))
  return (c) => at.get(c.column + c.colspan)! - at.get(c.column)!
}

function Row({ r, span, ...p }: { r: TableRow; span: (c: TableCell) => number } & CardViewProps) {
  return (
    <tr>
      {r.cells.map((c, i) => {
        const C = c.header ? 'th' : 'td'
        const colspan = span(c)
        return (
          <C key={i} colSpan={colspan > 1 ? colspan : undefined} rowSpan={c.rowspan > 1 ? c.rowspan : undefined} scope={c.scope}>
            <Blocks bs={c.blocks} {...p} />
          </C>
        )
      })}
    </tr>
  )
}

// ---- inlines ----

function Inlines({ xs, ...p }: { xs: Inline[] } & CardViewProps) {
  return <>{xs.map((x, i) => <InlineView key={i} x={x} {...p} />)}</>
}

function InlineView({ x, ...p }: { x: Inline } & CardViewProps): ReactNode {
  switch (x.type) {
    case 'text':
      return <Styled s={x.style}>{x.text}</Styled>
    case 'line_break':
      return <br />
    case 'ruby':
      return (
        <ruby>
          <Inlines xs={x.base} {...p} />
          <rt><Inlines xs={x.annotation} {...p} /></rt>
        </ruby>
      )
    case 'math':
      return <Styled s={x.style}><MathML src={x.mathml} /></Styled>
    case 'cloze_hole':
      return <span className="cloze-hole" aria-label={x.hint ? `Blank, hint: ${x.hint}` : 'Blank'}>{x.text}</span>
    case 'input':
      return (
        <input
          className="typed-input typed-input--inline"
          aria-label="Type the missing text"
          placeholder={x.placeholder}
          autoFocus
          autoComplete="off"
          spellCheck={false}
          value={p.typed[x.slot] ?? ''}
          onChange={(e) => p.onTyped(x.slot, e.target.value)}
          data-typed
        />
      )
  }
}

const COLORS = new Set(['red', 'orange', 'yellow', 'green', 'blue', 'purple', 'gray'])
const HIGHLIGHT: Record<string, string> = {
  comment: 'gray', keyword: 'purple', string: 'green', number: 'orange', constant: 'orange',
  function: 'blue', type: 'yellow', tag: 'red', attribute: 'orange',
}

function styleClass(s?: Style): string | undefined {
  if (!s) return undefined
  const c: string[] = []
  const color = s.color ?? (s.highlight ? HIGHLIGHT[s.highlight] : undefined)
  if (color && COLORS.has(color)) c.push(`cc-${color}`)
  if (s.background && COLORS.has(s.background)) c.push(`cb-${s.background}`)
  if (s.cloze?.active) c.push('cloze-on')
  return c.length ? c.join(' ') : undefined
}

/** Wraps text in the elements its style names, outermost first. */
function Styled({ s, children }: { s?: Style; children: ReactNode }) {
  if (!s) return <>{children}</>
  let n: ReactNode = children
  const wrap = (cond: unknown, f: (c: ReactNode) => ReactNode) => {
    if (cond) n = f(n)
  }
  wrap(s.code, (c) => <code>{c}</code>)
  wrap(s.kbd, (c) => <kbd>{c}</kbd>)
  wrap(s.samp, (c) => <samp>{c}</samp>)
  wrap(s.var, (c) => <var>{c}</var>)
  wrap(s.baseline === 'sub', (c) => <sub>{c}</sub>)
  wrap(s.baseline === 'super', (c) => <sup>{c}</sup>)
  wrap(s.small, (c) => <small>{c}</small>)
  wrap(s.bold, (c) => <strong>{c}</strong>)
  wrap(s.italic, (c) => <em>{c}</em>)
  wrap(s.underline, (c) => <u>{c}</u>)
  wrap(s.strike, (c) => <s>{c}</s>)
  wrap(s.inserted, (c) => <ins>{c}</ins>)
  wrap(s.deleted, (c) => <del>{c}</del>)
  wrap(s.mark, (c) => <mark>{c}</mark>)
  const cls = styleClass(s)
  if (cls || s.lang || s.dir || s.title) {
    n = <span className={cls} lang={s.lang} dir={s.dir} title={s.title}>{n}</span>
  }
  if (s.link) {
    n = <a href={s.link} target="_blank" rel="noreferrer noopener">{n}</a>
  }
  return <Fragment>{n}</Fragment>
}

/** The tree's MathML is already sanitized by the Rust core (crates/render
 *  sanitize.rs), so it is inserted as markup for the browser's MathML. */
function MathML({ src, block }: { src: string; block?: boolean }) {
  let html = src
  if (block && !/display\s*=\s*"block"/.test(html)) html = html.replace(/^<math\b/, '<math display="block"')
  return <span style={block ? { display: 'block' } : undefined} dangerouslySetInnerHTML={{ __html: html }} />
}
