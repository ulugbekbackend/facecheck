//! Turning a similarity score into a decision.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Match,
    Review,
    NoMatch,
}

impl Decision {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::Review => "review",
            Self::NoMatch => "no_match",
        }
    }

    /// Only a clear match counts as a match.
    pub fn is_match(self) -> bool {
        self == Self::Match
    }
}

/// `score >= threshold` is a match, within `margin` below it needs a review.
pub fn decide(score: f64, threshold: f64, margin: f64) -> Decision {
    if score >= threshold {
        Decision::Match
    } else if score >= threshold - margin {
        Decision::Review
    } else {
        Decision::NoMatch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones() {
        assert_eq!(decide(0.5, 0.363, 0.07), Decision::Match);
        assert_eq!(decide(0.363, 0.363, 0.07), Decision::Match);
        assert_eq!(decide(0.3, 0.363, 0.07), Decision::Review);
        assert_eq!(decide(0.293, 0.363, 0.07), Decision::Review);
        assert_eq!(decide(0.2, 0.363, 0.07), Decision::NoMatch);
        assert!(Decision::Match.is_match());
        assert!(!Decision::Review.is_match());
        assert!(!Decision::NoMatch.is_match());
    }
}
