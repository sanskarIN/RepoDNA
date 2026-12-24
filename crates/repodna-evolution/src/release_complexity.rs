//! Project exact tagged endpoint lexical samples without interpolating missing snapshots.

use repodna_core::model::evolution::{
    HistoricalComplexitySample, ReleaseComplexityComparison, ReleaseComplexityStatus, Snapshot,
};

fn sample_for(
    snapshots: &[Snapshot],
    revision: &str,
) -> Result<Option<HistoricalComplexitySample>, ()> {
    let mut hits = snapshots
        .iter()
        .filter(|snapshot| snapshot.revision == revision);
    let first = hits.next();
    if hits.next().is_some() {
        return Err(());
    }
    Ok(first
        .and_then(|entry| entry.architecture.as_ref())
        .and_then(|entry| entry.lexical_complexity))
}

pub fn compare_complexity(
    snapshots: &[Snapshot],
    before: &str,
    after: &str,
) -> ReleaseComplexityComparison {
    let before = sample_for(snapshots, before);
    let after = sample_for(snapshots, after);
    let status = match (&before, &after) {
        (Err(()), _) | (_, Err(())) => ReleaseComplexityStatus::AmbiguousSnapshot,
        (Ok(Some(_)), Ok(Some(_))) => ReleaseComplexityStatus::ObservedSamples,
        _ => ReleaseComplexityStatus::SampleUnavailable,
    };
    ReleaseComplexityComparison {
        status,
        before: before.ok().flatten(),
        after: after.ok().flatten(),
    }
}
