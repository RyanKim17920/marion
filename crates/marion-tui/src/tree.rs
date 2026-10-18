//! §5.6's *"tree pane, content pane"*, and M5 clause 3's greying.
//!
//! # What this module is, and the one thing it deliberately is not
//!
//! §9's M5 asks for *"`marion doctor` reporting their differing capabilities **and the UI greying
//! out what they cannot do**"*. Two halves, and only the second is here. The first is
//! `marion_supervisor::doctor`, and **this module has no capability table of its own** — it does
//! not know what a harness is, it cannot look one up, and it is given no dependency
//! that would let it — see this crate's manifest. A [`Node`] arrives with its [`Action`]s already decided, each carrying the
//! `available` bit somebody else computed, and all this file does is choose two styles.
//!
//! That is the structural answer to the failure the increment brief names: *"a UI that greys from
//! its own copy will drift from doctor's"*. It cannot have a copy. The place the decision is
//! actually made is `marion_supervisor::doctor::capabilities_at`, which doctor's own rows are built
//! from, and `the_trees_greying_is_doctors_own_answer_at_every_key` is what holds the two together.
//!
//! # Ordering, and why a node is never dropped
//!
//! [`Tree::new`] is a depth-first walk in input order, and its post-condition is that **every input
//! node appears exactly once**. That is not tidiness. `tree/subscribe` hands back a flat
//! `Vec<NodeSummary>` whose `parent_id` may name a node the same snapshot does not contain — §4.2's
//! compaction, or a parent the caller is not authorized to see — and a walk that only descended
//! from `parent == None` would silently omit the whole subtree beneath it. An operator would see a
//! tree missing a running agent and have no way to tell that from the agent not existing.
//!
//! So an unreachable node is a **root**: rendered at depth 0 with the connector that says its
//! parent is elsewhere, rather than not rendered. A cycle — which the journal's immutable
//! `parent_id` (§7.5) should make impossible and which this module refuses to trust anyway — is
//! broken by the visited set and its members are appended, again rather than dropped.
//!
//! # One grey
//!
//! An unavailable action is [`greyed`]'s one explicit mid grey — greyed and not struck, because a
//! strikethrough says *cannot* and §3.3's answer is *unmeasured*. [`Tone::Unknown`] wears the same
//! grey, for the same reason.

use ratatui::layout::Rect;
use ratatui::style::{Color, Style};

/// One thing an operator could ask a node to do, and whether this node's harness can.
///
/// `name` is a `String` rather than a `&'static str` so that this crate is not the place §3.3's
/// ten field names are written down a second time. They come from
/// `marion_harness::Capabilities::granted`'s vocabulary, through the supervisor, and a copy here
/// would be the second table the module doc says does not exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub name: String,
    /// False means **greyed**: §3.3's *degrade visibly*. It says "marion has not measured this on
    /// this node's surfaces", never "the harness cannot" — the distinction `marion doctor`'s notes
    /// carry in prose and ten bools cannot.
    pub available: bool,
}

impl Action {
    pub fn new(name: impl Into<String>, available: bool) -> Self {
        Self {
            name: name.into(),
            available,
        }
    }
}

/// One node, as a tree row.
///
/// Deliberately stringly-typed. `marion-tui` does not depend on `marion_core::proto` and must not:
/// the render path is `ratatui` and a grid, and a widget that knew `NodeState`'s variants would be
/// a second place the wire vocabulary is interpreted. The supervisor projects; this draws.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    /// §7.5's immutable parent, or `None` for a root. A parent naming a node not in the same
    /// snapshot is treated as `None` — see the module doc.
    pub parent: Option<String>,
    /// What to show. The node's name where it has one; its agent type and a short id where it
    /// does not. Never the whole id: a UUID is wider than the tree column.
    pub label: String,
    /// The node's state, already rendered. One short word.
    pub state: String,
    /// What kind of state that word is, decided by whoever rendered it. See [`Tone`].
    pub tone: Tone,
    pub actions: Vec<Action>,
    /// One caveat about the key the actions were decided at, appended to the strip — *"harness
    /// version unknown"*, for a node whose version marion never read. A `String` for the same
    /// reason [`Action::name`] is one: the words are the supervisor's.
    pub note: Option<String>,
}

/// The kind of state a row is in, for the glyph and colour it is drawn with.
///
/// Five kinds and no more, and **decided by the caller** with the state word: this crate cannot
/// read a state word any more than it can read a capability name (see the module doc), so the
/// supervisor says *which* of these a state is and this only says how each looks. The glyph is
/// the load-bearing half — an operator on a monochrome terminal, or one who cannot tell red from
/// green, scans the column for it — and the colour is the same fact again where there is colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// The process is there and doing something, or about to: spawning, ready, running, idle.
    Live,
    /// Waiting on somebody — a permission, an answer, its own descendants.
    Blocked,
    /// Finished, and well.
    Done,
    /// Finished badly: failed, timed out, killed.
    Failed,
    /// marion does not claim to know: orphaned, reaped, cancelled, unreported.
    Unknown,
}

impl Tone {
    /// One column wide, and distinct per tone: see [`Tone`] for why the glyph is not decoration.
    pub fn glyph(self) -> &'static str {
        match self {
            Tone::Live => "●",
            Tone::Blocked => "◐",
            Tone::Done => "✓",
            Tone::Failed => "✗",
            Tone::Unknown => "?",
        }
    }

    /// The colour, where the terminal has one. [`Tone::Done`] is deliberately the default
    /// foreground: a forest of finished nodes should recede so the live and the failed stand out.
    /// [`Tone::Unknown`] is [`greyed`]'s grey, because the two mean the same thing — marion has
    /// not measured this — and one grey is a vocabulary where two would be a puzzle.
    pub fn style(self) -> Style {
        match self {
            Tone::Live => Style::default().fg(Color::Green),
            Tone::Blocked => Style::default().fg(Color::Yellow),
            Tone::Done => Style::default(),
            Tone::Failed => Style::default().fg(Color::Red),
            Tone::Unknown => greyed(),
        }
    }
}

/// The flattened tree, plus the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tree {
    nodes: Vec<Node>,
    /// Indices into [`Self::nodes`], in render order.
    order: Vec<usize>,
    /// Indentation depth per entry of [`Self::order`], parallel to it.
    depth: Vec<u16>,
    /// The connector prefix per entry of [`Self::order`], parallel to it — see [`prefixes`].
    prefix: Vec<String>,
    /// An index into [`Self::order`], not into [`Self::nodes`]: the cursor moves by *rows*.
    cursor: usize,
}

impl Tree {
    /// Flatten `nodes` depth-first in input order.
    ///
    /// **Total**: every input node lands in the order exactly once, whatever its `parent` says.
    /// See the module doc for why that is a correctness property and not politeness.
    pub fn new(nodes: Vec<Node>) -> Self {
        let index = |id: &str| nodes.iter().position(|n| n.id == id);
        let mut order = Vec::with_capacity(nodes.len());
        let mut depth = Vec::with_capacity(nodes.len());
        let mut seen = vec![false; nodes.len()];

        // A node is a root iff its parent is absent from *this* snapshot. An orphan is therefore a
        // root, which is what stops a compacted parent from hiding a live child.
        let is_root = |n: &Node| n.parent.as_deref().and_then(&index).is_none();

        // Explicit stack rather than recursion: `max_depth` is 3 by default (§6.1) but nothing in
        // the wire format bounds it, and a client that blew its stack on a malformed snapshot would
        // be a denial of service reachable from the supervisor's own answer.
        for (root, _) in nodes.iter().enumerate().filter(|(_, n)| is_root(n)) {
            let mut stack = vec![(root, 0u16)];
            while let Some((i, d)) = stack.pop() {
                if std::mem::replace(&mut seen[i], true) {
                    continue;
                }
                order.push(i);
                depth.push(d);
                // Reversed, so children are visited in input order once popped.
                let children = nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.parent.as_deref() == Some(nodes[i].id.as_str()))
                    .map(|(j, _)| (j, d.saturating_add(1)))
                    .collect::<Vec<_>>();
                stack.extend(children.into_iter().rev());
            }
        }
        // Anything a cycle kept out of the walk. Not reachable from a well-formed snapshot; listed
        // rather than dropped, because "marion cannot place this node" and "this node does not
        // exist" must not look the same on screen.
        for (i, walked) in seen.iter().enumerate() {
            if !walked {
                order.push(i);
                depth.push(0);
            }
        }
        debug_assert_eq!(order.len(), nodes.len(), "a node was dropped from the tree");

        let prefix = prefixes(&depth);
        Self {
            nodes,
            order,
            depth,
            prefix,
            cursor: 0,
        }
    }

    pub fn rows(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// The node under the cursor, or `None` on an empty tree.
    pub fn selected(&self) -> Option<&Node> {
        self.order.get(self.cursor).map(|&i| &self.nodes[i])
    }

    /// Move the cursor. Clamped at both ends rather than wrapping: a list that jumps from the last
    /// node to the first on one extra keypress is how an operator acts on the wrong agent.
    pub fn move_by(&mut self, delta: isize) {
        if self.order.is_empty() {
            return;
        }
        let last = self.order.len() - 1;
        self.cursor = self.cursor.saturating_add_signed(delta).min(last);
    }

    /// Move the cursor to the next row, **as drawn**, whose id `wanted` accepts: starting after
    /// the cursor, wrapping past the last row, and ending on the cursor's own row. `false`, with
    /// the cursor unmoved, when no row is wanted.
    ///
    /// This one does wrap, unlike [`Self::move_by`]: a jump to the next match is a search, and a
    /// search that stopped at the bottom would hide the matches above the cursor. The predicate
    /// takes an id because the caller holds the facts about a node and this crate holds none.
    pub fn cycle_to(&mut self, wanted: impl Fn(&str) -> bool) -> bool {
        let rows = self.order.len();
        let hit = (1..=rows)
            .map(|step| (self.cursor + step) % rows)
            .find(|&row| wanted(&self.nodes[self.order[row]].id));
        match hit {
            Some(row) => {
                self.cursor = row;
                true
            }
            None => false,
        }
    }

    /// Re-point the cursor at `id`, if the tree has it. Used after a refresh, so that a snapshot
    /// arriving while the operator is deciding does not move the selection under them.
    pub fn select(&mut self, id: &str) -> bool {
        match self.order.iter().position(|&i| self.nodes[i].id == id) {
            Some(row) => {
                self.cursor = row;
                true
            }
            None => false,
        }
    }

    /// The rendered rows, cursor included. Public because the supervisor's own tests read it, and
    /// because a caller sizing a scroll region needs the text width.
    pub fn lines(&self) -> Vec<String> {
        self.order
            .iter()
            .zip(&self.prefix)
            .map(|(&i, prefix)| {
                let n = &self.nodes[i];
                // State first. It is the fact an operator scans the column for, and a label that
                // runs past the column edge must clip itself rather than the state.
                format!("{prefix}{} {} {}", n.tone.glyph(), n.state, n.label)
            })
            .collect()
    }

    /// The node drawn at `row`, and that row's connector prefix: the walk in render order, for a
    /// renderer that lays rows out itself (the home screen's Watch tab).
    pub fn row(&self, row: usize) -> Option<(&str, &Node)> {
        let i = *self.order.get(row)?;
        Some((self.prefix[row].as_str(), &self.nodes[i]))
    }

    /// The row the cursor is on.
    pub fn cursor(&self) -> usize {
        self.cursor
    }
}

/// The connector prefix of every row, from the depths of a pre-order walk.
///
/// A child with a later sibling is `├`, the last child is `└`, and each shallower level shows `│`
/// while its own branch continues and blank once it has ended. Every child used to carry `└`, so
/// a row under `└ b` followed by another `└ c` could not be told from a row under `c` without
/// counting spaces — which is the one thing a tree drawing exists to spare an operator.
///
/// One pass from the bottom: a row at depth `d` has a later sibling iff a row at depth `d` was
/// seen below it before any row shallower than `d`, which is exactly what `open[d]` holds, and
/// `open[l]` for `l < d` answers the same question for the row's ancestor at level `l`.
fn prefixes(depth: &[u16]) -> Vec<String> {
    let deepest = depth.iter().copied().max().unwrap_or(0) as usize;
    let mut open = vec![false; deepest + 1];
    let mut out = vec![String::new(); depth.len()];
    for (row, &d) in depth.iter().enumerate().rev() {
        let d = d as usize;
        let mut prefix = String::with_capacity(d * 2);
        for (level, &continues) in open.iter().enumerate().take(d + 1).skip(1) {
            prefix.push_str(match (level == d, continues) {
                (true, true) => "├ ",
                (true, false) => "└ ",
                (false, true) => "│ ",
                (false, false) => "  ",
            });
        }
        out[row] = prefix;
        open[d] = true;
        for o in &mut open[d + 1..] {
            *o = false;
        }
    }
    out
}

/// How wide the tree column is, in columns.
///
/// Fixed rather than proportional. A tree pane that grew with the window would resize the *content*
/// pane on every drag, and the content pane is a node's pty — §5.3 gives it one `TIOCSWINSZ` per
/// change and a harness repaints its whole screen for each.
/// 44, which is what `│ └ ◐ blocked:permission claude-impl 5b04` needs at depth 2 — marion's
/// longest state word, a typical agent type and the short id, at the deepest row §6.1's default
/// `max_depth` of 3 can produce. An `AgentId` is a UUID and does not fit at any width worth
/// spending on a sidebar; the tree is navigated with the cursor, not by reading ids back, and
/// `Enter` never asks the operator to type one. The detail pane shows the whole id.
pub const TREE_COLUMN: u16 = 44;

/// The tree screen's five regions.
///
/// This is [`crate::view::pty_size`]'s counterpart and the place its comment points at: an attach
/// subtracts no chrome because the node has the terminal, and a tree screen subtracts exactly this
/// much because it does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Panes {
    /// One row along the top: which project, how many nodes.
    pub status: Rect,
    pub tree: Rect,
    pub content: Rect,
    /// One full-width row at the bottom left: the keys this screen answers to. **Not the content
    /// pane's last row** — hints belong to the screen, and drawn inside the pane they started at
    /// `TREE_COLUMN + 2` and read as one more fact about the selected node.
    pub hints: Rect,
    /// The last row: the selected node's capabilities, greyed where absent.
    pub actions: Rect,
}

/// Split `area` into [`Panes`].
///
/// Degenerate areas are handled by arithmetic rather than by a guard: a terminal one row tall gives
/// the status row that row and everything else zero height, two rows gives the strip the second,
/// and `ratatui` draws nothing into a zero-height `Rect`. Inventing a minimum size here would make
/// marion refuse to start in a window the operator can see.
///
/// The bottom rows are claimed **before** the body, so shrinking a window costs the operator tree
/// rows rather than the two rows that say what the screen is and what it does.
pub fn split(area: Rect) -> Panes {
    let status = area.height.min(1);
    let strip = (area.height - status).min(1);
    let hints = (area.height - status - strip).min(1);
    let body = area.height - status - strip - hints;
    let body_y = area.y.saturating_add(status);
    let hints_y = body_y.saturating_add(body);
    let tree_w = TREE_COLUMN.min(area.width);
    Panes {
        status: Rect::new(area.x, area.y, area.width, status),
        tree: Rect::new(area.x, body_y, tree_w, body),
        content: Rect::new(
            area.x.saturating_add(tree_w),
            body_y,
            area.width - tree_w,
            body,
        ),
        hints: Rect::new(area.x, hints_y, area.width, hints),
        actions: Rect::new(area.x, hints_y.saturating_add(hints), area.width, strip),
    }
}

/// `text` if it fits in `width` columns, else its first `width - 1` characters and `…`.
///
/// A row that runs off the pane's edge used to end mid-word — `(reap: liv`, an id cut at its
/// third group — and looked like a rendering fault rather than a wider fact. Measured in
/// characters, which is what `set_stringn` clips by.
pub fn clip(text: &str, width: usize) -> std::borrow::Cow<'_, str> {
    if text.chars().count() <= width {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out: String = text.chars().take(width.saturating_sub(1)).collect();
    if width > 0 {
        out.push('…');
    }
    std::borrow::Cow::Owned(out)
}

/// A path from the end that tells one checkout from another: its last two components, with `…/`
/// where something was dropped.
///
/// The head of a path is the part every checkout on a machine shares —
/// `/private/tmp/claude-501/…` — so a row that clips from the right showed an operator the shared
/// prefix and hid the two components that differ. A path already short enough to be its own answer
/// is returned whole, `…/` and all, rather than being decorated with an ellipsis for nothing.
pub fn short_path(path: &str) -> String {
    let parts = path
        .split('/')
        .filter(|c| !c.is_empty())
        .collect::<Vec<_>>();
    match parts.as_slice() {
        [.., a, b] if parts.len() > 2 => format!("…/{a}/{b}"),
        _ => path.trim_end_matches('/').to_string(),
    }
}

/// The style an unavailable action is drawn in. **This is the greying**, and it is one value so
/// that a test can name it rather than re-describe it.
///
/// One explicit mid grey, and **no `DIM`**. The old value was `DarkGray` *and* `DIM`, which is two
/// reductions compounded: xterm's colour 8 is already `#808080`, `DIM` halves whatever it lands on
/// again, and the theme is free to have made colour 8 darker still. The absent half of the strip
/// came out at a contrast a first-time viewer read as a rendering fault rather than as information,
/// and §3.3's *unmeasured* is a fact the operator has to be able to read.
///
/// `#8a8a8a` is the darkest grey that clears WCAG AA (4.5:1) against `#1e1e1e` — the near-black most
/// dark terminal themes ship — and it clears 6:1 against pure black.
/// `an_absent_capability_is_legible_grey_rather_than_dimmed_dark_grey` measures both rather than
/// taking this sentence's word for it.
pub fn greyed() -> Style {
    Style::default().fg(Color::Rgb(0x8a, 0x8a, 0x8a))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Modifier;

    fn node(id: &str, parent: Option<&str>) -> Node {
        Node {
            id: id.into(),
            parent: parent.map(str::to_string),
            label: id.into(),
            state: "Idle".into(),
            tone: Tone::Live,
            actions: Vec::new(),
            note: None,
        }
    }

    fn ids(t: &Tree) -> Vec<&str> {
        t.order
            .iter()
            .map(|&i| t.nodes[i].id.as_str())
            .collect::<Vec<_>>()
    }

    /// **The forbidden mutation: a live node the journal records, missing from the tree.**
    ///
    /// Three shapes that all produce it, and the third is the one a "descend from the roots"
    /// implementation actually ships with. Mutation: change `is_root` to `n.parent.is_none()`.
    /// The orphan case fails — `b` and its child `c` vanish entirely, which on screen is two
    /// running agents an operator cannot see.
    #[test]
    fn every_node_in_the_snapshot_is_a_row_including_the_ones_with_no_reachable_parent() {
        // (1) An ordinary tree.
        let t = Tree::new(vec![
            node("root", None),
            node("kid", Some("root")),
            node("grandkid", Some("kid")),
        ]);
        assert_eq!(ids(&t), ["root", "kid", "grandkid"]);
        assert_eq!(t.depth, [0, 1, 2]);

        // (2) An orphan: `b`'s parent was compacted out of this snapshot (§4.2).
        let t = Tree::new(vec![
            node("a", None),
            node("b", Some("gone")),
            node("c", Some("b")),
        ]);
        assert_eq!(
            ids(&t),
            ["a", "b", "c"],
            "a node whose parent is not in the snapshot must still be listed"
        );
        assert_eq!(
            t.depth,
            [0, 0, 1],
            "an orphan is a root, and its child is not"
        );

        // (3) A cycle, which §7.5's immutable parent should forbid and this refuses to trust.
        let t = Tree::new(vec![node("x", Some("y")), node("y", Some("x"))]);
        assert_eq!(t.rows(), 2, "a cycle drops nobody");
    }

    /// Ordering is input order at every level, so a tree redrawn from an unchanged snapshot does
    /// not shuffle under the cursor.
    #[test]
    fn siblings_render_in_the_order_the_supervisor_listed_them() {
        let t = Tree::new(vec![
            node("r", None),
            node("second", Some("r")),
            node("first", Some("r")),
        ]);
        assert_eq!(ids(&t), ["r", "second", "first"]);
    }

    /// The state leads the row. A UUID label is wider than the column, so a state written after
    /// it was clipped off on every real node; written first it survives any label length.
    #[test]
    fn a_row_leads_with_its_state_so_the_column_clip_cannot_hide_it() {
        let t = Tree::new(vec![node("a", None), node("kid", Some("a"))]);
        assert_eq!(t.lines(), ["● Idle a", "└ ● Idle kid"]);
    }

    /// **A grandchild must be attributable to its parent by the connectors alone.** Every child
    /// used to carry `└`, so a row under `└ b` followed by `└ c` could not be told from a row
    /// under `c` — the operator had to count spaces. A child that has a later sibling is `├`,
    /// the last one is `└`, and a `│` runs down every level whose branch continues.
    #[test]
    fn connectors_say_which_parent_a_row_hangs_from() {
        let t = Tree::new(vec![
            node("r", None),
            node("a", Some("r")),
            node("a1", Some("a")),
            node("b", Some("r")),
            node("b1", Some("b")),
            node("b2", Some("b")),
            node("s", None),
        ]);
        assert_eq!(
            t.lines(),
            [
                "● Idle r",
                "├ ● Idle a",
                "│ └ ● Idle a1",
                "└ ● Idle b",
                "  ├ ● Idle b1",
                "  └ ● Idle b2",
                "● Idle s",
            ]
        );
    }

    #[test]
    fn the_cursor_clamps_rather_than_wrapping() {
        let mut t = Tree::new(vec![node("a", None), node("b", None)]);
        assert_eq!(t.selected().unwrap().id, "a");
        t.move_by(-1);
        assert_eq!(t.selected().unwrap().id, "a", "up from the top stays");
        t.move_by(1);
        t.move_by(1);
        assert_eq!(
            t.selected().unwrap().id,
            "b",
            "down past the end stays, it does not wrap to `a`"
        );
        assert!(t.select("a"));
        assert_eq!(t.selected().unwrap().id, "a");
        assert!(!t.select("nobody"));
        assert_eq!(
            t.selected().unwrap().id,
            "a",
            "a failed select does not move"
        );
    }

    #[test]
    fn an_empty_tree_has_no_selection_and_does_not_panic() {
        let mut t = Tree::new(Vec::new());
        assert!(t.is_empty());
        assert_eq!(t.selected(), None);
        t.move_by(3);
        assert_eq!(t.selected(), None);
    }

    /// **`cycle_to` walks the rows as drawn, from the one after the cursor, and wraps.**
    ///
    /// Display order, not input order: `c` is listed last but drawn under `a`, and the operator
    /// reads the screen. A cursor already on the only match stays there and says so; no match, or
    /// no rows, leaves the cursor where it was and answers `false`, so the caller can say why the
    /// key did nothing.
    #[test]
    fn cycling_to_a_wanted_row_follows_the_screen_and_wraps() {
        let mut t = Tree::new(vec![
            node("a", None),
            node("b", None),
            node("c", Some("a")),
            node("d", None),
        ]);
        assert_eq!(ids(&t), ["a", "c", "b", "d"]);
        let wanted = |id: &str| id == "c" || id == "d";
        let mut seen = Vec::new();
        for _ in 0..3 {
            assert!(t.cycle_to(wanted));
            seen.push(t.selected().unwrap().id.clone());
        }
        assert_eq!(seen, ["c", "d", "c"], "forward from the cursor, then round");

        assert!(
            t.cycle_to(|id| id == "c"),
            "the only match is the cursor's own row"
        );
        assert_eq!(t.selected().unwrap().id, "c");

        assert!(!t.cycle_to(|_| false), "nothing wanted");
        assert_eq!(
            t.selected().unwrap().id,
            "c",
            "a miss does not move the cursor"
        );

        let mut empty = Tree::new(Vec::new());
        assert!(
            !empty.cycle_to(|_| true),
            "an empty tree has nothing to cycle to"
        );
        assert_eq!(empty.selected(), None);
    }

    #[test]
    fn the_split_leaves_the_content_pane_the_rest_and_nothing_overlaps() {
        let p = split(Rect::new(0, 0, 100, 40));
        assert_eq!(p.status, Rect::new(0, 0, 100, 1));
        assert_eq!(p.tree, Rect::new(0, 1, TREE_COLUMN, 37));
        assert_eq!(p.content, Rect::new(TREE_COLUMN, 1, 100 - TREE_COLUMN, 37));
        assert_eq!(p.actions, Rect::new(0, 39, 100, 1));

        // A window narrower than the tree column gives the tree what there is and the content none,
        // rather than underflowing.
        let p = split(Rect::new(0, 0, 10, 3));
        assert_eq!(p.tree.width, 10);
        assert_eq!(p.content.width, 0);
        // A one-row terminal is all status row: what marion is looking at, before what it found.
        let p = split(Rect::new(0, 0, 80, 1));
        assert_eq!(p.status, Rect::new(0, 0, 80, 1));
        assert_eq!(p.tree.height, 0);
        assert_eq!(p.actions.height, 0);
        // Two rows: status and strip, no body.
        let p = split(Rect::new(0, 0, 80, 2));
        assert_eq!(p.status, Rect::new(0, 0, 80, 1));
        assert_eq!(p.tree.height, 0);
        assert_eq!(p.actions, Rect::new(0, 1, 80, 1));
    }

    /// **A greyed capability must still be legible.** `DarkGray` plus `DIM` is two reductions
    /// compounded: xterm's colour 8 is `#808080`, and `DIM` is a *further* halving the terminal
    /// applies on top — a first-time viewer read the absent half of the strip as a rendering fault
    /// rather than as information. §3.3's answer is *unmeasured*, which an operator has to be able
    /// to read, so the greying is one explicit mid grey that clears WCAG AA against a dark ground
    /// and nothing else.
    #[test]
    fn an_absent_capability_is_legible_grey_rather_than_dimmed_dark_grey() {
        // WCAG 2.x relative luminance and contrast, so "4.5:1" is measured rather than asserted.
        fn luminance(rgb: (u8, u8, u8)) -> f64 {
            let chan = |c: u8| {
                let c = f64::from(c) / 255.0;
                if c <= 0.04045 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * chan(rgb.0) + 0.7152 * chan(rgb.1) + 0.0722 * chan(rgb.2)
        }
        let contrast = |fg: (u8, u8, u8), bg: (u8, u8, u8)| {
            let (a, b) = (luminance(fg), luminance(bg));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };

        let Some(Color::Rgb(r, g, b)) = greyed().fg else {
            panic!(
                "the greying must name its own colour rather than borrow a palette slot: {:?}",
                greyed().fg
            );
        };
        // Both grounds a "dark theme" terminal actually uses: pure black, and the near-black most
        // themes ship. The strip has to be readable on either.
        for ground in [(0u8, 0u8, 0u8), (0x1e, 0x1e, 0x1e)] {
            let ratio = contrast((r, g, b), ground);
            assert!(
                ratio >= 4.5,
                "absent caps are {ratio:.2}:1 on {ground:?}, below WCAG AA's 4.5:1"
            );
        }
        assert!(
            !greyed().add_modifier.contains(Modifier::DIM),
            "DIM halves the colour again in the terminal, undoing the contrast measured above"
        );
    }

    /// **A failed node must not look like a finished one.** Every state was one bracketed word in
    /// the terminal's default colour, so `exited:failed`, `exited:timedout` and `orphaned` read
    /// exactly like `exited:ok` until each word was read. The state now carries a tone the
    /// supervisor decided — a glyph an operator can scan the column for in monochrome, and a
    /// colour where there is one — and the label stays plain so the tone is the state's alone.
    #[test]
    fn a_state_is_drawn_with_its_tones_glyph_and_colour() {
        let tones = [
            Tone::Live,
            Tone::Blocked,
            Tone::Done,
            Tone::Failed,
            Tone::Unknown,
        ];
        let glyphs = tones.map(Tone::glyph);
        for (i, g) in glyphs.iter().enumerate() {
            assert_eq!(g.chars().count(), 1, "one column: {g:?}");
            assert!(
                !glyphs[..i].contains(g),
                "two tones share the glyph {g:?}; in monochrome they are the same state"
            );
        }
        assert_eq!(Tone::Failed.style().fg, Some(Color::Red));
        assert_eq!(Tone::Live.style().fg, Some(Color::Green));
        assert_eq!(Tone::Blocked.style().fg, Some(Color::Yellow));
        assert_eq!(
            Tone::Unknown.style().fg,
            greyed().fg,
            "unknown is the same grey as an unmeasured capability: not a fault, not a fact"
        );
        assert_eq!(Tone::Done.style().fg, None, "finished-well recedes");

        let mut failed = node("f", None);
        failed.state = "exited:failed".into();
        failed.tone = Tone::Failed;
        let t = Tree::new(vec![failed, node("live", None)]);
        assert_eq!(t.lines(), ["✗ exited:failed f", "● Idle live"]);
    }
}
