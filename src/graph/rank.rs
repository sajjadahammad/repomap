//! File importance.

use std::collections::HashMap;

use crate::workspace::walker::is_test_path;

const DAMPING: f64 = 0.85;
const ITERATIONS: usize = 30;

/// PageRank over `edges` (importer index -> imported index), scaled so the
/// most central file scores 1.
pub fn centrality(nodes: usize, edges: &[(usize, usize)]) -> Vec<f64> {
    if nodes == 0 {
        return Vec::new();
    }
    let mut out_degree = vec![0usize; nodes];
    for (src, _) in edges {
        out_degree[*src] += 1;
    }
    let n = nodes as f64;
    let mut rank = vec![1.0 / n; nodes];
    for _ in 0..ITERATIONS {
        let dangling: f64 = (0..nodes)
            .filter(|i| out_degree[*i] == 0)
            .map(|i| rank[i])
            .sum();
        let mut next = vec![(1.0 - DAMPING + DAMPING * dangling) / n; nodes];
        for (src, dst) in edges {
            next[*dst] += DAMPING * rank[*src] / out_degree[*src] as f64;
        }
        rank = next;
    }
    let max = rank.iter().copied().fold(f64::MIN_POSITIVE, f64::max);
    rank.iter().map(|r| r / max).collect()
}

/// Combined score: import centrality plus recent git activity, with tests
/// ranked below production code.
pub fn score(path: &str, centrality: f64, recency: &HashMap<String, f64>) -> f64 {
    let base = centrality + 0.5 * recency.get(path).copied().unwrap_or(0.0);
    if is_test_path(path) {
        base * 0.25
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::centrality;

    #[test]
    fn most_imported_file_wins() {
        let r = centrality(4, &[(0, 2), (1, 2), (3, 2), (2, 1)]);
        assert_eq!(r[2], 1.0);
        assert!(r[1] > r[0]);
        assert!(centrality(0, &[]).is_empty());
    }
}
