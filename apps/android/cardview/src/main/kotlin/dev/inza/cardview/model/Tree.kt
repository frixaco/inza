@file:OptIn(ExperimentalSerializationApi::class)

package dev.inza.cardview.model

import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonClassDiscriminator

// The card tree of crates/render (src/tree.rs), as it crosses the FFI
// boundary: serde JSON of `Card`. Field names, enum values, and defaults
// mirror the Rust types; serde omits empty and default fields.

/** The decoder for card tree JSON. Strict: an unknown field is an error, so a tree change fails loudly. */
val CardJson: Json = Json {
    ignoreUnknownKeys = false
    classDiscriminator = "type"
}

fun decodeCard(json: String): Card = CardJson.decodeFromString(Card.serializer(), json)

@Serializable
enum class Side {
    @SerialName("front") Front,
    @SerialName("back") Back,
}

@Serializable
enum class NoteType {
    @SerialName("prompt_response") PromptResponse,
    @SerialName("cloze") Cloze,
    @SerialName("occlusion") Occlusion,
}

/** One side of one card: front, note media, answer, personal (DECK_DESIGN §8). */
@Serializable
data class Card(
    @SerialName("note_type") val noteType: NoteType,
    val variant: String,
    val side: Side,
    val lang: String? = null,
    /** How large to draw the front content; the back keeps the front's role. */
    @SerialName("front_size") val frontSize: FrontSize = FrontSize.Normal,
    val front: List<Section>,
    @SerialName("note_media") val noteMedia: List<MediaSlot> = emptyList(),
    val answer: List<Section> = emptyList(),
    val personal: List<PartNode> = emptyList(),
    val typed: List<TypedSlot> = emptyList(),
    val autoplay: List<PlayItem> = emptyList(),
)

/** The size role of the front content (`FrontSize` in tree.rs), decided by the core. */
@Serializable
enum class FrontSize {
    @SerialName("word") Word,
    @SerialName("sentence") Sentence,
    @SerialName("normal") Normal,
}

@Serializable
enum class Field {
    @SerialName("prompt") Prompt,
    @SerialName("answer") Answer,
    @SerialName("hint") Hint,
    @SerialName("reverse") Reverse,
    @SerialName("text") Text,
    @SerialName("extra") Extra,
    @SerialName("mask_answer") MaskAnswer,
}

@Serializable
sealed interface Section {
    @Serializable
    @SerialName("content")
    data class Content(
        val field: Field,
        val collapsed: Boolean = false,
        val parts: List<PartNode>,
    ) : Section

    @Serializable
    @SerialName("occlusion")
    data class Occlusion(val occlusion: OcclusionNode) : Section

    @Serializable
    @SerialName("typed_input")
    data class TypedInput(val slot: Int) : Section

    @Serializable
    @SerialName("typed_results")
    data class TypedResults(val slots: List<Int>) : Section
}

@Serializable
data class PartNode(
    val key: String,
    val label: String? = null,
    val lang: String? = null,
    /** The base direction from the part's language; absent: first strong character. */
    val dir: Dir? = null,
    val blocks: List<Block> = emptyList(),
    val media: List<MediaSlot> = emptyList(),
)

@Serializable
enum class MediaPlacement {
    @SerialName("beside_text") BesideText,
    @SerialName("below_text") BelowText,
    @SerialName("standalone") Standalone,
    @SerialName("note_row") NoteRow,
}

@Serializable
enum class MediaKind {
    @SerialName("image") Image,
    @SerialName("audio") Audio,
    @SerialName("video") Video,
}

@Serializable
data class MediaSlot(
    val key: String,
    val kind: MediaKind,
    val src: String,
    val alt: String? = null,
    val label: String? = null,
    val placement: MediaPlacement,
    /** Natural size in px, when known, so the painter reserves the aspect ratio. */
    val width: Int? = null,
    val height: Int? = null,
)

@Serializable
data class PlayItem(
    val key: String,
    val kind: MediaKind,
    val src: String,
)

@Serializable
data class TypedSlot(
    val slot: Int,
    val expected: String? = null,
    val cloze: String? = null,
)

@Serializable
enum class Dir {
    @SerialName("ltr") Ltr,
    @SerialName("rtl") Rtl,
    @SerialName("auto") Auto,
}

@Serializable
data class BlockAttrs(
    val lang: String? = null,
    val dir: Dir? = null,
    val title: String? = null,
)

@Serializable
sealed interface Block {
    @Serializable
    @SerialName("paragraph")
    data class Paragraph(val inlines: List<Inline>, val attrs: BlockAttrs = BlockAttrs()) : Block

    @Serializable
    @SerialName("heading")
    data class Heading(val level: Int, val inlines: List<Inline>, val attrs: BlockAttrs = BlockAttrs()) : Block

    @Serializable
    @SerialName("blockquote")
    data class Blockquote(val blocks: List<Block>, val attrs: BlockAttrs = BlockAttrs()) : Block

    @Serializable
    @SerialName("div")
    data class Div(val blocks: List<Block>, val attrs: BlockAttrs = BlockAttrs()) : Block

    @Serializable
    @SerialName("code_block")
    data class CodeBlock(
        val language: String? = null,
        val inlines: List<Inline>,
        val attrs: BlockAttrs = BlockAttrs(),
    ) : Block

    @Serializable
    @SerialName("list")
    data class ListBlock(
        val ordered: Boolean,
        val start: Long? = null,
        val reversed: Boolean = false,
        @SerialName("number_type") val numberType: NumberType? = null,
        val items: List<ListItem>,
        val attrs: BlockAttrs = BlockAttrs(),
    ) : Block

    @Serializable
    @SerialName("definition_list")
    data class DefinitionList(val entries: List<DefinitionEntry>, val attrs: BlockAttrs = BlockAttrs()) : Block

    @Serializable
    @SerialName("table")
    data class Table(
        val caption: List<Block> = emptyList(),
        val head: List<TableRow> = emptyList(),
        val body: List<TableRow> = emptyList(),
        val foot: List<TableRow> = emptyList(),
        val columns: Int,
        val attrs: BlockAttrs = BlockAttrs(),
    ) : Block

    @Serializable
    @SerialName("math")
    data class Math(
        val mathml: String,
        val style: Style = Style(),
        val attrs: BlockAttrs = BlockAttrs(),
    ) : Block

    @Serializable
    @SerialName("rule")
    data object Rule : Block
}

@Serializable
enum class NumberType {
    @SerialName("decimal") Decimal,
    @SerialName("lower_alpha") LowerAlpha,
    @SerialName("upper_alpha") UpperAlpha,
    @SerialName("lower_roman") LowerRoman,
    @SerialName("upper_roman") UpperRoman,
}

@Serializable
data class ListItem(
    val marker: String,
    val value: Long? = null,
    val blocks: List<Block>,
    val attrs: BlockAttrs = BlockAttrs(),
)

@Serializable
enum class DefinitionKind {
    @SerialName("term") Term,
    @SerialName("description") Description,
}

@Serializable
data class DefinitionEntry(
    val kind: DefinitionKind,
    val blocks: List<Block>,
    val attrs: BlockAttrs = BlockAttrs(),
)

@Serializable
data class TableRow(val cells: List<TableCell>, val attrs: BlockAttrs = BlockAttrs())

@Serializable
enum class CellScope {
    @SerialName("row") Row,
    @SerialName("col") Col,
    @SerialName("rowgroup") Rowgroup,
    @SerialName("colgroup") Colgroup,
}

@Serializable
data class TableCell(
    val header: Boolean,
    val column: Int,
    val colspan: Int,
    val rowspan: Int,
    val scope: CellScope? = null,
    val blocks: List<Block>,
    val attrs: BlockAttrs = BlockAttrs(),
)

@Serializable
sealed interface Inline {
    @Serializable
    @SerialName("text")
    data class Text(val text: String, val style: Style = Style()) : Inline

    @Serializable
    @SerialName("line_break")
    data object LineBreak : Inline

    @Serializable
    @SerialName("ruby")
    data class Ruby(val base: List<Inline>, val annotation: List<Inline>) : Inline

    @Serializable
    @SerialName("math")
    data class Math(val mathml: String, val style: Style = Style()) : Inline

    @Serializable
    @SerialName("cloze_hole")
    data class ClozeHole(val cloze: String, val text: String, val hint: String? = null) : Inline

    @Serializable
    @SerialName("input")
    data class Input(val slot: Int, val cloze: String? = null, val placeholder: String? = null) : Inline
}

@Serializable
enum class Baseline {
    @SerialName("normal") Normal,
    @SerialName("sub") Sub,
    @SerialName("super") Super,
}

@Serializable
data class ClozeMark(val cloze: String, val active: Boolean)

@Serializable
enum class ColorName {
    @SerialName("red") Red,
    @SerialName("orange") Orange,
    @SerialName("yellow") Yellow,
    @SerialName("green") Green,
    @SerialName("blue") Blue,
    @SerialName("purple") Purple,
    @SerialName("gray") Gray,
}

@Serializable
enum class HighlightKind {
    @SerialName("comment") Comment,
    @SerialName("keyword") Keyword,
    @SerialName("operator") Operator,
    @SerialName("string") String,
    @SerialName("number") Number,
    @SerialName("constant") Constant,
    @SerialName("function") Function,
    @SerialName("type") Type,
    @SerialName("tag") Tag,
    @SerialName("attribute") Attribute,
}

@Serializable
data class Style(
    val bold: Boolean = false,
    val italic: Boolean = false,
    val underline: Boolean = false,
    val strike: Boolean = false,
    val inserted: Boolean = false,
    val deleted: Boolean = false,
    val mark: Boolean = false,
    val small: Boolean = false,
    val baseline: Baseline = Baseline.Normal,
    val kbd: Boolean = false,
    val samp: Boolean = false,
    @SerialName("var") val variable: Boolean = false,
    val code: Boolean = false,
    val link: String? = null,
    val color: ColorName? = null,
    val background: ColorName? = null,
    val lang: String? = null,
    val dir: Dir? = null,
    val title: String? = null,
    val highlight: HighlightKind? = null,
    val cloze: ClozeMark? = null,
)

@Serializable
enum class Hide {
    @SerialName("all") All,
    @SerialName("one") One,
}

@Serializable
data class OcclusionNode(
    val key: String,
    val src: String,
    val alt: String,
    val width: Int,
    val height: Int,
    val hide: Hide,
    val masks: List<MaskNode>,
)

@Serializable
enum class MaskState {
    @SerialName("covered") Covered,
    @SerialName("active") Active,
    @SerialName("uncovered") Uncovered,
}

@Serializable
data class MaskNode(
    val id: String,
    val state: MaskState,
    val active: Boolean,
    val shapes: List<Shape>,
)

@Serializable
data class Point(val x: Double, val y: Double)

@Serializable
@JsonClassDiscriminator("kind")
sealed interface Shape {
    @Serializable
    @SerialName("rect")
    data class Rect(val x: Double, val y: Double, val w: Double, val h: Double) : Shape

    /** The ellipse inside this bounding rectangle. */
    @Serializable
    @SerialName("ellipse")
    data class Ellipse(val x: Double, val y: Double, val w: Double, val h: Double) : Shape

    @Serializable
    @SerialName("polygon")
    data class Polygon(val points: List<Point>) : Shape
}

// The result of crates/render `compare_typed` (src/typed.rs). It is not part
// of the card tree: the core computes it from what the learner typed.

@Serializable
enum class DiffKind {
    @SerialName("same") Same,
    @SerialName("extra") Extra,
    @SerialName("missing") Missing,
}

@Serializable
data class DiffSegment(val kind: DiffKind, val text: String)

@Serializable
data class TypedComparison(
    val typed: String,
    val expected: String,
    val correct: Boolean,
    val segments: List<DiffSegment>,
)
