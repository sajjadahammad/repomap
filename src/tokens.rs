//! Fast token estimation and budget accounting.
//!
//! The estimate is a tokenizer-free heuristic. It is deliberately additive:
//! the estimate of a JSON document never exceeds the sum of its items'
//! estimates plus one per separator, which is what lets [`Budget`] promise a
//! hard ceiling while filling greedily.

use serde::Serialize;

use crate::error::{CtxError, Result};

pub const MIN_BUDGET: usize = 100;

#[derive(PartialEq, Clone, Copy)]
enum Class {
    Word,
    Space,
    Punct,
    Wide,
}

fn classify(c: char) -> Class {
    match c {
        c if c.is_ascii_alphanumeric() => Class::Word,
        c if c.is_ascii_whitespace() => Class::Space,
        c if c.is_ascii() => Class::Punct,
        _ => Class::Wide,
    }
}

/// Estimate how many LLM tokens `text` costs.
pub fn estimate(text: &str) -> usize {
    let mut total = 0;
    let mut run: Option<(Class, usize)> = None;
    let close = |run: Option<(Class, usize)>| match run {
        None => 0,
        Some((Class::Word, n)) => n.div_ceil(5),
        // A single space is normally merged into the following word.
        Some((Class::Space, n)) => usize::from(n > 1),
        Some((Class::Punct, n)) => n.div_ceil(2),
        Some((Class::Wide, n)) => n,
    };
    for c in text.chars() {
        let class = classify(c);
        run = match run {
            Some((prev, n)) if prev == class => Some((prev, n + 1)),
            other => {
                total += close(other);
                Some((class, 1))
            }
        };
    }
    total + close(run)
}

pub fn estimate_json<T: Serialize>(value: &T) -> usize {
    serde_json::to_string(value).map_or(0, |s| estimate(&s))
}

/// Greedy budget over JSON-serialized items.
pub struct Budget {
    max: usize,
    used: usize,
}

impl Budget {
    /// Reserves room for the surrounding object and the `truncated` report.
    pub fn new(max_tokens: usize) -> Result<Self> {
        if max_tokens < MIN_BUDGET {
            return Err(CtxError::InvalidArgs(format!(
                "max-tokens must be at least {MIN_BUDGET}"
            )));
        }
        let reserve = 40 + (max_tokens / 10).min(300);
        Ok(Self {
            max: max_tokens - reserve,
            used: 0,
        })
    }

    pub fn capacity(&self) -> usize {
        self.max
    }

    pub fn remaining(&self) -> usize {
        self.max - self.used
    }

    /// Charges `item` if it fits, otherwise leaves the budget untouched.
    pub fn try_add<T: Serialize>(&mut self, item: &T) -> bool {
        self.try_add_within(item, usize::MAX)
    }

    /// Like [`Budget::try_add`] with an additional per-item ceiling.
    pub fn try_add_within<T: Serialize>(&mut self, item: &T, ceiling: usize) -> bool {
        let cost = estimate_json(item) + 1;
        if cost > ceiling || cost > self.remaining() {
            return false;
        }
        self.used += cost;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimate_is_plausible() {
        assert_eq!(estimate(""), 0);
        let n = estimate("fn main() { println!(\"hello world\"); }");
        assert!((8..=20).contains(&n), "{n}");
    }

    #[test]
    fn whole_never_exceeds_sum_of_parts() {
        let items = ["fn a() {}", "  let x = 1;\n", "日本語", "a_b_c::<T>"];
        let whole = estimate_json(&items);
        let parts: usize = items.iter().map(|i| estimate_json(i) + 1).sum();
        assert!(whole <= parts + 2, "{whole} > {parts}");
    }

    #[test]
    fn rejects_oversized_items_and_tiny_budgets() {
        let mut b = Budget::new(100).unwrap();
        assert!(!b.try_add(&"word ".repeat(500)));
        assert!(b.try_add(&"ok"));
        assert!(Budget::new(10).is_err());
    }
}
