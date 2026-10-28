// Hooks for the parts of a card this module does not do itself.

import UIKit

/// Lays out MathML. The Rust math crate (inza-math) produces positioned
/// glyphs and lines; an adapter that draws them conforms to this protocol.
/// Without one, the painter shows a placeholder box with the MathML source.
@MainActor
public protocol CardMathRenderer: AnyObject {
    /// A view for `mathml` in the given font size and color, or nil to use
    /// the placeholder. `display` is true for block math. For inline math
    /// the view sits on the text baseline: its `baselineOffset` is the
    /// distance from its bottom edge to the baseline.
    func view(mathml: String, display: Bool, fontSize: CGFloat, color: UIColor) -> (view: UIView, baselineOffset: CGFloat)?
}

/// Loads and plays media. Blob loading comes with the core; without a
/// provider every slot stays a placeholder.
@MainActor
public protocol CardMediaProvider: AnyObject {
    /// Loads an image asset (`src` is the asset path or blob reference).
    func loadImage(src: String, completion: @escaping @MainActor (UIImage?) -> Void)
    /// Plays an audio or video slot.
    func play(_ slot: MediaSlot)
}

/// Everything the host passes to the painter besides the card tree.
@MainActor
public struct CardConfiguration {
    public weak var math: CardMathRenderer?
    public weak var media: CardMediaProvider?
    /// Typed comparisons from the core's `compare_typed`, by slot. Used by
    /// `typed_results` sections on the back.
    public var typedComparisons: [UInt32: TypedComparison]
    /// Draw the card surface (background, border, radius, shadow).
    public var showsSurface: Bool

    public init(
        math: CardMathRenderer? = nil,
        media: CardMediaProvider? = nil,
        typedComparisons: [UInt32: TypedComparison] = [:],
        showsSurface: Bool = true
    ) {
        self.math = math
        self.media = media
        self.typedComparisons = typedComparisons
        self.showsSurface = showsSurface
    }
}
