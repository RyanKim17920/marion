//! **Dollar budgets, enforced** ([`marion_core::budget`]): every node's spend, priced as its stream
//! reports its tokens ([`marion_core::price`]), added to its own total and to every ancestor's tree
//! total, and checked against each budget on the way.
//!
//! Driven by [`crate::spending::Spending::publish`] — the moment a node's figure moves, never on a
//! timer — so an idle supervisor does no budget work at all. A node's figure is its current run's,
//! and the node's count is **set** from it — what the journal recorded for its earlier runs plus
//! this figure — never accumulated from its rises: a figure is the run's tokens priced at the
//! model its `UsageRecorded` will name, so the budget counts exactly what the journal records — the
//! cost replay prices from it ([`marion_core::ReplayedNode::cost`]) — and a figure
//! that falls (a reading that moved backwards) lowers the count rather than being counted again as
//! it climbs back. A resumed node is registered again with what the journal recorded, and its new
//! run counts from zero on top of that.
//!
//! A spend priced at the table's fallback rate (a model with no price row) is carried as
//! [`Basis::Fallback`] up every tree it counts in, so a line it crosses says it was an estimate.
//!
//! Each line of each budget is crossed at most once: the book remembers what it reported.
//! [`BudgetBook::observe`] returns the crossings for the supervisor to act on — journal them, warn
//! the owner, cancel its subtree — off the reader thread that observed them.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use marion_core::budget::{Budget, BudgetLevel, BudgetScope, crossed};
use marion_core::contract::AgentId;
use marion_core::price::{Basis, Cost, Usd};

/// One line of one node's budget, newly crossed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crossing {
    /// Whose budget: the node itself for [`BudgetScope::Node`], the ancestor (or the node) whose
    /// subtree spent it for [`BudgetScope::Tree`].
    pub owner: AgentId,
    pub scope: BudgetScope,
    pub level: BudgetLevel,
    pub spent: Usd,
    pub limit: Usd,
    /// How the spend it crossed with was priced: [`Basis::Fallback`] where any of it was a model
    /// with no price row, so the stop or warning can say the figure is an estimate.
    pub basis: Basis,
}

#[derive(Debug, Default)]
struct Entry {
    parent: Option<AgentId>,
    budget: Option<Budget>,
    /// Every dollar this node has spent: always `recorded` plus the current run's latest figure.
    own: Usd,
    /// What the journal had recorded for the node at its last registration: a figure that grew
    /// means a run ended and a new one (a resume) counts from zero.
    recorded: Usd,
    /// This node's and every descendant's spend.
    tree: Usd,
    /// How [`Self::own`] was priced; `None` before any spend.
    basis: Option<Basis>,
    /// The least certain basis of any spend [`Self::tree`] holds.
    tree_basis: Option<Basis>,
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
        recorded: Cost,
    ) {
        let mut entries = self.lock();
        let entry = entries.entry(id.clone()).or_default();
        entry.parent = parent.cloned();
        entry.budget = budget.filter(|b| !b.is_unlimited());
        if recorded.usd <= entry.recorded {
            return;
        }
        entry.recorded = recorded.usd;
        // The journal's figure is every run so far, the one that just ended included: the node's
        // count is that, for the node and every tree above it, and a new run counts from it.
        let was = entry.own;
        entry.own = recorded.usd;
        entry.basis = entry.basis.max(recorded.basis);
        entry.tree = moved(entry.tree, was, recorded.usd);
        entry.tree_basis = entry.tree_basis.max(recorded.basis);
        let mut up = parent.cloned();
        while let Some(a) = up {
            let Some(e) = entries.get_mut(&a) else { break };
            e.tree = moved(e.tree, was, recorded.usd);
            e.tree_basis = e.tree_basis.max(recorded.basis);
            up = e.parent.clone();
        }
    }

    /// `id`'s current run now stands at `run`: set the node's count to what the journal recorded
    /// plus that, carry the change up every tree, and return every line it newly crossed, the
    /// node's own first, then each tree from the node upwards.
    pub fn observe(&self, id: &AgentId, run: Cost) -> Vec<Crossing> {
        let mut entries = self.lock();
        let Some(entry) = entries.get_mut(id) else {
            return Vec::new();
        };
        let before = entry.own;
        let after = entry.recorded.saturating_add(run.usd);
        if after == before {
            return Vec::new();
        }
        entry.own = after;
        entry.basis = entry.basis.max(run.basis);
        let mut out = Vec::new();
        let own_basis = entry.basis;
        check(
            id,
            entry,
            BudgetScope::Node,
            (before, after),
            own_basis,
            &mut out,
        );
        let mut at = Some(id.clone());
        while let Some(a) = at {
            let Some(e) = entries.get_mut(&a) else { break };
            let tree_before = e.tree;
            e.tree = moved(e.tree, before, after);
            e.tree_basis = e.tree_basis.max(run.basis);
            let (tree_after, tree_basis) = (e.tree, e.tree_basis);
            check(
                &a,
                e,
                BudgetScope::Tree,
                (tree_before, tree_after),
                tree_basis,
                &mut out,
            );
            at = e.parent.clone();
        }
        out
    }

    /// What is left of the nearest tree budget at or above `id` — the most a new child of `id` may
    /// be given — or `None` where no node on the way up has a tree limit.
    pub fn remaining_tree(&self, id: &AgentId) -> Option<Usd> {
        let entries = self.lock();
        let mut left: Option<Usd> = None;
        let mut at = Some(id.clone());
        while let Some(a) = at {
            let Some(e) = entries.get(&a) else { break };
            if let Some(limit) = e.budget.and_then(|b| b.tree_usd) {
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
fn moved(tree: Usd, was: Usd, now: Usd) -> Usd {
    tree.saturating_sub(was).saturating_add(now)
}

/// Report `scope`'s line on `entry` if a spend from `before` to `after` newly crossed it, priced
/// on `basis`.
fn check(
    owner: &AgentId,
    entry: &mut Entry,
    scope: BudgetScope,
    (before, after): (Usd, Usd),
    basis: Option<Basis>,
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
            basis: basis.unwrap_or(Basis::Listed),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> AgentId {
        AgentId(s.into())
    }

    /// `n` millionths of a dollar.
    fn u(n: u64) -> Usd {
        Usd::from_micros(n)
    }

    /// A spend of `n` millionths, priced at a listed rate.
    fn c(n: u64) -> Cost {
        Cost {
            usd: u(n),
            basis: Some(Basis::Listed),
        }
    }

    fn usd(node: Option<u64>, tree: Option<u64>) -> Option<Budget> {
        Some(Budget {
            usd: node.map(u),
            tree_usd: tree.map(u),
            ..Budget::default()
        })
    }

    #[test]
    fn a_nodes_own_budget_warns_once_and_stops_once() {
        let book = BudgetBook::default();
        book.register(&id("a"), None, usd(Some(100), None), c(0));
        assert!(book.observe(&id("a"), c(50)).is_empty());
        let warn = book.observe(&id("a"), c(85));
        assert_eq!(warn.len(), 1);
        assert_eq!(
            (warn[0].scope, warn[0].level, warn[0].spent),
            (BudgetScope::Node, BudgetLevel::Warn, u(85))
        );
        assert!(book.observe(&id("a"), c(90)).is_empty(), "warned once");
        let stop = book.observe(&id("a"), c(120));
        assert_eq!(stop[0].level, BudgetLevel::Stop);
        assert!(book.observe(&id("a"), c(200)).is_empty(), "stopped once");
    }

    /// **A grandchild's spend trips its grandparent's tree budget**, and the crossing names the
    /// grandparent as its owner.
    #[test]
    fn a_grandchilds_spend_counts_against_every_ancestors_tree_budget() {
        let book = BudgetBook::default();
        book.register(&id("root"), None, usd(None, Some(1_000)), c(0));
        book.register(&id("child"), Some(&id("root")), None, c(0));
        book.register(&id("grand"), Some(&id("child")), None, c(0));
        book.observe(&id("child"), c(600));
        let crossed = book.observe(&id("grand"), c(500));
        assert_eq!(
            crossed,
            vec![Crossing {
                owner: id("root"),
                scope: BudgetScope::Tree,
                level: BudgetLevel::Stop,
                spent: u(1_100),
                limit: u(1_000),
                basis: Basis::Listed,
            }]
        );
    }

    /// **A resumed node counts on from what the journal recorded**: its new run starts at zero and
    /// is added, never subtracted from the figure before it.
    #[test]
    fn a_run_that_starts_over_adds_to_what_the_node_had_spent() {
        let book = BudgetBook::default();
        book.register(&id("a"), None, usd(Some(1_000), None), c(0));
        book.observe(&id("a"), c(700));
        book.register(&id("a"), None, usd(Some(1_000), None), c(700));
        let warn = book.observe(&id("a"), c(100));
        assert_eq!(
            (warn[0].level, warn[0].spent),
            (BudgetLevel::Warn, u(800)),
            "700 before the resume and 100 after"
        );
        let stop = book.observe(&id("a"), c(350));
        assert_eq!(
            (stop[0].level, stop[0].spent),
            (BudgetLevel::Stop, u(1_050))
        );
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
        book.register(&id("root"), None, usd(None, Some(400_000)), c(0));
        let mut crossed = Vec::new();
        for frame in &frames {
            let latest = frame
                .pointer("/params/tokenUsage/total/totalTokens")
                .and_then(serde_json::Value::as_u64)
                .unwrap();
            crossed.extend(book.observe(&id("root"), c(latest)));
        }
        assert!(
            crossed.iter().all(|c| c.level != BudgetLevel::Stop),
            "{crossed:?}"
        );
        assert_eq!(book.remaining_tree(&id("root")), Some(u(400_000 - 289_902)));

        let rule = marion_harness::codex::APP_STREAM.usage.as_ref().unwrap();
        let mut meter = marion_harness::grammar::UsageMeter::new(rule);
        let limit = 10_000_000;
        let book = BudgetBook::default();
        book.register(&id("root"), None, usd(None, Some(limit)), c(0));
        for frame in &frames {
            meter.observe(frame);
            let figure = meter.usage().map_or(0, |u| u.total());
            book.observe(&id("root"), c(figure));
            assert_eq!(book.remaining_tree(&id("root")), Some(u(limit - figure)));
        }
    }

    /// A falling figure lowers the count, and a resume still counts on from what was recorded.
    #[test]
    fn a_figure_that_falls_lowers_the_count_rather_than_being_counted_twice() {
        let book = BudgetBook::default();
        book.register(&id("root"), None, usd(None, Some(1_000)), c(0));
        book.register(&id("a"), Some(&id("root")), usd(Some(1_000), None), c(0));
        assert!(book.observe(&id("a"), c(600)).is_empty());
        assert!(book.observe(&id("a"), c(100)).is_empty());
        assert!(book.observe(&id("a"), c(700)).is_empty(), "700, not 1,200");
        assert_eq!(book.remaining_tree(&id("root")), Some(u(300)));
        let warn = book.observe(&id("a"), c(850));
        assert_eq!(warn.len(), 2, "{warn:?}");
        assert!(
            warn.iter()
                .all(|c| c.level == BudgetLevel::Warn && c.spent == u(850))
        );
    }

    #[test]
    fn what_a_child_may_be_given_is_the_least_any_ancestor_has_left() {
        let book = BudgetBook::default();
        book.register(&id("root"), None, usd(None, Some(1_000)), c(0));
        book.register(&id("child"), Some(&id("root")), usd(None, Some(800)), c(0));
        book.observe(&id("child"), c(300));
        assert_eq!(book.remaining_tree(&id("child")), Some(u(500)));
        book.register(&id("side"), Some(&id("root")), None, c(0));
        book.observe(&id("side"), c(400));
        assert_eq!(
            book.remaining_tree(&id("child")),
            Some(u(300)),
            "the root's is less now"
        );
        assert_eq!(BudgetBook::default().remaining_tree(&id("x")), None);
    }

    /// **A spend priced at the fallback rate marks every line it crosses as an estimate**, in the
    /// node's own budget and in every tree above it — and stays marked once a listed run follows.
    #[test]
    fn a_fallback_priced_spend_marks_the_lines_it_crosses() {
        let book = BudgetBook::default();
        book.register(&id("root"), None, usd(None, Some(700)), c(0));
        book.register(&id("a"), Some(&id("root")), usd(Some(500), None), c(0));
        let guessed = Cost {
            usd: u(600),
            basis: Some(Basis::Fallback),
        };
        let crossed = book.observe(&id("a"), guessed);
        assert_eq!(crossed.len(), 2, "{crossed:?}");
        assert!(crossed.iter().all(|c| c.basis == Basis::Fallback));
        let more = book.observe(&id("a"), c(950));
        assert_eq!(
            (more[0].owner.clone(), more[0].level, more[0].basis),
            (id("root"), BudgetLevel::Stop, Basis::Fallback)
        );
    }

    /// **A resumed node's journaled cost is its starting count** — the budget a restarted
    /// supervisor enforces is the one the earlier runs had already spent into.
    #[test]
    fn a_registration_with_a_recorded_cost_counts_it_against_every_tree_above() {
        let book = BudgetBook::default();
        book.register(&id("root"), None, usd(None, Some(1_000)), c(0));
        book.register(&id("a"), Some(&id("root")), None, c(900));
        assert_eq!(book.remaining_tree(&id("root")), Some(u(100)));
        let stop = book.observe(&id("a"), c(100));
        assert_eq!(
            (stop[0].level, stop[0].spent),
            (BudgetLevel::Stop, u(1_000))
        );
    }
}
