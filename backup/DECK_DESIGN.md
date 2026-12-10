# Open Deck Format

Open Deck is a plain-text flashcard deck format. A person can write a deck by
hand in a text editor, and an AI agent can generate one reliably. This document
is the only Open Deck specification. It has no reduced or extended profile.

The core rule:

> Deck files describe learning content. The app owns rendering.

A deck contains content, media, and stable identifiers. It never contains
templates, CSS, JavaScript, layout settings, or scheduling state.

A deck package is a transfer format. It is used to create, share, and import
decks. After import, the deck in the learner's account is the source of truth,
and the package has no further authority (see
[source of truth](#source-of-truth)).

Sections 1–10 define the format. Section 11 defines how Inza reads and updates
decks. Section 12 lists what the format deliberately leaves out.

## 1. Package

A deck is a directory:

```text
my-deck/
  deck.yaml
  notes/
    basics.yaml
    chapter-02.yaml
  assets/
    images/
    audio/
    video/
```

The same directory may be packed as a ZIP file. The archive must contain
`deck.yaml` at its root or exactly one top-level directory that contains it. A
ZIP is only a container; its contents follow the same rules.

- `deck.yaml` is required.
- `notes/` holds one or more `.yaml` files, in any subdirectory layout. A reader
  loads them in lexical order of their paths (compared by Unicode code point),
  then loads notes in file order. This **load order** is the order in which a
  learner meets new cards. File names and file boundaries carry no other
  meaning; moving a note to another file changes only its position.
- `assets/` holds every image, audio, and video file the notes reference. It
  may be omitted when no note references an asset.
- A package with no note file is invalid (`package.no_note_file`).
- Size limits: one file is at most 100 MiB, and the whole package is at most
  1 GiB. A reader refuses a larger package before it reads the content.

### YAML rules

Files use YAML 1.2 with plain, JSON-compatible values. Comments are allowed.

- Duplicate mapping keys, anchors, aliases, merge keys (`<<`), and custom tags
  are invalid.
- Values are never coerced. A content field written as `19` is a number and is
  invalid; write `"19"`.
- Omit an optional field instead of writing `null`. Empty strings are invalid;
  an empty list (such as `media: []`) is valid.
- Every object rejects fields that this document does not define, at every
  depth. A typo is an error, never silently ignored.

Authoring tips:

- Quote a string that contains `: `, starts with `{`, `[`, `&`, `*`, `!`, `|`,
  `>`, `'`, `"`, `%`, `@`, or a backtick, or could be read as a number or
  boolean.
- Use a block scalar (`|`) for multi-line HTML.

## 2. `deck.yaml`

```yaml
format: open-deck
format_version: 1
id: example/kaishi
title: Kaishi 1.5k
description: Japanese vocabulary with example sentences.
language: en
license: CC BY-SA 4.0
```

| Field | Required | Value |
|---|---|---|
| `format` | yes | The string `open-deck` |
| `format_version` | no | The integer `1` (default `1`). The version of this specification. |
| `id` | yes | [ID](#5-identifiers). Identifies the deck. Use `author/name`. |
| `title` | yes | Text |
| `description` | no | Text |
| `language` | no | [Language tag](#language) for the deck's content |
| `license` | no | Text identifying the deck's license |

Text is a plain string with at least one non-whitespace character. It is shown
literally and is never parsed as HTML.

A reader that does not support a deck's `format_version` rejects the package
and tells the learner to update the app.

`format_version` stays `1` until Inza's release. Before release, this document
changes without a version change.

## 3. Note files

A note file has exactly one field:

```yaml
notes:
  - id: oxygen
    type: prompt_response
    prompt: What is the chemical symbol for oxygen?
    answer: O
```

`notes` is a list of notes. An empty list (`notes: []`) is valid. Note files
have no file-level defaults.

### Fields shared by every note

| Field | Required | Value |
|---|---|---|
| `id` | yes | [ID](#5-identifiers), unique within the deck |
| `type` | yes | `prompt_response`, `cloze`, or `occlusion` |
| `tags` | no | List of tags |
| `language` | no | Language tag for this note's content |
| `media` | no | List of [media](#7-media) not linked to any content |
| `personal` | no | Content. The learner's own notes, such as a mnemonic. Shown last on the back. |

A tag is a non-empty string without whitespace. Tags in one note must be
unique. Tags organize and filter notes; they never change rendering or which
cards a note produces.

Tags are hierarchical: `/` separates levels, as in `jlpt/n5`. A tag includes
its children, so filtering or studying `jlpt` includes `jlpt/n5`. No level may
be empty, so `jlpt/`, `/n5`, and `a//b` are invalid. Use tags for chapters and
sub-decks.

Deck authors do not write `personal`. It exists so a learner can export a deck
with their own notes (see [source of truth](#source-of-truth)).

Each note type adds its own fields, defined in [section 8](#8-note-types).

## 4. Content

Every learner-facing field (`prompt`, `answer`, `reverse`, `hint`, `text`,
`extra`, `personal`, occlusion `prompt`, and mask `answer`) holds **content**.
Content is either an HTML string or a list of **parts**.

A string is the short form. Plain text is valid HTML:

```yaml
prompt: What is ownership?
answer: Each value has one owner.
```

Use a list of parts when pieces of content need their own label, language, or
media:

```yaml
answer:
  - label: Meaning
    html: I (polite, general)
  - label: Example
    html: <mark>私</mark>はアンです。
    language: ja
    media:
      - kind: audio
        src: assets/audio/watashi-sentence.mp3
```

A string is equivalent to a list with one part: `prompt: X` means
`prompt: [{html: X}]`.

### Part fields

| Field | Required | Value |
|---|---|---|
| `html` | see below | [Safe HTML](#6-safe-html) |
| `label` | no | Text shown as a small heading for the part |
| `language` | no | Language tag for this part |
| `media` | see below | List of media linked to this part |

A part must have `html`, a non-empty `media` list, or both. A part with only a
label is invalid. A content list must contain at least one part.

Parts render in list order. Labels are presentation only: they never decide
where media goes, what is hidden, or how a card behaves. Renaming every label in
a deck changes nothing except the visible headings.

### Language

A language tag is a BCP 47 tag such as `en`, `ja`, or `pt-BR`. Content language
is inherited from the nearest of: the part's `language`, the note's `language`,
the manifest's `language`. A `lang` attribute inside HTML overrides it for that
element. Readers use the language for fonts, line breaking, and text-to-speech.

## 5. Identifiers

An ID is a non-empty string with no whitespace, control characters, `:`, `{`,
or `}`. IDs are case-sensitive. Any script is allowed: `kaishi-0002-私` is a
valid ID.

| ID | Unique within |
|---|---|
| Deck `id` | All decks. Use `author/name`, such as `tofugu/kana`. |
| Note `id` | The deck |
| Cloze ID (`c1` in `data-cloze="c1"`) | The note |
| Mask `id` | The note |

IDs are how a reader keeps review history when a deck changes. The rules for
keeping them stable are in [section 10](#10-updating-a-deck).

## 6. Safe HTML

HTML in a deck is a fragment, not a document. It describes meaning; the app
decides how it looks.

Allowed elements:

```text
p br hr h1 h2 h3 h4 h5 h6 div span blockquote pre code
strong b em i u s ins del mark small sub sup kbd samp var
ul ol li dl dt dd table caption thead tbody tfoot tr th td
a ruby rt rp
```

Allowed MathML elements:

```text
math mrow mi mn mo mtext mspace mfrac msqrt mroot
msub msup msubsup munder mover munderover
mtable mtr mtd mpadded mphantom
```

Allowed attributes:

- `lang`, `dir`, and `title` on any allowed element.
- `href` on `a`.
- `start`, `reversed`, and `type` on `ol`; `value` on `li`.
- `colspan`, `rowspan`, and `scope` on `th` and `td`.
- `data-language` on `code`, naming the programming language for highlighting.
- `display` on `math`; `mathvariant` on MathML elements.
- `data-cloze` on `span`, only in the `text` of a `cloze` note. See
  [`cloze`](#cloze).
- `style` on `span` and `mark`, with color only. See [color](#color).

Links must use absolute `https:`, `http:`, or `mailto:` URLs.

Everything else is invalid, including full documents, comments, `class`,
any other `style`, `id`, event handlers, scripts, forms, frames, embedded objects, and
`img`, `audio`, and `video` elements. Images, audio, and video are always
[media](#7-media), never HTML.

Write `&lt;` for a literal `<` and `&amp;` for a literal `&`.

### Emphasis

Use `<mark>` for the text a piece of content is about, such as the target word
inside an example sentence:

```yaml
html: あなたはトム<mark>さん</mark>ですか。
```

Use `<strong>` and `<em>` for ordinary emphasis. The app decides how each looks.

### Color

Use the standard `style` attribute when color carries meaning, such as
grammatical gender or pitch accent:

```yaml
html: '<span style="color: blue">der</span> Tisch'
```

- `style` is allowed only on `span` and `mark`.
- It may set only `color` and `background-color`, each at most once.
- Each value is one of the CSS color names `red`, `orange`, `yellow`, `green`,
  `blue`, `purple`, or `gray`.

Any other property or value is invalid. A browser renders this markup as it
is. Native renderers map each name to a shade that is readable in light and
dark mode. On `mark`, `background-color` replaces the default highlight.

A `style` value contains `: `, so quote the YAML string or use a block scalar
(see [YAML rules](#yaml-rules)).

## 7. Media

A media item references one file under `assets/`.

```yaml
- kind: image
  src: assets/images/knee.webp
  alt: Front view of a knee joint

- kind: audio
  src: assets/audio/watashi.mp3
  label: Word audio

- kind: video
  src: assets/video/fold.mp4
  label: How to fold the corner
```

| Field | Kinds | Required | Value |
|---|---|---|---|
| `kind` | all | yes | `image`, `audio`, or `video` |
| `src` | all | yes | Asset path |
| `alt` | image | yes | Text describing the image |
| `label` | audio, video | no | Text naming the recording for accessibility |
| `side` | all | no | `front`, `back`, or `both` (default `both`) |

- Images include GIF, animated WebP, and SVG. SVG is always displayed as an
  image, never inserted as markup.
- A deck cannot make media play. Autoplay is a learner setting (see
  [rendering](#rendering)).
- An asset path starts with `assets/`, uses `/` separators, and has no `..`
  segments, backslashes, or URL scheme. Remote and `data:` URLs are invalid.
- Several media items may reference the same file.

### Linked and standalone media

Where a media item is written decides what it belongs to.

**Linked media** sits inside a part that has `html`. It belongs to that piece
of content, whatever the content is: a word, a sentence, a code sample, a
formula. The app places audio controls next to the part's text and places
images and videos directly below it, inside the same part.

```yaml
prompt:
  - html: 私
    media:
      - kind: audio
        src: assets/audio/watashi.mp3
```

**Standalone media** belongs to no particular content. There are two forms:

- A **media-only part** (a part without `html`) renders at its own position in
  the content list. Use it to place a picture between two paragraphs, or to make
  a prompt that is only a recording.
- **Note-level `media`** renders as its own row between the card's front content
  and its answer.

```yaml
answer:
  - html: This is the finished fold.
  - media:
      - kind: image
        src: assets/images/fold.webp
        alt: The finished paper fold
  - html: Notice where the two corners meet.
```

Linking is per part. To link audio to a whole sentence while showing which word
it practises, put the audio on the sentence part and wrap the word in `<mark>`.

### Front, back, and `side`

"Front" is a card before the learner reveals the answer. "Back" is the same card
after the reveal. The back keeps the front's content visible and adds the answer
below it.

Each content field has a fixed visibility, listed with each note type in
[section 8](#8-note-types). A media item is visible only when **both** its
container is visible and its `side` allows it:

| `side` | Visible |
|---|---|
| `both` (default) | Whenever its container is visible |
| `front` | Only before the reveal |
| `back` | Only after the reveal |

`side` exists for media that would give the answer away. Audio of a vocabulary
word on the front would let the learner hear the reading they are meant to
recall, so mark it `side: back`. Its play button then appears next to the word,
but only after the reveal:

```yaml
prompt:
  - html: 私
    media:
      - kind: audio
        src: assets/audio/watashi.mp3
        side: back
```

`side: front` on media in a field that only appears after the reveal can never
show and is invalid.

## 8. Note types

There are three note types. Each describes a different review interaction.
Subject matter belongs in decks and tags, not in note types.

Each card renders as:

```text
front area → visible note-level media → answer area (after reveal)
           → personal (after reveal)
```

`prompt_response` and `cloze` notes can ask the learner to type the answer (see
[typed answers](#typed-answers)).

### `prompt_response`

A question and its answer.

| Field | Required | Visible |
|---|---|---|
| `prompt` | yes | Front and back |
| `answer` | yes | Back |
| `hint` | no | Front, collapsed until the learner opens it |
| `typed` | no | Text. The expected typed answer for the forward card. |
| `reverse` | no | See below |

```yaml
- id: oxygen
  type: prompt_response
  prompt: What is the chemical symbol for oxygen?
  answer: O
```

The note produces one card with variant ID `""` (empty).

`prompt` must show something before the reveal: at least one part with `html`,
or media whose `side` is `front` or `both`.

`hint` is a cue for a learner who is stuck, such as the first letter or the
word class. It shows on the forward card only. Media in `hint` must not use
`side: back`.

#### Reverse cards

`reverse` adds a second card that asks in the opposite direction. Its value is
content: exactly what the reverse card shows on its front.

```yaml
- id: kaishi-0002-私
  type: prompt_response
  prompt: 私
  answer: I (polite, general)
  reverse: I (polite, general)
```

The reverse card has variant ID `reverse`:

| Area | Forward card | Reverse card |
|---|---|---|
| Front | `prompt` | `reverse` |
| Back | `prompt`, then `answer` | `reverse`, then `prompt`, then `answer` |

On the reverse card, `prompt` appears only after the reveal, so media in it with
`side: front` does not show there. `reverse` follows the same rule as `prompt`:
it must show something before the reveal. On the reverse card's back, a part of
`answer` whose `html` is equal to a part of `reverse` is not shown again.

Write `reverse` so it does not contain the answer. Removing `reverse` later
removes the reverse card (see [section 10](#10-updating-a-deck)).

### `cloze`

Text with hidden pieces. Each cloze ID becomes one card.

| Field | Required | Visible |
|---|---|---|
| `text` | yes | Front and back, with clozes hidden or shown |
| `extra` | no | Back |
| `typed` | no | The boolean `true`. The learner types each hidden answer. |

```yaml
- id: ownership
  type: cloze
  text: In Rust, each value has <span data-cloze="c1">one owner</span> at a time.
```

A cloze is a `span` with a `data-cloze` attribute inside the `html` of `text`.
The attribute value is the cloze ID. The span's content is the answer. An
optional `title` is the hint:

```yaml
text: The capital of France is <span data-cloze="c1" title="city">Paris</span>.
```

- Each distinct cloze ID produces one card whose variant ID is the cloze ID.
  Cards are created in order of each ID's first appearance.
- Repeating an ID puts all its occurrences on the same card.
- On a card's front, every occurrence of its ID is shown as `[…]`, or as
  `[hint]` when it has a hint. Clozes with other IDs show their answers.
- On the back, every answer is shown, followed by `extra`.
- The answer must contain non-whitespace text and may contain inline HTML, such
  as `<span data-cloze="c1"><ruby>私<rt>わたし</rt></ruby></span>`.
- The hint (`title`) is plain text with at least one non-whitespace character.
  On a cloze span, `title` is shown only as the hint, never as a tooltip.
- A cloze span cannot contain another cloze span and cannot span two parts.
- `data-cloze` is valid only on `span`, and only in the `text` of a `cloze`
  note. Its value is an [ID](#5-identifiers).
- `text` must contain at least one cloze span.

Media belongs to the note, not to one cloze: an image on the note appears on
every card the note produces. Audio that speaks a hidden answer should use
`side: back`.

```yaml
- id: wa-topic
  type: cloze
  language: ja
  text:
    - html: 私<span data-cloze="c1">は</span>アンです。
      media:
        - kind: audio
          src: assets/audio/watashi-sentence.mp3
          side: back
  extra: は marks the topic of the sentence.
```

### `occlusion`

An image with regions to recall. Each mask becomes one card.

| Field | Required | Visible |
|---|---|---|
| `prompt` | no | Front and back |
| `image` | yes | Front and back |
| `masks` | yes | Covered as `hide` describes |
| `hide` | no | `all` (default) or `one` |
| mask `answer` | yes | Back, for the active mask only |
| `extra` | no | Back |

```yaml
- id: knee-ligaments
  type: occlusion
  prompt: Name the covered ligament.
  image:
    src: assets/images/knee.png
    alt: Knee ligament diagram
  masks:
    - id: acl
      answer: Anterior cruciate ligament
      shapes:
        - {kind: rect, x: 510, y: 320, w: 180, h: 70}
    - id: meniscus
      answer: Medial meniscus
      shapes:
        - {kind: ellipse, x: 300, y: 600, w: 160, h: 60}
        - {kind: polygon, points: [[700, 610], [860, 600], [850, 660], [710, 670]]}
```

- `image` has exactly `src` and `alt`. The image must be a still image with
  known pixel dimensions.
- `masks` has at least one mask. Each mask has exactly `id`, `answer`, and
  `shapes`. Each mask produces one card whose variant ID is the mask ID.
- `shapes` has at least one shape. All shapes of a mask are covered and
  uncovered together, so one mask can cover a structure that appears in several
  places.
- Coordinates are in the image's natural pixels, with `(0, 0)` at the top-left
  corner. A shape may extend past the image edge and is clipped, but it must
  overlap the image.

| Shape `kind` | Fields |
|---|---|
| `rect` | `x`, `y` (top-left corner), `w`, `h` (greater than zero) |
| `ellipse` | `x`, `y`, `w`, `h`: the bounding rectangle, as for `rect` |
| `polygon` | `points`: at least three `[x, y]` pairs, not self-intersecting |

`hide` decides what the front covers:

| `hide` | Front | Back |
|---|---|---|
| `all` | Every mask is covered; the active mask is highlighted | The active mask is uncovered; the others stay covered |
| `one` | Only the active mask is covered | The active mask is uncovered |

`all` stops the learner from reading the answer off nearby labels. It is
Anki's default. Use `one` when the other regions are context the learner needs.

On the back, the active mask's `answer` is shown. A mask's `answer` is content,
so it can carry linked media that appears only on that mask's card, such as the
pronunciation of one cell of a kana chart.

### Typed answers

A typed answer makes the learner produce the answer before the reveal.

- **`prompt_response`:** with `typed`, the forward card's front has a text
  input. The reverse card has no input.
- **`cloze`:** with `typed: true`, each hidden occurrence on the front is a text
  input. The expected answer is the cloze answer's text without HTML tags; the
  content of `rt` and `rp` is left out.

On the reveal, Inza shows the typed text against the expected answer with each
difference marked. Leading and trailing whitespace is ignored, and both texts
are compared in Unicode NFC form. The learner still chooses the grade. A
learner setting can turn typing off.

## 9. Cards

A note produces cards. Each card has an identity made of three parts:

```text
(deck id, note id, variant id)
```

| Note type | Variant IDs |
|---|---|
| `prompt_response` | `""`, plus `reverse` when `reverse` is present |
| `cloze` | One per distinct cloze ID |
| `occlusion` | One per mask ID |

Cards from the same note are **siblings**.

New cards follow the [load order](#1-package) of their notes. Within a note,
cards follow the order of the variant IDs in the table: the forward card before
the reverse card, clozes in order of first appearance, and masks in list order.

A reader stores scheduling and review history against a card's identity, never
against its content or its position in a file.

## 10. Updating a deck

A deck grows and changes over time. Every package is a **complete snapshot** of
the deck, never a patch. A note, cloze, mask, `reverse`, or asset missing from a
new version has been removed. A reader may still let the learner keep a removed
note (see [import and update](#import-and-update)).

Readers keep a learner's review history by matching card identities between
versions. Authors and generators must keep identities stable:

- The deck `id` identifies the deck, independently of its title, directory
  name, or ZIP file name. Change it only to create a separate deck.
- Keep each note's `id` when editing the note's content, tags, media, or file.
- Do not renumber cloze IDs or mask IDs when inserting, removing, or reordering
  items. Adding a cloze between `c1` and `c2` makes it `c3`.
- Never reuse an ID for an unrelated learning task. Give new tasks new IDs.
- Editing content never changes identity. Fixing a typo, rewording an answer,
  replacing an image, or moving a mask keeps the card and its history.
- Changing an ID is a removal plus an addition. The format has no alias or
  rename mechanism. History stays with the old ID and returns if the old ID
  returns. A reader may offer to move it (see
  [import and update](#import-and-update)).
- Every asset a note references must be in the package, even if an earlier
  version already contained it.

Agents generating or regenerating a deck must read the existing notes first and
keep their IDs. Deriving IDs from a stable key (such as `kaishi-0002-私`) is
safer than numbering notes by position.

## 11. Reader behaviour in Inza

This section is not part of the file format. It defines what Inza guarantees
when it reads Open Deck packages.

### Validation

Inza rejects a whole package and lists every problem, each with its file path,
note ID, and field path, when:

- The `format_version` is not supported.
- A required file or field is missing, or a field is unknown at any depth.
- A value has the wrong type, required text is empty, or YAML uses a construct
  that [section 1](#yaml-rules) forbids.
- A note ID, mask ID, tag within a note, or mapping key is duplicated.
- A note type, media kind, shape kind, `hide` value, `style` property, or
  color name is unsupported.
- An ID contains a forbidden character.
- HTML contains an element, attribute, or URL scheme outside the allowlist.
- A cloze span is malformed or nested, or `text` has no cloze.
- A content field cannot show anything in the state where it must, or media has
  a `side` it can never be visible with.
- A shape has invalid geometry, or the occlusion image is not a usable still
  image.
- An asset is missing, unreadable, or outside `assets/`.

Inza validates HTML when importing and sanitizes it again before rendering.

Inza reads an image's pixel dimensions from its header while it streams the
file, and does not hold the file in memory: the PNG, JPEG (with its EXIF
orientation), GIF, or WebP header, or for an SVG the absolute `width` and
`height` of the root `svg` tag. An SVG whose root tag is longer than 64 KiB
has no known pixel dimensions.

### Import and update

Importing a deck whose `id` is new adds it. Importing a deck whose `id` already
exists updates that deck. Both follow the same steps:

1. **Prepare.** Read the whole package, validate every note and asset, and hash
   note content and asset bytes. Nothing is written yet.
2. **Preview.** Compare against the stored deck and show what will change:
   - The target deck (see [deck matching](#deck-matching)).
   - Notes added and updated, including note type changes.
   - Conflicts between learner edits and the package (see
     [learner edits](#learner-edits)).
   - Notes missing from the package, with **Keep** or **Remove** for each.
   - Notes the learner deleted that the package contains again.
   - Possible renames.
   - Cards new, kept, restored from the archive, and removed.
   - Assets added, replaced, and removed, with sizes.

   Formatting-only changes (indentation, comments, key order) do not count as
   changes. A change of position only updates the new-card order.
3. **Apply.** After the learner confirms, write everything in one database
   transaction. If anything fails or the app closes, the previous version stays
   complete and usable. There is never a half-updated deck.

#### Deck matching

When the package's deck `id` matches a stored deck, the preview offers
**Update this deck** or **Import as a separate deck**. When the titles differ,
the preview warns that the decks may be unrelated, and the default is Import as
a separate deck. A separate deck remembers the package's deck `id`, so a later
import of that `id` asks which deck to update.

#### Notes

Notes are matched by note ID within the deck. A note has a **base** when an
earlier import brought it into the deck: the base is the note content of the
last import. Notes that the learner created have no base.

| In the new package | Stored | Result |
|---|---|---|
| Present | No | Added |
| Present | Yes, with a base | Updated; [learner edits](#learner-edits) are kept |
| Present | Yes, created by the learner | The whole note is one conflict |
| Present | Deleted by the learner | Skipped by default; the learner can restore it |
| Absent | Yes, with a base | The learner chooses Keep or Remove |
| Absent | Created by the learner | No change |

- **Keep** is the default. It leaves the note and its cards unchanged. Inza
  remembers the choice and does not ask again in later imports. If a later
  package contains the note ID again, the note is updated as usual.
- **Remove** moves the note to the deck's archive, with its last content. Its
  cards follow the card rules below. The learner can restore the note from the
  archive at any time; it then behaves as a kept note.
- The learner can choose Keep or Remove for each note, or for all notes at once.

**Renames.** When a missing note and an added note have the same content, the
preview pairs them as a possible rename. For a pair, the default is to move the
cards' scheduling and history to the new note, matched by variant ID, and to
remove the old note. The learner can reject the pair.

**Note type changes.** When the package changes a note's type, its variant IDs
change. The preview lists the old cards and the new cards. The learner can map
each old card to a new card, which moves its scheduling and history. Unmapped
old cards follow the card rules below. Without a choice, cards with the same
variant ID map to each other, and the others are unmapped.

#### Learner edits

An update never silently discards a learner's edit. Inza compares three versions
of each field: base, stored, and package. A field is every top-level note field
except `id`, `type`, and `personal`, and each mask.

| Learner changed the field | Package changed the field | Result |
|---|---|---|
| No | No | No change |
| No | Yes | Package version |
| Yes | No | Learner version |
| Yes | Yes, to the same value | No conflict |
| Yes | Yes, to a different value | Conflict |

- The preview shows each conflict side by side: the learner version, the
  package version, and what each changed from the base. The default is the
  learner version. The learner can choose per field, per note, or for all
  conflicts at once.
- `tags` merge per tag. A tag that one side added is added; a tag that one side
  removed is removed. Tags never conflict.
- `personal` belongs to the learner. An update fills it from the package only
  when the stored note has no `personal`.
- If the package changes the note type and the learner edited the note, the
  whole note is one conflict.
- After the update, the package content becomes the new base, so a kept edit is
  still a learner edit in the next import.
- Edits from the apps, the CLI, the MCP server, and the API are all learner
  edits.

#### Cards

Cards are matched by identity:

| In the new package | Stored | Result |
|---|---|---|
| Present | No | New card |
| Present | Active | Keeps scheduling and history; shows new content |
| Present | Archived | Restored with its scheduling and history |
| Absent, or note removed | Answered at least once | Archived |
| Absent, or note removed | Never answered | Deleted |

A card is absent when its note is updated but no longer produces that variant,
for example when a cloze or mask is removed.

- **An import never changes scheduling or review history.** Content updates
  keep each card's schedule. Resetting a card's schedule is a separate action,
  and a reset card still counts as answered.
- **Archived cards** keep their identity, scheduling, review events, and last
  content. They are excluded from study and counts. The learner can read an
  archived card with its history; it can be studied again when its identity
  returns or its note is restored.
- **New-card order** follows the latest package. The package's new cards come
  first, in package order; new cards from added notes take their package
  position. The new cards that the package does not order follow them. First
  come the cards of notes the learner created and of notes the package no
  longer contains that the learner kept, in the order they had. Then come the
  learner's own cards of a package note (such as a cloze the learner added),
  in package order. Only cards that stay after the import count, so the same
  package again changes no position. A note the learner creates
  is placed after the cards that exist then. The learner can change the order
  in deck settings.
- Permanently deleting reviewed history is a separate, explicit action, never
  part of an import.
- An update replaces assets whose bytes changed and removes assets no note
  references.

### Source of truth

A package only brings a deck into Inza. After import, the deck in the learner's
account is the source of truth. Inza does not keep a link to the package, does
not read it again, and never writes back to it.

- **Edits.** The apps, the CLI, the MCP server, and the API all edit the stored
  deck. Sync carries these edits to every device. All edits follow the same
  identity rules as imports; removing a reviewed cloze archives its card.
- **Deletes.** When the learner deletes a note, Inza keeps a record of its ID,
  so a later import does not add it back without asking. Its reviewed cards are
  archived, as in an import.
- **Updates.** Importing a package with an existing deck `id` is an update to
  the stored deck, as described in [import and update](#import-and-update).
  Package changes merge into the stored notes, and learner edits are kept
  unless the learner chooses otherwise. The learner decides what happens to
  notes the package no longer contains.
- **Export.** Inza can write any stored deck as a package, with every deck,
  note, cloze, and mask ID kept. `personal` is exported only when the learner
  chooses to include it. Use an export to share a deck, or to edit it as files
  and import it again.

### Authoring help

Most learners never write markup: the app editor creates clozes, colors, and
tags with buttons and pickers. People who write files by hand and AI agents
learn the format from these channels:

- **Validator errors.** Every error names the file, note ID, and field path,
  says what is wrong, and shows the corrected text. Common mistakes, such as a
  `class` attribute, a color outside the palette, or an empty tag level, have
  their own messages.
- **CLI.** `inza deck new` creates a starter deck with one example of each note
  type. `inza deck check` validates a deck; `--json` gives output that agents
  can read. `inza help <topic>`, such as `inza help cloze`, prints the rules
  with examples.
- **JSON Schema** for `deck.yaml` and note files, so editors autocomplete fields
  and mark errors while typing. The validator still checks the HTML inside
  strings.
- **MCP.** Tool descriptions include short examples, a read-only resource
  returns the format rules, and write tools return the same validator errors.
- **This document** is the full reference.

### Review history

Inza records every answer as a review event, together with the card's new
schedule, in one transaction. Review events are kept for archived cards. They
are what the FSRS optimizer learns from.

### Sibling burying

Each deck has three settings, as in Anki. All are off by default.

| Setting | When a card is answered |
|---|---|
| Bury new siblings | Its new siblings wait until the next day |
| Bury review siblings | Its review siblings wait until the next day |
| Bury interday learning siblings | Its siblings in interday learning steps wait until the next day |

Cards in learning or relearning steps shorter than one day are never buried.
Burying only delays a card; it never changes its schedule.

### Rendering

Inza provides the layout for front and back, responsive sizing, dark mode,
colors, audio and video controls, image sizing, code highlighting, MathML, and
accessible labels. Hidden cloze answers are absent from the rendered card, not
merely invisible. Deck authors never manage layout.

**Autoplay** is a learner setting for each deck, on by default, as in Anki.
When a card appears, Inza plays the audio and video visible on the front, in
content order. On the reveal, it plays the media that becomes visible, in
content order. A replay control and key play the media of the current side
again.

## 12. Not in this format

These are deliberately left out. Each would add rules without a demonstrated
need.

| Left out | Instead |
|---|---|
| Templates, deck CSS, JavaScript | The app renders semantic content |
| Markdown, TeX | Safe HTML and MathML |
| Content roles and rendering weights | Part order and containment |
| Per-word media anchors | Link to the part; mark the word with `<mark>` |
| File-level defaults, sub-decks | Explicit fields on each note; hierarchical tags |
| Structured references | Ordinary links in content |
| Provenance or generator metadata | Keep it in the authoring source |
| Media per cloze card | Note media; occlusion masks carry their own media |
| Autoplay and player settings | Learner settings in the app |
| Remote assets, URL loading | Self-contained packages |
| ID aliases and rename tracking | Stable IDs; archived history; renames suggested in the preview |
| Deck version or revision fields | Content comparison |
| CSS beyond color | Seven named colors in `style` |
| Scheduling state in deck files | Stored by the reader |

## 13. Complete example

```yaml
# deck.yaml
format: open-deck
id: example/kaishi
title: Kaishi 1.5k
language: en
```

```yaml
# notes/0001-0250.yaml
notes:
  # The short form: one line per note.
  - {id: oxygen, type: prompt_response, prompt: "Symbol for oxygen?", answer: O}

  # Parts with linked media and a reverse card.
  - id: kaishi-0002-私
    type: prompt_response
    tags: [jlpt/n5, pronoun]
    prompt:
      - html: 私
        language: ja
        media:
          - kind: audio
            src: assets/audio/watashi.mp3
            label: Word audio
            side: back
    answer:
      - label: Meaning
        html: I (polite, general)
      - label: Reading
        html: <ruby>私<rt>わたし</rt></ruby>
        language: ja
      - label: Example
        html: <mark>私</mark>はアンです。
        language: ja
        media:
          - kind: audio
            src: assets/audio/watashi-sentence.mp3
            label: Sentence audio
          - kind: image
            src: assets/images/jikosyoukai_man.webp
            alt: A man introducing himself to three people
      - label: Translation
        html: I am Ann.
      - label: Notes
        html: Can also be read わたくし (formal) and あたし (feminine).
    reverse: I (polite, general)

  # A cloze with audio held back until the reveal.
  - id: wa-topic
    type: cloze
    language: ja
    text:
      - html: 私<span data-cloze="c1">は</span>アンです。
        media:
          - kind: audio
            src: assets/audio/watashi-sentence.mp3
            side: back
    extra: は marks the topic of the sentence.

  # A typed answer with a hint and a color for grammatical gender.
  - id: de-tisch
    type: prompt_response
    prompt: table
    hint: Masculine
    answer:
      - html: '<span style="color: blue">der</span> Tisch'
        language: de
    typed: der Tisch

  # A typed cloze with a cloze hint.
  - id: rust-move
    type: cloze
    typed: true
    text: Assigning a <code>String</code> to another variable <span data-cloze="c1" title="verb">moves</span> it.

  # A code card using HTML.
  - id: rust-borrow-scope
    type: prompt_response
    prompt: |
      <p>Does this compile?</p>
      <pre><code data-language="rust">let r1 = &amp;s;
      let r2 = &amp;mut s;
      println!("{r1}");</code></pre>
    answer: No. <code>r1</code> is still used after the mutable borrow begins.
```
