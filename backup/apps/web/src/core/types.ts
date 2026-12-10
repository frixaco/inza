// JSON shapes of the Rust core (crates/core, crates/render, crates/sched).
// They mirror the serde types; keep them in step with those crates.

export type Grade = 1 | 2 | 3 | 4

export interface StudyFilter {
  decks?: string[]
  tags?: string[]
}

export type RecordStatus = 'live' | 'archived' | 'deleted'

export interface DeckView {
  id: string
  title: string
  description?: string
  language?: string
  license?: string
  package_id?: string
  preset: string
  status: RecordStatus
}

export interface DueCounts {
  new: number
  learning: number
  review: number
}

/** `deck_counts`: the `queue` counts of each live deck alone, its answers
 * today and its live cards (`stats` `reviews_today` and `total_cards`). */
export interface DeckCounts {
  deck_id: string
  counts: DueCounts
  reviews_today: number
  total_cards: number
}

export type QueueEntryKind = 'new' | 'learning' | 'interday_learning' | 'review'

export interface QueueEntry {
  card_id: string
  note_id: string
  deck_id: string
  kind: QueueEntryKind
  due_ms: number | null
}

export interface StudyQueue {
  learning: QueueEntry[]
  main: QueueEntry[]
  counts: DueCounts
  learn_ahead_secs: number
}

export type Phase = 'new' | 'learning' | 'review' | 'relearning'
export type Due = { kind: 'new'; position: number } | { kind: 'at'; ms: number } | { kind: 'day'; day: number }

export interface Schedule {
  phase: Phase
  due: Due
  interval_days: number
  step_secs: number
  remaining_steps: number
  reps: number
  lapses: number
}

export interface AnswerOutcome {
  schedule: Schedule
  leeched: boolean
  suspend: boolean
}

export interface AllAnswers {
  again: AnswerOutcome
  hard: AnswerOutcome
  good: AnswerOutcome
  easy: AnswerOutcome
}

export interface AnswerResult {
  card_id: string
  schedule: Schedule
  leeched: boolean
  suspended: boolean
  next: QueueEntry | null
  counts: DueCounts
}

// ---- card tree (crates/render/src/tree.rs) ----

export type Side = 'front' | 'back'
export type NoteType = 'prompt_response' | 'cloze' | 'occlusion'
export type FrontSize = 'word' | 'sentence' | 'normal'
export type Dir = 'ltr' | 'rtl' | 'auto'
export type ColorName = 'red' | 'orange' | 'yellow' | 'green' | 'blue' | 'purple' | 'gray'
export type HighlightKind =
  | 'comment' | 'keyword' | 'operator' | 'string' | 'number'
  | 'constant' | 'function' | 'type' | 'tag' | 'attribute'
export type MediaKind = 'image' | 'audio' | 'video'
export type MediaPlacement = 'beside_text' | 'below_text' | 'standalone' | 'note_row'

export interface CardTree {
  note_type: NoteType
  variant: string
  side: Side
  lang?: string
  front_size?: FrontSize
  front: Section[]
  note_media?: MediaSlot[]
  answer?: Section[]
  personal?: PartNode[]
  typed?: TypedSlot[]
  autoplay?: PlayItem[]
}

export type Field = 'prompt' | 'answer' | 'hint' | 'reverse' | 'text' | 'extra' | 'mask_answer'

export type Section =
  | { type: 'content'; field: Field; collapsed?: boolean; parts: PartNode[] }
  | { type: 'occlusion'; occlusion: OcclusionNode }
  | { type: 'typed_input'; slot: number }
  | { type: 'typed_results'; slots: number[] }

export interface PartNode {
  key: string
  label?: string
  lang?: string
  dir?: Dir
  blocks?: Block[]
  media?: MediaSlot[]
}

export interface MediaSlot {
  key: string
  kind: MediaKind
  src: string
  alt?: string
  label?: string
  placement: MediaPlacement
  width?: number
  height?: number
}

export interface PlayItem {
  key: string
  kind: MediaKind
  src: string
}

export interface TypedSlot {
  slot: number
  expected?: string
  cloze?: string
}

export interface BlockAttrs {
  lang?: string
  dir?: Dir
  title?: string
}

export type Block =
  | { type: 'paragraph'; inlines: Inline[]; attrs?: BlockAttrs }
  | { type: 'heading'; level: number; inlines: Inline[]; attrs?: BlockAttrs }
  | { type: 'blockquote'; blocks: Block[]; attrs?: BlockAttrs }
  | { type: 'div'; blocks: Block[]; attrs?: BlockAttrs }
  | { type: 'code_block'; language?: string; inlines: Inline[]; attrs?: BlockAttrs }
  | {
      type: 'list'
      ordered: boolean
      start?: number
      reversed?: boolean
      number_type?: string
      items: ListItem[]
      attrs?: BlockAttrs
    }
  | { type: 'definition_list'; entries: DefinitionEntry[]; attrs?: BlockAttrs }
  | {
      type: 'table'
      caption?: Block[]
      head?: TableRow[]
      body?: TableRow[]
      foot?: TableRow[]
      columns: number
      attrs?: BlockAttrs
    }
  | { type: 'math'; mathml: string; style?: Style; attrs?: BlockAttrs }
  | { type: 'rule' }

export interface ListItem {
  marker: string
  value?: number
  blocks: Block[]
  attrs?: BlockAttrs
}

export interface DefinitionEntry {
  kind: 'term' | 'description'
  blocks: Block[]
  attrs?: BlockAttrs
}

export interface TableRow {
  cells: TableCell[]
  attrs?: BlockAttrs
}

export interface TableCell {
  header: boolean
  column: number
  colspan: number
  rowspan: number
  scope?: 'row' | 'col' | 'rowgroup' | 'colgroup'
  blocks: Block[]
  attrs?: BlockAttrs
}

export type Inline =
  | { type: 'text'; text: string; style?: Style }
  | { type: 'line_break' }
  | { type: 'ruby'; base: Inline[]; annotation: Inline[] }
  | { type: 'math'; mathml: string; style?: Style }
  | { type: 'cloze_hole'; cloze: string; text: string; hint?: string }
  | { type: 'input'; slot: number; cloze?: string; placeholder?: string }

export interface Style {
  bold?: boolean
  italic?: boolean
  underline?: boolean
  strike?: boolean
  inserted?: boolean
  deleted?: boolean
  mark?: boolean
  small?: boolean
  baseline?: 'normal' | 'sub' | 'super'
  kbd?: boolean
  samp?: boolean
  var?: boolean
  code?: boolean
  link?: string
  color?: ColorName
  background?: ColorName
  lang?: string
  dir?: Dir
  title?: string
  highlight?: HighlightKind
  cloze?: { cloze: string; active: boolean }
}

export type Shape =
  | { kind: 'rect'; x: number; y: number; w: number; h: number }
  | { kind: 'ellipse'; x: number; y: number; w: number; h: number }
  | { kind: 'polygon'; points: { x: number; y: number }[] }

export interface OcclusionNode {
  key: string
  src: string
  alt: string
  width: number
  height: number
  hide: 'all' | 'one'
  masks: { id: string; state: 'covered' | 'active' | 'uncovered'; active: boolean; shapes: Shape[] }[]
}

export interface MediaInfo {
  sha256: string
  available: boolean
}

export interface ShownCard {
  card_id: string
  note_key: string
  deck_id: string
  deck_title: string
  card: CardTree
  media: Record<string, MediaInfo>
  autoplay: boolean
}

export interface TypedComparison {
  typed: string
  expected: string
  correct: boolean
  segments: { kind: 'same' | 'extra' | 'missing'; text: string }[]
}

// ---- notes ----

export interface Part {
  html?: string
  label?: string
  language?: string
  media?: unknown[]
}

export interface Note {
  id: string
  type: NoteType
  tags?: string[]
  language?: string
  media?: unknown[]
  personal?: Part[]
  prompt?: Part[]
  answer?: Part[]
  hint?: Part[]
  typed?: string | boolean
  reverse?: Part[]
  text?: Part[]
  extra?: Part[]
  [field: string]: unknown
}

export interface NoteView {
  key: string
  deck_id: string
  note_id: string
  note: Note
  status: RecordStatus
  imported: boolean
  keep: boolean
}

// ---- browse ----

export type StateFilter = 'new' | 'learning' | 'review' | 'due' | 'suspended' | 'buried' | 'archived'

export interface SearchQuery {
  deck?: string | null
  tags?: string[]
  text?: string | null
  state?: StateFilter | null
  note_type?: string | null
  include_archived?: boolean
  /** Rows to skip (a page). */
  offset?: number
  /** Rows at most; 0 or absent: all. */
  limit?: number
}

/** `search`: matches per state filter (`all`: no filter). */
export interface SearchCounts {
  all: number
  new: number
  learning: number
  review: number
  due: number
  suspended: number
  buried: number
  archived: number
}

/** `search`: one page of rows, the number of matches, and the matches per state. */
export interface SearchPage {
  total: number
  counts: SearchCounts
  rows: CardRow[]
}

export interface CardRow {
  card_id: string
  deck_id: string
  note_key: string
  variant: string
  note_type: string
  sort_field: string
  tags: string[]
  phase: Phase
  due: Due
  interval_days: number
  reps: number
  lapses: number
  suspended: boolean
  buried: boolean
  status: RecordStatus
  position: number
}

export interface ConflictEntry {
  id: string
  record_type: string
  record_id: string
  kind: 'field' | 'whole_record' | 'edit_on_deleted' | 'stale_delete'
  fields: { field_id: number; name: string; current: unknown; proposed: unknown }[]
  open: boolean
}

export type FieldChoice = { choice: 'current' } | { choice: 'proposed' } | { choice: 'value'; value: unknown }

export interface Issues {
  rejected: {
    event_device: string; event_seq: number; seq: number; kind: number; reason: string
    /** The change the rejection lost; only on the device that made it. */
    lost?: { record_type: string; record_id: string; fields: { field_id: number; name: string; value: unknown }[] } | null
  }[]
  conflicts: ConflictEntry[]
}

export interface UserSettingsView {
  settings: {
    timezone: string
    day_start_hour: number
    learn_ahead_mins: number
    new_per_day: number | null
    reviews_per_day: number | null
    new_cards_ignore_review_limit: boolean
    load_balancing: boolean
  }
  typed_answers: boolean
}

export interface PresetView {
  id: string
  name: string
  autoplay: boolean
  preset: {
    new_per_day: number
    reviews_per_day: number
    learning_steps_mins: number[]
    relearning_steps_mins: number[]
    maximum_interval_days: number
    desired_retention: number
    fsrs_parameters: number[]
    leech_threshold: number
    leech_action: 'tag' | 'suspend'
    bury_new: boolean
    bury_reviews: boolean
    bury_interday_learning: boolean
    order: {
      new_gather: 'deck' | 'position_ascending' | 'position_descending' | 'random_notes' | string
      review_order: string
      new_review_mix: string
      interday_learning_mix: string
    }
  }
}

export interface Stats {
  due: DueCounts
  total_cards: number
  new_cards: number
  learning_cards: number
  review_cards: number
  suspended_cards: number
  archived_cards: number
  reviews_today: number
  time_today_ms: number
  forecast: { day: number; learning: number; review: number }[]
  retention: {
    young_passed: number
    young_failed: number
    mature_passed: number
    mature_failed: number
    retention: number | null
    young_retention: number | null
    mature_retention: number | null
  }
  /** Live reviews per day, one year, oldest first, the last one today
   *  (days since 1970-01-01 at the user's day boundary). */
  reviews_per_day: { day: number; reviews: number }[]
  /** Days in a row with reviews, back from today (today counts once it
   *  has one). */
  streak_days: number
  total_reviews: number
}

// ---- import ----

export type Pick = 'learner' | 'package'
export type MissingChoice = 'keep' | 'remove'
export type TargetMode = 'new' | 'update' | 'separate'

export type DeckTarget =
  | { mode: 'auto' }
  | { mode: 'update'; deck_id: string }
  | { mode: 'separate'; deck_id?: string | null }

export interface ImportChoices {
  target?: DeckTarget
  conflicts?: Record<string, Record<string, Pick>>
  note_conflicts?: Record<string, Pick>
  all_conflicts?: Pick | null
  /** Per deck field: `title`, `description`, `language`, `license`. */
  deck_conflicts?: Record<string, Pick>
  missing?: Record<string, MissingChoice>
  all_missing?: MissingChoice | null
  rejected_renames?: string[]
  /** Per note with a new type: old variant → new variant. */
  type_maps?: Record<string, Record<string, string>>
  restore_deleted?: string[]
}

export interface FieldConflict {
  field: string
  /** The version of the last import; null when unknown or absent. */
  base?: unknown
  learner: unknown
  package: unknown
  chosen: Pick
}

export interface NoteUpdate {
  note_id: string
  package_fields: string[]
  tags_added: string[]
  tags_removed: string[]
  conflicts: FieldConflict[]
  /** The cards of the old type, of the new type, and old → new card
   *  (DECK_DESIGN §11 Note type changes). */
  type_change?: { from: string; to: string; old_cards: string[]; new_cards: string[]; mapping: Record<string, string> }
  restored: boolean
  personal_filled: boolean
  merge_invalid: boolean
}

export interface ImportPreview {
  package_id: string
  title: string
  target: {
    deck_id: string
    mode: TargetMode
    default_mode: TargetMode
    candidates: DeckView[]
    title_differs: boolean
  }
  added: string[]
  updated: NoteUpdate[]
  unchanged: string[]
  learner_created: NoteUpdate[]
  missing: { note_id: string; remembered: boolean; choice: MissingChoice }[]
  deleted: string[]
  renames: { old_note: string; new_note: string; accepted: boolean }[]
  cards: { new: string[]; kept: string[]; restored: string[]; archived: string[]; deleted: string[] }
  assets: {
    added: { path: string; size: number }[]
    replaced: { path: string; size: number }[]
    removed: { path: string; size: number }[]
  }
  deck_fields: string[]
  /** Deck fields (title, description, language, license) that you and
   *  the package both changed. */
  deck_conflicts?: FieldConflict[]
  events: number
}

export interface PreparedInfo {
  handle: number
  deckId: string
  title: string
  noteCount: number
}

/** `sync`: what one sync did (crates/wasm `sync`). */
export interface SyncReport {
  rounds: number
  snapshots: number
  repairs: number
  /** The server asked the device to wait. */
  backoff: boolean
  /** Pulled events this version cannot read (SYNC §9.6). */
  blocked: boolean
  /** Up to date with the server. */
  done: boolean
  /** Local changes the server has not confirmed. */
  unacked: number
}

/** The core's error JSON (`{kind, message, problems?}`). */
export interface CoreError {
  kind: string
  message: string
  problems?: { code: string; file?: string; note_id?: string; field?: string; line?: number; message: string; fix?: string }[]
}
