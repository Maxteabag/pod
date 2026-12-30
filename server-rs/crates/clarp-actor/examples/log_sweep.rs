//! Measure the dormant compactor on a private copy of a closed synthetic journal.
//! Run from tools/bench-log-poll.py. Never open the input for writing.

use std::path::Path;
use std::time::Instant;

use clarp_actor::log_compaction::{CONSOLIDATED_GOAL_KIND, SUPERSEDED_KEYED_KINDS};
use clarp_store_sqlite::{CompactLogSpec, compact_log};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let scratch = Path::new("sweep");
    std::fs::create_dir(scratch)?;
    std::fs::copy("seed.db", scratch.join("log.db"))?;
    let codecs = clarp_codec::standard_set("zstd").ok_or("missing codec")?;
    let start = Instant::now();
    let report = compact_log(
        scratch,
        &codecs,
        CompactLogSpec {
            expected_last_seq: 200_000,
            superseded_kinds: SUPERSEDED_KEYED_KINDS,
            consolidated_kind: Some(CONSOLIDATED_GOAL_KIND),
        },
        |_, _| unreachable!("the fixture contains no plan deltas"),
    )?;
    println!(
        "{} {}",
        start.elapsed().as_nanos(),
        report.superseded_removed
    );
    Ok(())
}
