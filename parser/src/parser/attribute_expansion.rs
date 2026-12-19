//! The document-wide budget on how many bytes attribute references may splice
//! into a parse (the `max-attribute-expansion-size` attribute).
//!
//! `max-attribute-value-size` caps each *value* — which is what stops nested
//! attribute entries from expanding exponentially — but not how many times a
//! value is referenced. A document of many references to one large attribute
//! (`{big} {big} {big} …`) therefore still amplifies linearly: each few bytes
//! of input can emit up to that cap, so a few hundred kilobytes of source turn
//! into hundreds of megabytes of output. This budget bounds the total.

use crate::warnings::WarningKind;

/// The built-in default of `max-attribute-expansion-size`: 64 MiB, the same
/// generous figure as `max-include-size`. Real documents splice in a tiny
/// fraction of this; the limit exists to stop a crafted one.
pub(crate) const DEFAULT_MAX_ATTRIBUTE_EXPANSION_SIZE: usize = 64 * 1024 * 1024;

/// How much of the attribute-expansion budget one parse has spent.
///
/// Held by value in a [`Cell`](std::cell::Cell) on the [`Parser`] (the
/// substitution steps only ever hold `&Parser`), reset at the start of each
/// parse, and captured by the parser's look-ahead checkpoint, so the bytes a
/// speculative parse spliced in are refunded when it is rolled back — they are
/// spent again, once, by the parse that is kept.
///
/// A parser *clone* carries its own copy, and what the clone spends is not
/// charged back. That is the right answer for each clone the crate makes:
/// every one is a throwaway (the preprocessor's attribute-tracking pass, a
/// section-boundary probe), and the content it substitutes is substituted
/// again by the real parse.
///
/// [`Parser`]: crate::Parser
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct AttributeExpansionBudget {
    /// Bytes spliced in so far.
    spent: usize,

    /// Set once a reference has been refused. From then on every further
    /// reference is refused too, so everything after the point where the
    /// budget ran out stays literal, rather than shorter values sneaking in
    /// around longer ones that no longer fit.
    exhausted: bool,
}

/// What a substitution step does with one resolved attribute reference — see
/// [`AttributeExpansionBudget::charge`].
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum ExpansionCharge {
    /// Splice the value in.
    Expand,

    /// Leave the reference as literal text. The warning is present only for
    /// the reference that exhausted the budget, so a document is warned once
    /// however many references it then holds.
    Refuse(Option<WarningKind>),
}

impl AttributeExpansionBudget {
    /// Charges `bytes` against `limit` (`None`: no limit).
    ///
    /// An empty value costs nothing and always expands, as does every value
    /// when there is no limit.
    pub(crate) fn charge(&mut self, limit: Option<usize>, bytes: usize) -> ExpansionCharge {
        let Some(limit) = limit else {
            return ExpansionCharge::Expand;
        };

        if bytes == 0 {
            return ExpansionCharge::Expand;
        }

        if self.exhausted {
            return ExpansionCharge::Refuse(None);
        }

        match self.spent.checked_add(bytes) {
            Some(spent) if spent <= limit => {
                self.spent = spent;
                ExpansionCharge::Expand
            }

            _ => {
                self.exhausted = true;
                ExpansionCharge::Refuse(Some(WarningKind::MaxAttributeExpansionExceeded { limit }))
            }
        }
    }

    /// Whether any reference has been refused this parse.
    pub(crate) fn is_exhausted(&self) -> bool {
        self.exhausted
    }
}

#[cfg(test)]
mod tests {
    use super::{AttributeExpansionBudget, ExpansionCharge};
    use crate::warnings::WarningKind;

    #[test]
    fn expands_until_the_limit_then_refuses_everything_with_one_warning() {
        let mut budget = AttributeExpansionBudget::default();

        assert_eq!(budget.charge(Some(10), 4), ExpansionCharge::Expand);
        assert_eq!(budget.charge(Some(10), 6), ExpansionCharge::Expand);
        assert!(!budget.is_exhausted());

        assert_eq!(
            budget.charge(Some(10), 1),
            ExpansionCharge::Refuse(Some(WarningKind::MaxAttributeExpansionExceeded {
                limit: 10
            }))
        );
        assert!(budget.is_exhausted());

        // Sticky: nothing more expands, and the warning is not repeated.
        assert_eq!(budget.charge(Some(10), 1), ExpansionCharge::Refuse(None));
    }

    #[test]
    fn a_value_that_would_overflow_the_limit_is_refused_even_when_some_remains() {
        let mut budget = AttributeExpansionBudget::default();

        assert_eq!(budget.charge(Some(10), 8), ExpansionCharge::Expand);
        assert_eq!(
            budget.charge(Some(10), 3),
            ExpansionCharge::Refuse(Some(WarningKind::MaxAttributeExpansionExceeded {
                limit: 10
            }))
        );

        // A smaller value that would still have fit is refused too.
        assert_eq!(budget.charge(Some(10), 1), ExpansionCharge::Refuse(None));
    }

    #[test]
    fn empty_values_and_an_absent_limit_always_expand() {
        let mut budget = AttributeExpansionBudget::default();

        assert_eq!(budget.charge(None, usize::MAX), ExpansionCharge::Expand);
        assert_eq!(budget.charge(None, usize::MAX), ExpansionCharge::Expand);
        assert!(!budget.is_exhausted());

        assert_eq!(budget.charge(Some(0), 0), ExpansionCharge::Expand);
        assert_eq!(
            budget.charge(Some(0), 1),
            ExpansionCharge::Refuse(Some(WarningKind::MaxAttributeExpansionExceeded {
                limit: 0
            }))
        );
        assert_eq!(budget.charge(Some(0), 0), ExpansionCharge::Expand);
    }

    #[test]
    fn a_charge_that_would_overflow_usize_is_refused() {
        let mut budget = AttributeExpansionBudget::default();

        assert_eq!(budget.charge(Some(usize::MAX), 5), ExpansionCharge::Expand);
        assert_eq!(
            budget.charge(Some(usize::MAX), usize::MAX),
            ExpansionCharge::Refuse(Some(WarningKind::MaxAttributeExpansionExceeded {
                limit: usize::MAX
            }))
        );
    }
}
