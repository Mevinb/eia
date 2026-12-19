#[allow(dead_code)] // The replay uses only the direct and full-state trace runners.
#[path = "../benches/support/mod.rs"]
mod support;

use support::{Variant, run_trace, trace};

#[test]
fn shadow_matches_standalone_lru_on_both_large_traces() {
    for (workload, expected_savings) in
        [("shifting_hot_set", -41_300), ("expensive_llm", 94_457_850)]
    {
        let ops = trace(workload, 20_000);
        let lru = run_trace(&ops, Variant::Lru);
        let gdsf = run_trace(&ops, Variant::Gdsf1);
        let full = run_trace(&ops, Variant::GdsfShadow);
        let shadow = full.shadow.expect("full state includes Shadow LRU");

        assert_eq!(
            (full.hits, full.misses, full.cost),
            (gdsf.hits, gdsf.misses, gdsf.cost),
            "{workload} production"
        );
        assert_eq!(
            (shadow.hits, shadow.misses, shadow.cost),
            (lru.hits, lru.misses, lru.cost),
            "{workload} shadow"
        );
        assert_eq!(shadow.savings, lru.cost as i128 - gdsf.cost as i128);
        assert_eq!(shadow.savings, expected_savings, "{workload}");
    }
}
