//! Words for people — prose.
//!
//! Text a person reads (a refusal over the socket, a CLI line, an MCP tool result, a `thiserror`
//! message, a log line) says what happened and what to do in plain words. A design-note
//! citation (`§5.4`, `§11 item 23`) means nothing to anyone without the design notes, so no
//! production string carries one. The one exception is a citation-only literal, the `spec`
//! argument of an `RpcError` constructor, which is a machine field and never printed.
//!
//! No allowlist: the rule has no tracked debt, so any finding fails the check.

use syn::spanned::Spanned;

use crate::scan::{Axis, Scanner};

pub const FIX: &str = "\
Say it in plain words: what happened, and what the reader can do about it. A design-note \
citation (`§5.4`, `§11 item 23`) belongs in a comment or in an `RpcError`'s separate `spec` \
argument, never in the message.";

/// `"§5.4"`, `"§2, §6.6"`, `"§9 M3, §11 item 23"`, `"race, §6.6"`: an `RpcError`'s `spec`.
pub fn is_citation(v: &str) -> bool {
    let parts: Vec<&str> = v.split(',').map(str::trim).collect();
    let section = |p: &str| {
        p.strip_prefix('§').is_some_and(|rest| {
            rest.split(' ').all(|w| {
                !w.is_empty()
                    && (w.chars().all(|c| c.is_ascii_digit() || c == '.')
                        || w == "item"
                        || w == "step"
                        || (w.starts_with('M') && w[1..].chars().all(|c| c.is_ascii_digit())))
            })
        })
    };
    let tag = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_lowercase());
    parts.iter().any(|p| section(p)) && parts.iter().all(|p| section(p) || tag(p))
}

pub fn check_literal(s: &mut Scanner, l: &syn::LitStr) {
    check_text(s, &l.value(), l.span());
}

/// A `#[error("…")]` message: attributes are otherwise skipped, and this one is printed.
pub fn check_attribute(s: &mut Scanner, a: &syn::Attribute) {
    if !a.path().is_ident("error") {
        return;
    }
    let syn::Meta::List(list) = &a.meta else {
        return;
    };
    for tt in list.tokens.clone() {
        if let proc_macro2::TokenTree::Literal(lit) = tt
            && let Ok(l) = syn::parse_str::<syn::LitStr>(&lit.to_string())
        {
            check_text(s, &l.value(), lit.span());
        }
    }
}

fn check_text(s: &mut Scanner, v: &str, span: proc_macro2::Span) {
    if v.contains('§') && !is_citation(v) {
        let head: String = v.chars().take(80).collect();
        s.emit(
            Axis::Prose,
            "design-citation-in-text",
            span,
            format!("text a person reads cites the design notes: {head:?}"),
        );
    }
}
