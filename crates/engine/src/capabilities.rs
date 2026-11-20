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
pub const CAPABILITIES: &[&str] = &["story.layout.cells", "table.sourceId"];

/// Whether this build has capability `name`.
pub fn has(name: &str) -> bool {
    CAPABILITIES.contains(&name)
}
