//! Help topics for `inza help <topic>`.

/// One help topic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelpTopic {
    /// The name used on the command line, such as `cloze`.
    pub name: &'static str,
    /// Other names that find this topic, such as `style` for `color`.
    pub aliases: &'static [&'static str],
    /// One line describing the topic.
    pub summary: &'static str,
    /// The full text, plain text with YAML examples.
    pub text: &'static str,
}

macro_rules! topic {
    ($name:literal, [$($alias:literal),*], $summary:literal) => {
        HelpTopic {
            name: $name,
            aliases: &[$($alias),*],
            summary: $summary,
            text: include_str!(concat!("../help/", $name, ".txt")),
        }
    };
}

const TOPICS: &[HelpTopic] = &[
    topic!(
        "package",
        ["format", "layout", "zip"],
        "Package layout, ZIP files, and load order"
    ),
    topic!(
        "yaml",
        ["quoting"],
        "YAML rules: what is forbidden and when to quote"
    ),
    topic!("deck", ["manifest", "deck.yaml"], "The fields of deck.yaml"),
    topic!(
        "notes",
        ["note", "fields"],
        "Note files and the fields every note has"
    ),
    topic!(
        "content",
        ["parts", "part", "language"],
        "Content: HTML strings and lists of parts"
    ),
    topic!(
        "ids",
        ["id", "identifiers"],
        "IDs and how to keep them stable"
    ),
    topic!("tags", ["tag"], "Hierarchical tags"),
    topic!(
        "html",
        ["mathml", "math", "links"],
        "Allowed HTML and MathML elements and attributes"
    ),
    topic!(
        "color",
        ["colors", "colour", "style"],
        "Color with style on span and mark"
    ),
    topic!(
        "media",
        ["images", "audio", "video", "side", "assets"],
        "Images, audio, video, and side"
    ),
    topic!(
        "prompt_response",
        ["prompt-response", "reverse", "typed", "hint"],
        "Question-and-answer notes and reverse cards"
    ),
    topic!("cloze", ["clozes"], "Cloze notes and cloze spans"),
    topic!(
        "occlusion",
        ["image-occlusion", "masks", "shapes"],
        "Image occlusion notes, masks, and shapes"
    ),
    topic!(
        "cards",
        ["card", "variants", "order"],
        "Which cards a note produces and their order"
    ),
    topic!(
        "updating",
        ["update", "import"],
        "Updating a deck and re-import"
    ),
];

/// Every help topic, in reading order.
pub fn help_topics() -> &'static [HelpTopic] {
    TOPICS
}

/// Looks up a topic by name or alias (case-insensitive).
pub fn help_topic(name: &str) -> Option<&'static HelpTopic> {
    let name = name.trim().to_ascii_lowercase();
    TOPICS
        .iter()
        .find(|t| t.name == name || t.aliases.contains(&name.as_str()))
}
