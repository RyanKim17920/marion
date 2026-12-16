//! Axis 4 — shape: no implicit state machines.
//!
//! A lifecycle is one explicit enum with its transitions in one place, so an illegal state cannot
//! be built. The shapes that smear one across a struct instead:
//!
//! - **phase-fields**: a struct with three or more `bool`, `Option<_>` or `Instant` fields that
//!   code in the same crate writes after construction (`x.f = …`, `x.f |= …`, `mem::take/replace(
//!   &mut x.f …)`, `.f.take()`, `.f.insert/replace(…)`). Counting only fields written later is what
//!   keeps configs and DTOs out: they are built once and read. A struct that derives serde's
//!   `Serialize`/`Deserialize` is a wire shape and exempt. This rule needs the whole crate, so the
//!   scanner records [`FileShape`] facts per file and [`phase_fields`] judges them per crate.
//! - **state-wildcard**: a `_ =>` arm in a `match` whose other arms name variants of an enum whose
//!   name ends in `State` or `Phase`, or is `Ending` or `Status`: a new variant should fail to
//!   compile at every site that decides on it, not fall into the wildcard.
//! - **stringly-status**: a binding named `status` or `state` compared with, or matched against, a
//!   string literal. Outside a function that parses external data (`parse*`, `from_str`, `*decode*`,
//!   `*deserialize*`), carry the enum and render it to text only where it is printed.

use std::collections::{BTreeMap, BTreeSet};

use syn::spanned::Spanned;

use crate::scan::{self, Axis, Finding, Scanner};

pub const FIX: &str = "\
Make the lifecycle one explicit enum: one variant per state, carrying the data only that state \
has, with the transitions as methods in one place (see `NodeState` with `Delivery::for_state`, \
or the workflow's `StepState` with its pure `Next`). Match it exhaustively, with no `_ =>` arm, \
and render it to text only at the edge. An independent fact (a once-only log latch, a \
configuration flag) is not a phase: if that is what the finding is, allowlist it in \
checks/shape.allow as `path:item  <why these fields are independent>`; a real state machine \
waiting for its refactor names the planned enum there.";

/// The names of field types that make a phase when several are written after construction.
const PHASE_TYPES: &[&str] = &["bool", "Option", "Instant"];

/// How many such fields make a struct a state machine in disguise.
const PHASE_FIELDS_AT: usize = 3;

/// **Structs kept in a table and mutated through the guard of a lock**, never through `self`:
/// `if let Some(node) = lock(&self.nodes).get_mut(id) { node.f = … }`. A write reached from `self`
/// is what the rule counts, so these would never be seen; for them a write through any binding
/// counts. A short list rather than every struct, because a field name written on some local in
/// the same crate (`outcome.code = …`) would otherwise count against every struct that has one.
const WRITTEN_THROUGH_A_GUARD: &[&str] = &["NodeHandle"];

/// One struct's candidate phase fields, kept until the whole crate's writes are known.
pub struct StructShape {
    pub file: String,
    pub item: String,
    pub line: usize,
    /// Named fields of a [`PHASE_TYPES`] type.
    pub fields: Vec<String>,
}

/// What one file contributes to the crate-wide phase-fields rule.
#[derive(Default)]
pub struct FileShape {
    pub structs: Vec<StructShape>,
    /// Field names production code in this file writes after construction.
    pub written: BTreeSet<String>,
    /// Field names written through any binding, `self` or not: what a
    /// [`WRITTEN_THROUGH_A_GUARD`] struct is judged by.
    pub written_anywhere: BTreeSet<String>,
}

fn derives_serde(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("derive")
            && matches!(&a.meta, syn::Meta::List(l) if {
                let t = l.tokens.to_string();
                t.contains("Serialize") || t.contains("Deserialize")
            })
    })
}

fn last_ident(ty: &syn::Type) -> Option<String> {
    match ty {
        syn::Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
        _ => None,
    }
}

pub fn check_struct(s: &mut Scanner, i: &syn::ItemStruct) {
    if derives_serde(&i.attrs) {
        return;
    }
    let syn::Fields::Named(named) = &i.fields else {
        return;
    };
    let fields: Vec<String> = named
        .named
        .iter()
        .filter(|f| last_ident(&f.ty).is_some_and(|t| PHASE_TYPES.contains(&t.as_str())))
        .filter_map(|f| f.ident.as_ref().map(ToString::to_string))
        .collect();
    if fields.len() < PHASE_FIELDS_AT {
        return;
    }
    let shape = StructShape {
        file: s.file.to_string(),
        item: s.item(),
        line: scan::line(i.ident.span()),
        fields,
    };
    s.shape.structs.push(shape);
}

/// `self.f` or `self.x.f` (through `&mut`, `*` and parentheses): the field name written. Only a
/// write reached from `self` counts: that is state a value carries from one method call to the
/// next. A write to a local (`args.model = …` while parsing, `outcome.code = …` while building a
/// result) fills in a value before it is handed on, which is construction by another name.
fn field_name(e: &syn::Expr) -> Option<String> {
    fn rooted_at_self(e: &syn::Expr) -> bool {
        match e {
            syn::Expr::Path(p) => p.path.is_ident("self"),
            syn::Expr::Field(f) => rooted_at_self(&f.base),
            syn::Expr::Paren(p) => rooted_at_self(&p.expr),
            _ => false,
        }
    }
    match e {
        syn::Expr::Field(f) if rooted_at_self(&f.base) => match &f.member {
            syn::Member::Named(n) => Some(n.to_string()),
            syn::Member::Unnamed(_) => None,
        },
        syn::Expr::Reference(r) => field_name(&r.expr),
        syn::Expr::Paren(p) => field_name(&p.expr),
        syn::Expr::Unary(u) => field_name(&u.expr),
        _ => None,
    }
}

/// `x.f`, from any root (through `&mut`, `*` and parentheses): the field name written.
fn any_field_name(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Field(f) => match &f.member {
            syn::Member::Named(n) => Some(n.to_string()),
            syn::Member::Unnamed(_) => None,
        },
        syn::Expr::Reference(r) => any_field_name(&r.expr),
        syn::Expr::Paren(p) => any_field_name(&p.expr),
        syn::Expr::Unary(u) => any_field_name(&u.expr),
        _ => None,
    }
}

fn write(s: &mut Scanner, place: &syn::Expr) {
    if let Some(name) = field_name(place) {
        s.shape.written.insert(name);
    }
    if let Some(name) = any_field_name(place) {
        s.shape.written_anywhere.insert(name);
    }
}

/// `x.f = …`.
pub fn check_assign(s: &mut Scanner, i: &syn::ExprAssign) {
    write(s, &i.left);
}

/// `mem::take(&mut x.f)`, `mem::replace(&mut x.f, …)`, `mem::swap(&mut x.f, …)`.
pub fn check_call(s: &mut Scanner, c: &syn::ExprCall) {
    let syn::Expr::Path(p) = &*c.func else {
        return;
    };
    let name = p.path.segments.last().map(|s| s.ident.to_string());
    if matches!(name.as_deref(), Some("take" | "replace" | "swap"))
        && p.path.segments.len() >= 2
        && p.path.segments[p.path.segments.len() - 2].ident == "mem"
        && let Some(first) = c.args.first()
    {
        write(s, first);
    }
}

/// `.f.take()`, `.f.insert(…)`, `.f.replace(…)` on an `Option` field.
pub fn check_method(s: &mut Scanner, m: &syn::ExprMethodCall) {
    if matches!(m.method.to_string().as_str(), "take" | "insert" | "replace") {
        write(s, &m.receiver);
    }
}

/// `x.f |= …` and the other compound writes; and stringly-status's comparison half.
pub fn check_binary(s: &mut Scanner, b: &syn::ExprBinary) {
    use syn::BinOp;
    match b.op {
        BinOp::AddAssign(_)
        | BinOp::SubAssign(_)
        | BinOp::MulAssign(_)
        | BinOp::DivAssign(_)
        | BinOp::RemAssign(_)
        | BinOp::BitXorAssign(_)
        | BinOp::BitAndAssign(_)
        | BinOp::BitOrAssign(_)
        | BinOp::ShlAssign(_)
        | BinOp::ShrAssign(_) => write(s, &b.left),
        BinOp::Eq(_) | BinOp::Ne(_) => {
            let named = |e: &syn::Expr| status_binding(e);
            let literal = |e: &syn::Expr| str_literal(e).is_some();
            if let Some(name) = named(&b.left)
                .filter(|_| literal(&b.right))
                .or_else(|| named(&b.right).filter(|_| literal(&b.left)))
                && !parsing_external_data(s)
            {
                s.emit(
                    Axis::Shape,
                    "stringly-status",
                    b.span(),
                    format!("`{name}` compared with a string literal"),
                );
            }
        }
        _ => {}
    }
}

fn str_literal(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(s.value()),
        syn::Expr::Reference(r) => str_literal(&r.expr),
        syn::Expr::Paren(p) => str_literal(&p.expr),
        _ => None,
    }
}

/// `status`, `x.state`, `status.as_str()`, `&self.state`: the name, if it is `status` or `state`.
fn status_binding(e: &syn::Expr) -> Option<String> {
    let name = match e {
        syn::Expr::Path(p) if p.path.segments.len() == 1 => p.path.segments[0].ident.to_string(),
        syn::Expr::Field(f) => match &f.member {
            syn::Member::Named(n) => n.to_string(),
            syn::Member::Unnamed(_) => return None,
        },
        syn::Expr::MethodCall(m)
            if matches!(
                m.method.to_string().as_str(),
                "as_str" | "as_deref" | "as_ref" | "trim" | "to_lowercase" | "to_ascii_lowercase"
            ) =>
        {
            return status_binding(&m.receiver);
        }
        syn::Expr::Reference(r) => return status_binding(&r.expr),
        syn::Expr::Unary(u) => return status_binding(&u.expr),
        syn::Expr::Paren(p) => return status_binding(&p.expr),
        _ => return None,
    };
    matches!(name.as_str(), "status" | "state").then_some(name)
}

/// Inside a function whose job is reading external data, where the string is the input.
fn parsing_external_data(s: &mut Scanner) -> bool {
    s.current_fn().is_some_and(|f| {
        let n = f.name.to_ascii_lowercase();
        n.starts_with("parse")
            || n == "from_str"
            || n.contains("decode")
            || n.contains("deserialize")
    })
}

/// Whether `name` is a lifecycle enum's: ends in `State` or `Phase`, or is `Ending` or `Status`.
fn lifecycle_enum(name: &str) -> bool {
    name.ends_with("State") || name.ends_with("Phase") || name == "Ending" || name == "Status"
}

/// The lifecycle enums whose variants a pattern names, anywhere in it.
fn lifecycle_enums_in(p: &syn::Pat, out: &mut BTreeSet<String>) {
    use syn::visit::Visit;
    struct Paths<'a>(&'a mut BTreeSet<String>);
    impl<'ast> Visit<'ast> for Paths<'_> {
        fn visit_path(&mut self, p: &'ast syn::Path) {
            let n = p.segments.len();
            if n >= 2 {
                let owner = p.segments[n - 2].ident.to_string();
                if lifecycle_enum(&owner) {
                    self.0.insert(owner);
                }
            }
            syn::visit::visit_path(self, p);
        }
    }
    Paths(out).visit_pat(p);
}

/// state-wildcard, and stringly-status's `match` half.
pub fn check_match(s: &mut Scanner, m: &syn::ExprMatch) {
    let wildcard = m
        .arms
        .iter()
        .find(|a| matches!(a.pat, syn::Pat::Wild(_)) && a.guard.is_none());
    if let Some(wildcard) = wildcard {
        let mut enums = BTreeSet::new();
        for arm in &m.arms {
            lifecycle_enums_in(&arm.pat, &mut enums);
        }
        if !enums.is_empty() {
            let names: Vec<String> = enums.into_iter().collect();
            s.emit(
                Axis::Shape,
                "state-wildcard",
                wildcard.pat.span(),
                format!(
                    "`_ =>` in a match on `{}`: name every variant",
                    names.join("`, `")
                ),
            );
        }
    }
    if let Some(name) = status_binding(&m.expr)
        && m.arms
            .iter()
            .any(|a| matches!(&a.pat, syn::Pat::Lit(l) if matches!(l.lit, syn::Lit::Str(_))))
        && !parsing_external_data(s)
    {
        s.emit(
            Axis::Shape,
            "stringly-status",
            m.expr.span(),
            format!("`{name}` matched against string literals"),
        );
    }
}

/// The crate a workspace-relative path belongs to: `crates/<name>/…`.
fn crate_of(rel: &str) -> &str {
    rel.strip_prefix("crates/")
        .and_then(|r| r.split('/').next())
        .unwrap_or(rel)
}

/// phase-fields, judged once every file of every crate has been read.
pub fn phase_fields(files: &[(String, FileShape)]) -> Vec<Finding> {
    let mut written: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut written_anywhere: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (rel, shape) in files {
        written
            .entry(crate_of(rel))
            .or_default()
            .extend(shape.written.iter().map(String::as_str));
        written_anywhere
            .entry(crate_of(rel))
            .or_default()
            .extend(shape.written_anywhere.iter().map(String::as_str));
    }
    let mut out = Vec::new();
    for (rel, shape) in files {
        for st in &shape.structs {
            let crate_writes = if WRITTEN_THROUGH_A_GUARD.contains(&st.item.as_str()) {
                &written_anywhere[crate_of(rel)]
            } else {
                &written[crate_of(rel)]
            };
            let phased: Vec<&str> = st
                .fields
                .iter()
                .map(String::as_str)
                .filter(|f| crate_writes.contains(f))
                .collect();
            if phased.len() >= PHASE_FIELDS_AT {
                out.push(Finding {
                    axis: Axis::Shape,
                    file: st.file.clone(),
                    item: st.item.clone(),
                    line: st.line,
                    rule: "phase-fields",
                    detail: format!(
                        "{} bool/Option/Instant fields written after construction: {}",
                        phased.len(),
                        phased.join(", ")
                    ),
                });
            }
        }
    }
    out
}
