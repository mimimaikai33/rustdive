//! Similarity and confidence for path 2.
//!
//! The measurement that justifies this path: a 300-million-parameter embedding
//! model answers the question "which node matches the goal" with 10 out of 10
//! hits, while a 1.7-billion generation model manages 6 to 7 out of 10. The
//! reason is the kind of task: the question is retrieval, not generation. There
//! is nothing to phrase, only to compare — and comparing costs no decode step.
//!
//! That is why there is deliberately no arithmetic here that a model would
//! need, but only what stays correct independently of one: cosine, ranking, and
//! the decision about when a result is too close to act on.
//!
//! Number formats: computed in `f64`, stored in `f32`. A dot product over 768
//! dimensions in `f32` loses enough digits that two nearly equal candidates
//! swap order — and then the agent clicks next to the target.

use serde::{Deserialize, Serialize};

/// A vector with cosine similarity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Embedding(pub Vec<f32>);

impl Embedding {
    pub fn dim(&self) -> usize {
        self.0.len()
    }

    /// Cosine against another vector.
    ///
    /// Returns 0.0 instead of NaN when a vector is empty, the dimensions do not
    /// match, or either of the two has length 0. A NaN would make every sort
    /// unpredictable — and an unpredictable agent is worse than one that says
    /// "I do not know".
    pub fn cosine(&self, other: &Embedding) -> f32 {
        cosine(&self.0, &other.0)
    }
}

/// Cosine of two vectors, computed in `f64`.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }

    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;

    for i in 0..a.len() {
        let x = a[i] as f64;
        let y = b[i] as f64;
        dot += x * y;
        na += x * x;
        nb += y * y;
    }

    let denom = na.sqrt() * nb.sqrt();
    if !denom.is_finite() || denom <= f64::EPSILON {
        return 0.0;
    }

    let c = dot / denom;
    if c.is_finite() { c as f32 } else { 0.0 }
}

/// A candidate with its similarity score.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scored {
    pub index: usize,
    pub score: f32,
}

/// Ranking of the candidates against a goal.
///
/// Descending by similarity, by index on a tie. The fixed second order is not
/// decoration: without it, the order of two equally scored nodes depends on the
/// sort implementation, and a replay would no longer be reproducible.
pub fn rank(goal: &[f32], candidates: &[&[f32]]) -> Vec<Scored> {
    let mut out: Vec<Scored> = candidates
        .iter()
        .enumerate()
        .map(|(index, c)| Scored {
            index,
            score: cosine(goal, c),
        })
        .collect();

    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.index.cmp(&b.index))
    });
    out
}

/// How confident the top of the ranking is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Confidence {
    /// Similarity of the best candidate.
    pub best: f32,
    /// Distance to the second best. With only one candidate: `best` itself.
    pub margin: f32,
    /// Whether the distance is large enough to act without asking.
    pub confident: bool,
}

/// Thresholds for when a semantic result counts as sound.
///
/// These numbers are deliberately high, and the reason is an unpleasant
/// measurement: on a real Finder screen, correct hits sat between 0.45 and
/// 0.66 and the two wrong ones at 0.40 and 0.45. The ranges overlap. The
/// similarity value alone therefore does not say whether the answer is right —
/// it only says how close the model sees the two texts.
///
/// The consequence is a decision, not a number: better not to act than to act
/// wrongly. At 0.50 and a 0.10 margin, four of eight measured cases stay safely
/// correct and none is wrong. Without the threshold it would be six correct and
/// one wrong. An agent that is right 75 percent of the time and presses the
/// wrong button in one case out of four is worse than one that passes half the
/// cases on.
///
/// This is a rule from eight cases, not a statistic. It stands here in one
/// place so that it gets corrected in exactly one place once there is more
/// data.
#[derive(Debug, Clone, Copy)]
pub struct Thresholds {
    /// Below this similarity the hit is meaningless.
    pub min_best: f32,
    /// Below this margin, first and second place are indistinguishable.
    pub min_margin: f32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            min_best: 0.50,
            min_margin: 0.10,
        }
    }
}

/// Scores the top of a ranking against the thresholds.
///
/// An empty ranking is never confident. A single candidate has no margin that
/// could be measured — it only counts if it hits clearly in absolute terms,
/// otherwise "there is only one button" would be a free pass.
pub fn assess(ranked: &[Scored], t: Thresholds) -> Confidence {
    let Some(first) = ranked.first() else {
        return Confidence {
            best: 0.0,
            margin: 0.0,
            confident: false,
        };
    };

    let margin = match ranked.get(1) {
        Some(second) => first.score - second.score,
        None => first.score,
    };

    Confidence {
        best: first.score,
        margin,
        confident: first.score >= t.min_best && margin >= t.min_margin,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_vectors_are_one() {
        let v = Embedding(vec![0.3, -0.1, 0.9, 0.0]);
        assert!((v.cosine(&v) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn orthogonal_vectors_are_zero() {
        assert!(cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
    }

    #[test]
    fn opposite_vectors_are_minus_one() {
        assert!((cosine(&[1.0, 2.0, 3.0], &[-1.0, -2.0, -3.0]) + 1.0).abs() < 1e-6);
    }

    #[test]
    fn magnitude_does_not_matter_only_direction_counts() {
        let a = cosine(&[1.0, 1.0], &[1.0, 1.0]);
        let b = cosine(&[7.5, 7.5], &[0.2, 0.2]);
        assert!((a - b).abs() < 1e-6);
    }

    #[test]
    fn zero_vector_gives_zero_and_no_nan() {
        let c = cosine(&[0.0, 0.0, 0.0], &[1.0, 2.0, 3.0]);
        assert_eq!(c, 0.0);
        assert!(c.is_finite());
    }

    #[test]
    fn different_dimensions_give_zero_instead_of_a_panic() {
        assert_eq!(cosine(&[1.0, 2.0], &[1.0, 2.0, 3.0]), 0.0);
        assert_eq!(cosine(&[], &[]), 0.0);
    }

    #[test]
    fn infinite_values_give_zero() {
        let c = cosine(&[f32::INFINITY, 1.0], &[1.0, 1.0]);
        assert_eq!(c, 0.0);
    }

    #[test]
    fn ranking_is_descending() {
        let goal = [1.0f32, 0.0];
        let a = [0.9f32, 0.1];
        let b = [0.0f32, 1.0];
        let c = [0.5f32, 0.5];
        let r = rank(&goal, &[&b, &a, &c]);
        assert_eq!(r.iter().map(|s| s.index).collect::<Vec<_>>(), vec![1, 2, 0]);
    }

    #[test]
    fn a_tie_stays_reproducible() {
        // Two identical candidates have to give the same order every time,
        // otherwise a replay cannot be followed.
        let goal = [1.0f32, 0.0];
        let x = [0.7f32, 0.7];
        let r1 = rank(&goal, &[&x, &x, &x]);
        let r2 = rank(&goal, &[&x, &x, &x]);
        assert_eq!(
            r1.iter().map(|s| s.index).collect::<Vec<_>>(),
            r2.iter().map(|s| s.index).collect::<Vec<_>>()
        );
        assert_eq!(
            r1.iter().map(|s| s.index).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
    }

    #[test]
    fn a_clear_hit_counts_as_confident() {
        let goal = [1.0f32, 0.0];
        let gut = [0.78f32, 0.4];
        let schlecht = [0.5f32, 0.7];
        let r = rank(&goal, &[&gut, &schlecht]);
        let c = assess(&r, Thresholds::default());
        assert!(c.confident, "{c:?}");
    }

    #[test]
    fn a_narrow_margin_counts_as_unsure() {
        let goal = [1.0f32, 0.0];
        let a = [0.70f32, 0.71];
        let b = [0.71f32, 0.70];
        let r = rank(&goal, &[&a, &b]);
        let c = assess(&r, Thresholds::default());
        assert!(!c.confident, "{c:?}");
    }

    #[test]
    fn a_weak_hit_counts_as_unsure_even_without_competition() {
        let goal = [1.0f32, 0.0];
        let nur_einer = [0.2f32, 0.98];
        let r = rank(&goal, &[&nur_einer]);
        let c = assess(&r, Thresholds::default());
        assert!(
            !c.confident,
            "a single weak candidate is no free pass: {c:?}"
        );
    }

    #[test]
    fn a_strong_single_hit_counts_as_confident() {
        let goal = [1.0f32, 0.0];
        let nur_einer = [0.95f32, 0.3];
        let r = rank(&goal, &[&nur_einer]);
        let c = assess(&r, Thresholds::default());
        assert!(c.confident, "{c:?}");
    }

    #[test]
    fn an_empty_ranking_is_never_confident() {
        let c = assess(&[], Thresholds::default());
        assert!(!c.confident);
        assert_eq!(c.best, 0.0);
    }

    #[test]
    fn three_hundred_sixty_eight_dimensions_stay_stable() {
        // The real dimension of nomic-embed-text is 768; 368 here, to make sure
        // the loop does not rely on round values.
        let mut a = vec![0.0f32; 368];
        for (i, x) in a.iter_mut().enumerate() {
            *x = ((i as f32) * 0.01).sin();
        }
        let b = a.clone();
        assert!((cosine(&a, &b) - 1.0).abs() < 1e-5);
    }
}
