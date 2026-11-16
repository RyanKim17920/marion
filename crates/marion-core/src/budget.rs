//! **Dollar budgets**: how much a node may spend alone, and how much it and everything below it may
//! spend together, in US dollars — resolved once at spawn, journaled on the node's intent, and
//! enforced by the supervisor as the node's stream reports its spend.
//!
//! A spend is priced tokens ([`crate::price`]): each class at its own rate for the model that ran,
//! so a cache-heavy run is charged what its cache reads cost. On a subscription login there is no
//! per-token bill, and the figure is an API-equivalent estimate. A wall-clock budget is the node's
//! own `timeout`, which a child's is clamped under (a child never outlives what is left of its
//! parent's clock).
//!
//! Crossing the warn line tells the owner once; crossing the limit cancels the owner and its
//! subtree the way `node/cancel` does, keeping the work each committed. The overshoot is at most
//! one response per running node plus its grace: a stream reports spend after it is spent.

use serde::{Deserialize, Serialize};

use crate::price::Usd;

/// The warn line when a budget states none: 80% of the limit.
pub const DEFAULT_WARN_PCT: u8 = 80;

fn default_warn_pct() -> u8 {
    DEFAULT_WARN_PCT
}

/// A node's budget. `None` on either limit is no limit on that scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    /// Dollars this node alone may spend, across every run of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usd: Option<Usd>,
    /// Dollars this node and every node below it may spend together.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_usd: Option<Usd>,
    /// The percentage of a limit at which the owner is warned, once; 100 or more warns never.
    #[serde(default = "default_warn_pct")]
    pub warn_pct: u8,
}

impl Default for Budget {
    fn default() -> Self {
        Budget {
            usd: None,
            tree_usd: None,
            warn_pct: DEFAULT_WARN_PCT,
        }
    }
}

impl Budget {
    /// No limit on either scope.
    pub fn is_unlimited(&self) -> bool {
        self.usd.is_none() && self.tree_usd.is_none()
    }

    /// The limit on `scope`, if any.
    pub fn limit(&self, scope: BudgetScope) -> Option<Usd> {
        match scope {
            BudgetScope::Node => self.usd,
            BudgetScope::Tree => self.tree_usd,
        }
    }

    /// This budget with its tree limit narrowed to `remaining` — what the nearest ancestor's tree
    /// budget has left. Narrows only: a child cannot be given more than its ancestors have.
    pub fn clamped_to(self, remaining: Option<Usd>) -> Budget {
        let tree_usd = match (self.tree_usd, remaining) {
            (Some(own), Some(left)) => Some(own.min(left)),
            (own, left) => own.or(left),
        };
        Budget { tree_usd, ..self }
    }
}

/// **A new node's budget**: its agent type's, with the tree limit its spawn asked for in place of
/// the type's, narrowed to `ceiling` — what the nearest budgeted ancestor has left. `None` where no
/// limit results.
pub fn resolve(
    typed: Option<Budget>,
    asked_tree: Option<Usd>,
    ceiling: Option<Usd>,
) -> Option<Budget> {
    let mut budget = typed.unwrap_or_default();
    if asked_tree.is_some() {
        budget.tree_usd = asked_tree;
    }
    let budget = budget.clamped_to(ceiling);
    (!budget.is_unlimited()).then_some(budget)
}

/// Which of a budget's two limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BudgetScope {
    /// The node's own spend.
    Node,
    /// The node's and its descendants' spend together.
    Tree,
}

impl BudgetScope {
    pub fn word(self) -> &'static str {
        match self {
            BudgetScope::Node => "own",
            BudgetScope::Tree => "tree",
        }
    }
}

/// How far past a line a spend has gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum BudgetLevel {
    /// Past the warn line: the owner is told once.
    Warn,
    /// At or past the limit: the owner and its subtree are cancelled.
    Stop,
}

/// The highest level a spend moving from `before` to `after` crosses under `limit`, or `None`
/// where it crosses none. A spend that jumps straight past the limit is a `Stop`, never also a
/// `Warn`.
pub fn crossed(limit: Usd, warn_pct: u8, before: Usd, after: Usd) -> Option<BudgetLevel> {
    let warn_at = Usd::from_micros(limit.micros().saturating_mul(u64::from(warn_pct)) / 100);
    if after >= limit && before < limit {
        Some(BudgetLevel::Stop)
    } else if warn_pct < 100 && after >= warn_at && before < warn_at && after < limit {
        Some(BudgetLevel::Warn)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whole dollars, for brevity.
    fn d(n: u64) -> Usd {
        Usd::from_micros(n * 1_000_000)
    }

    #[test]
    fn a_spend_crosses_each_line_once_and_a_jump_past_the_limit_is_only_a_stop() {
        assert_eq!(crossed(d(100), 80, d(0), d(79)), None);
        assert_eq!(crossed(d(100), 80, d(0), d(80)), Some(BudgetLevel::Warn));
        assert_eq!(crossed(d(100), 80, d(80), d(90)), None, "already warned");
        assert_eq!(crossed(d(100), 80, d(90), d(100)), Some(BudgetLevel::Stop));
        assert_eq!(crossed(d(100), 80, d(100), d(150)), None, "already stopped");
        assert_eq!(crossed(d(100), 80, d(10), d(500)), Some(BudgetLevel::Stop));
        assert_eq!(
            crossed(d(100), 100, d(0), d(99)),
            None,
            "a warn line at 100% never warns"
        );
    }

    #[test]
    fn a_tree_limit_is_only_ever_narrowed_by_what_an_ancestor_has_left() {
        let b = Budget {
            tree_usd: Some(d(1_000)),
            ..Budget::default()
        };
        assert_eq!(b.clamped_to(Some(d(400))).tree_usd, Some(d(400)));
        assert_eq!(b.clamped_to(Some(d(5_000))).tree_usd, Some(d(1_000)));
        assert_eq!(b.clamped_to(None).tree_usd, Some(d(1_000)));
        assert_eq!(
            Budget::default().clamped_to(Some(d(300))).tree_usd,
            Some(d(300)),
            "an unlimited child inherits what its ancestor has left"
        );
    }

    #[test]
    fn a_spawns_tree_limit_replaces_its_types_and_the_ceiling_narrows_both() {
        let typed = Some(Budget {
            usd: Some(d(10)),
            tree_usd: Some(d(100)),
            warn_pct: 50,
        });
        let r = resolve(typed, Some(d(60)), Some(d(40))).unwrap();
        assert_eq!(
            (r.usd, r.tree_usd, r.warn_pct),
            (Some(d(10)), Some(d(40)), 50)
        );
        assert_eq!(resolve(typed, None, None).unwrap().tree_usd, Some(d(100)));
        assert_eq!(
            resolve(None, None, None),
            None,
            "no limit anywhere is no budget"
        );
        assert_eq!(
            resolve(None, None, Some(d(7))).unwrap().tree_usd,
            Some(d(7))
        );
    }

    #[test]
    fn a_budget_written_without_a_warn_line_warns_at_eighty_percent() {
        let b: Budget = serde_json::from_str(r#"{"usd":2.5}"#).unwrap();
        assert_eq!(b.warn_pct, DEFAULT_WARN_PCT);
        assert_eq!(b.usd, Some(Usd::from_micros(2_500_000)));
        assert!(
            serde_json::from_str::<Budget>(r#"{"tokens":1}"#).is_err(),
            "a token budget is no longer a budget"
        );
    }
}
