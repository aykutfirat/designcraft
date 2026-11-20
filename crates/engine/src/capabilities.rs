//! Named features a client can probe (`app.capabilities`) before it relies on them, instead of
//! guessing from the version or from a command's description. A name is added when a feature
//! lands and is never reused for another meaning. `app.capabilities` runs headless and in the app;
//! an older build answers it with an unknown-command error, which a client reads as none of them.

/// Every capability this build has, in the order they landed.
///
/// - `story.layout.cells`: `story.layout {cells: true}` gives each table part (one per frame column
///   the table prints in) the cells it shows: `{row, column, page, rect}` in page space.
/// - `table.sourceId`: a table imported from IDML keeps its `Self` id, reported as `sourceId` by
///   `story.layout`, `table.get` and `document.inspect`; a copy (paste, Duplicate, a duplicated spread)
///   has none, so each `Self` names one object.
/// - `layout.pages.sideChange`: `layout.pages.insert`, `.delete`, `.move`, `layout.section`,
///   `layout.numberingOptions` and `layout.documentSetup` take `sideChange: "outerEdge"`: when a
///   facing page changes side, an object with its centre on the page that crosses one of its left
///   and right edges crosses the same edge by the same amount (outer stays outer, spine stays
///   spine, by the page's side); one on the pasteboard goes past the new outer edge, or past
///   whichever edge has no page beside it; art mirrored, pictures, text and locked objects moved;
///   wrap sides and offsets swap. Every object stays with its page, except one whose page moves
///   between two pages of a spread that doesn't shuffle with no free edge: the command lists it
///   in `changedPage`.
pub const CAPABILITIES: &[&str] = &["story.layout.cells", "table.sourceId", "layout.pages.sideChange"];

/// Whether this build has capability `name`.
pub fn has(name: &str) -> bool {
    CAPABILITIES.contains(&name)
}
