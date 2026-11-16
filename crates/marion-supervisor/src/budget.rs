//! **Token budgets, enforced** ([`marion_core::budget`]): every node's spend, kept current as its
//! stream reports it, added to its own total and to every ancestor's tree total, and checked against
//! each budget on the way.
//!
//! Driven by [`crate::spending::Spending::publish`] — the moment a node's figure moves, never on a
//! timer — so an idle supervisor does no budget work at all. A node's figure is its current run's,
//! and the node's count is **set** from it — what the journal recorded for its earlier runs plus
//! this figure — never accumulated from its rises: a figure is the same one the run's
//! `UsageRecorded` will carry, so the budget counts exactly what the journal records, and a figure
//! that falls (a reading that moved backwards) lowers the count rather than being counted again as
//! it climbs back. A resumed node is registered again with what the journal recorded, and its new
//! run counts from zero on top of that.
//!
//! Each line of each budget is crossed at most once: the book remembers what it reported.
//! [`BudgetBook::observe`] returns the crossings for the supervisor to act on — journal them, warn
//! the owner, cancel its subtree — off the reader thread that observed them.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use marion_core::budget::{Budget, BudgetLevel, BudgetScope, crossed};
use marion_core::contract::AgentId;

/// One line of one node's budget, newly crossed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crossing {
    /// Whose budget: the node itself for [`BudgetScope::Node`], the ancestor (or the node) whose
    /// subtree spent it for [`BudgetScope::Tree`].
    pub owner: AgentId,
    pub scope: BudgetScope,
    pub level: BudgetLevel,
    pub spent: u64,
    pub limit: u64,
}

#[derive(Debug, Default)]
struct Entry {
    parent: Option<AgentId>,
    budget: Option<Budget>,
    /// Every token this node has spent: always `recorded` plus the current run's latest figure.
    own: u64,
    /// What the journal had recorded for the node at its last registration: a figure that grew
    /// means a run ended and a new one (a resume) counts from zero.
    recorded: u64,
    /// This node's and every descendant's spend.
    tree: u64,
    /// The lines already reported, so each is reported once.
    fired: HashSet<(BudgetScope, BudgetLevel)>,
}

/// Every registered node's spend and budget. Bounded by the nodes this supervisor knows.
#[derive(Debug, Default)]
pub struct BudgetBook {
    entries: Mutex<HashMap<AgentId, Entry>>,
}

impl BudgetBook {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<AgentId, Entry>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `id` is live: under `parent`, with `budget`, having already spent `recorded` in runs the
    /// journal holds. Registered again — each generation of a run, or a resume — it keeps what it
    /// counted; only a larger `recorded` (a run ended, its figure journaled) starts a new run.
    pub fn register(
        &self,
        id: &AgentId,
        parent: Option<&AgentId>,
        budget: Option<Budget>,
        recorded: u64,
    ) {
        let mut entries = self.lock();
        let entry = entries.entry(id.clone()).or_default();
        entry.parent = parent.cloned();
        entry.budget = budget.filter(|b| !b.is_unlimited());
        if recorded <= entry.recorded {
            return;
        }
        entry.recorded = recorded;
        // The journal's figure is every run so far, the one that just ended included: the node's
        // count is that, for the node and every tree above it, and a new run counts from it.
        let was = entry.own;
        entry.own = recorded;
        entry.tree = moved(entry.tree, was, recorded);
        let mut up = parent.cloned();
        while let Some(a) = up {
            let Some(e) = entries.get_mut(&a) else { break };
            e.tree = moved(e.tree, was, recorded);
            up = e.parent.clone();
        }
    }

    /// `id`'s current run now stands at `run_total` tokens: set the node's count to what the
    /// journal recorded plus that, carry the change up every tree, and return every line it newly
    /// crossed, the node's own first, then each tree from the node upwards.
    pub fn observe(&self, id: &AgentId, run_total: u64) -> Vec<Crossing> {
        let mut entries = self.lock();
        let Some(entry) = entries.get_mut(id) else {
            return Vec::new();
        };
        let before = entry.own;
        let after = entry.recorded.saturating_add(run_total);
        if after == before {
            return Vec::new();
        }
        entry.own = after;
        let mut out = Vec::new();
        check(id, entry, BudgetScope::Node, before, after, &mut out);
        let mut at = Some(id.clone());
        while let Some(a) = at {
            let Some(e) = entries.get_mut(&a) else { break };
            let tree_before = e.tree;
            e.tree = moved(e.tree, before, after);
            let tree_after = e.tree;
            check(&a, e, BudgetScope::Tree, tree_before, tree_after, &mut out);
            at = e.parent.clone();
        }
        out
    }

    /// What is left of the nearest tree budget at or above `id` — the most a new child of `id` may
    /// be given — or `None` where no node on the way up has a tree limit.
    pub fn remaining_tree(&self, id: &AgentId) -> Option<u64> {
        let entries = self.lock();
        let mut left: Option<u64> = None;
        let mut at = Some(id.clone());
        while let Some(a) = at {
            let Some(e) = entries.get(&a) else { break };
            if let Some(limit) = e.budget.and_then(|b| b.tree_tokens) {
                let here = limit.saturating_sub(e.tree);
                left = Some(left.map_or(here, |l| l.min(here)));
            }
            at = e.parent.clone();
        }
        left
    }
}

/// A tree total that held one node's count `was`, now holding `now` in its place. A tree always
/// holds its own nodes' counts, so the subtraction never saturates in practice.
fn moved(tree: u64, was: u64, now: u64) -> u64 {
    tree.saturating_sub(was).saturating_add(now)
}

/// Report `scope`'s line on `entry` if a spend from `before` to `after` newly crossed it.
fn check(
    owner: &AgentId,
    entry: &mut Entry,
    scope: BudgetScope,
    before: u64,
    after: u64,
    out: &mut Vec<Crossing>,
) {
    let Some(budget) = entry.budget else { return };
    let Some(limit) = budget.limit(scope) else {
        return;
    };
    let Some(level) = crossed(limit, budget.warn_pct, before, after) else {
        return;
    };
    if entry.fired.insert((scope, level)) {
        out.push(Crossing {
            owner: owner.clone(),
            scope,
            level,
            spent: after,
            limit,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> AgentId {
        AgentId(s.into())
    }

    fn tokens(node: Option<u64>, tree: Option<u64>) -> Option<Budget> {
        Some(Budget {
            tokens: node,
            tree_tokens: tree,
            ..Budget::default()
        })
    }

    #[test]
    fn a_nodes_own_budget_warns_once_and_stops_once() {
        let book = BudgetBook::default();
        book.register(&id("a"), None, tokens(Some(100), None), 0);
        assert!(book.observe(&id("a"), 50).is_empty());
        let warn = book.observe(&id("a"), 85);
        assert_eq!(warn.len(), 1);
        assert_eq!(
            (warn[0].scope, warn[0].level, warn[0].spent),
            (BudgetScope::Node, BudgetLevel::Warn, 85)
        );
        assert!(book.observe(&id("a"), 90).is_empty(), "warned once");
        let stop = book.observe(&id("a"), 120);
        assert_eq!(stop[0].level, BudgetLevel::Stop);
        assert!(book.observe(&id("a"), 200).is_empty(), "stopped once");
    }

    /// **A grandchild's spend trips its grandparent's tree budget**, and the crossing names the
    /// grandparent as its owner.
    #[test]
    fn a_grandchilds_spend_counts_against_every_ancestors_tree_budget() {
        let book = BudgetBook::default();
        book.register(&id("root"), None, tokens(None, Some(1_000)), 0);
        book.register(&id("child"), Some(&id("root")), None, 0);
        book.register(&id("grand"), Some(&id("child")), None, 0);
        book.observe(&id("child"), 600);
        let crossed = book.observe(&id("grand"), 500);
        assert_eq!(
            crossed,
            vec![Crossing {
                owner: id("root"),
                scope: BudgetScope::Tree,
                level: BudgetLevel::Stop,
                spent: 1_100,
                limit: 1_000,
            }]
        );
    }

    /// **A resumed node counts on from what the journal recorded**: its new run starts at zero and
    /// is added, never subtracted from the figure before it.
    #[test]
    fn a_run_that_starts_over_adds_to_what_the_node_had_spent() {
        let book = BudgetBook::default();
        book.register(&id("a"), None, tokens(Some(1_000), None), 0);
        book.observe(&id("a"), 700);
        book.register(&id("a"), None, tokens(Some(1_000), None), 700);
        let warn = book.observe(&id("a"), 100);
        assert_eq!(
            (warn[0].level, warn[0].spent),
            (BudgetLevel::Warn, 800),
            "700 before the resume and 100 after"
        );
        let stop = book.observe(&id("a"), 350);
        assert_eq!((stop[0].level, stop[0].spent), (BudgetLevel::Stop, 1_050));
    }

    /// **The budget counts what the journal records, frame by frame**: codex 0.169.0's frames from
    /// a live run whose stream interleaves two threads' running totals. Read the way that run's
    /// meter read them (the latest frame's total as the run's figure) the figure fell twice, and
    /// counted by its rises the run was stopped at 575,762 against its 400,000 limit while it
    /// recorded 289,902. Set from the figure, the count is the figure; and through today's meter,
    /// the count is the meter's figure at every frame.
    #[test]
    fn the_budget_count_is_the_runs_figure_even_when_that_figure_falls() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/codex-0.169.0/subthread-usage.jsonl");
        let frames: Vec<serde_json::Value> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();

        let book = BudgetBook::default();
        book.register(&id("root"), None, tokens(None, Some(400_000)), 0);
        let mut crossed = Vec::new();
        for frame in &frames {
            let latest = frame
                .pointer("/params/tokenUsage/total/totalTokens")
                .and_then(serde_json::Value::as_u64)
                .unwrap();
            crossed.extend(book.observe(&id("root"), latest));
        }
        assert!(
            crossed.iter().all(|c| c.level != BudgetLevel::Stop),
            "{crossed:?}"
        );
        assert_eq!(book.remaining_tree(&id("root")), Some(400_000 - 289_902));

        let rule = marion_harness::codex::APP_STREAM.usage.as_ref().unwrap();
        let mut meter = marion_harness::grammar::UsageMeter::new(rule);
        let limit = 10_000_000;
        let book = BudgetBook::default();
        book.register(&id("root"), None, tokens(None, Some(limit)), 0);
        for frame in &frames {
            meter.observe(frame);
            let figure = meter.usage().map_or(0, |u| u.total());
            book.observe(&id("root"), figure);
            assert_eq!(book.remaining_tree(&id("root")), Some(limit - figure));
        }
    }

    /// A falling figure lowers the count, and a resume still counts on from what was recorded.
    #[test]
    fn a_figure_that_falls_lowers_the_count_rather_than_being_counted_twice() {
        let book = BudgetBook::default();
        book.register(&id("root"), None, tokens(None, Some(1_000)), 0);
        book.register(&id("a"), Some(&id("root")), tokens(Some(1_000), None), 0);
        assert!(book.observe(&id("a"), 600).is_empty());
        assert!(book.observe(&id("a"), 100).is_empty());
        assert!(book.observe(&id("a"), 700).is_empty(), "700, not 1,200");
        assert_eq!(book.remaining_tree(&id("root")), Some(300));
        let warn = book.observe(&id("a"), 850);
        assert_eq!(warn.len(), 2, "{warn:?}");
        assert!(
            warn.iter()
                .all(|c| c.level == BudgetLevel::Warn && c.spent == 850)
        );
    }

    #[test]
    fn what_a_child_may_be_given_is_the_least_any_ancestor_has_left() {
        let book = BudgetBook::default();
        book.register(&id("root"), None, tokens(None, Some(1_000)), 0);
        book.register(&id("child"), Some(&id("root")), tokens(None, Some(800)), 0);
        book.observe(&id("child"), 300);
        assert_eq!(book.remaining_tree(&id("child")), Some(500));
        book.register(&id("side"), Some(&id("root")), None, 0);
        book.observe(&id("side"), 400);
        assert_eq!(
            book.remaining_tree(&id("child")),
            Some(300),
            "the root's is less now"
        );
        assert_eq!(BudgetBook::default().remaining_tree(&id("x")), None);
    }
}
