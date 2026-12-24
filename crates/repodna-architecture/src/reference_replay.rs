// Module-private lane. Designed for one opt-in local session and a full fresh path scan.
use repodna_core::confidence::Confidence;

const SLOTS: usize = 64;
const MAX_LITERAL: usize = 256;

type Target = Option<(u32, Confidence)>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct RefKey {
    from: u32,
    source_bytes: [u8; 32],
    literal_len: u16,
    literal: [u8; MAX_LITERAL],
}

impl RefKey {
    fn new(from: usize, source_bytes: [u8; 32], literal: &str) -> Option<Self> {
        let mut key = Self {
            from: u32::try_from(from).ok()?,
            source_bytes,
            literal_len: u16::try_from(literal.len()).ok()?,
            literal: [0; MAX_LITERAL],
        };
        key.literal
            .get_mut(..literal.len())?
            .copy_from_slice(literal.as_bytes());
        Some(key)
    }
}

#[derive(Clone, Copy)]
struct Record {
    key: RefKey,
    target: Target,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ReferenceNamespace(pub [u8; 64]);

pub struct CompletedReferenceMemo {
    namespace: ReferenceNamespace,
    records: [Option<Record>; SLOTS],
}

pub struct ReferenceRun<'a> {
    previous: Option<&'a CompletedReferenceMemo>,
    next: CompletedReferenceMemo,
}

impl<'a> ReferenceRun<'a> {
    pub fn start(
        namespace: ReferenceNamespace,
        previous: Option<&'a CompletedReferenceMemo>,
    ) -> Self {
        Self {
            previous: previous.filter(|old| old.namespace == namespace),
            next: CompletedReferenceMemo {
                namespace,
                records: [None; SLOTS],
            },
        }
    }

    pub(crate) fn resolve(
        &mut self,
        from: usize,
        source_bytes: [u8; 32],
        literal: &str,
        resolve: impl FnOnce() -> Option<(usize, Confidence)>,
    ) -> Option<(usize, Confidence)> {
        use std::hash::{DefaultHasher, Hash, Hasher};

        let Some(key) = RefKey::new(from, source_bytes, literal) else {
            return resolve();
        };
        let mut hash = DefaultHasher::new();
        from.hash(&mut hash);
        source_bytes.hash(&mut hash);
        literal.hash(&mut hash);
        let slot = (hash.finish() % SLOTS as u64) as usize;
        let prior = self.next.records[slot]
            .filter(|entry| entry.key == key)
            .or_else(|| {
                self.previous
                    .and_then(|old| old.records[slot])
                    .filter(|entry| entry.key == key)
            });

        let result = match prior {
            Some(previous) => previous
                .target
                .map(|(index, confidence)| (index as usize, confidence)),
            None => resolve(),
        };
        let target = match result {
            Some((index, confidence)) => {
                let Ok(index) = u32::try_from(index) else {
                    return result;
                };
                Some((index, confidence))
            }
            None => None,
        };
        self.next.records[slot] = Some(Record { key, target });
        result
    }

    // Call only following final successful local analysis and a cancellation check.
    // A failed/cancelled run drops the staged array without touching its predecessor.
    pub fn into_complete(self) -> CompletedReferenceMemo {
        self.next
    }
}

#[cfg(test)]
#[test]
fn reference_run_reuses_only_same_source_and_complete_target_namespace() {
    let ns = ReferenceNamespace([8; 64]);
    let mut cold = ReferenceRun::start(ns, None);
    assert_eq!(
        cold.resolve(0, [1; 32], "readme.md", || Some((2, Confidence::Medium))),
        Some((2, Confidence::Medium))
    );
    let prior = cold.into_complete();
    let mut warm = ReferenceRun::start(ns, Some(&prior));
    assert_eq!(
        warm.resolve(0, [1; 32], "readme.md", || panic!(
            "expected recorded lookup"
        )),
        Some((2, Confidence::Medium))
    );
    assert_eq!(warm.resolve(0, [2; 32], "readme.md", || None), None);
    // Simulate cancellation: following run still sees prior completed records.
    drop(warm);
    let mut after_cancellation = ReferenceRun::start(ns, Some(&prior));
    assert_eq!(
        after_cancellation.resolve(0, [1; 32], "readme.md", || panic!(
            "should not replace committed state"
        )),
        Some((2, Confidence::Medium))
    );
    // A changed candidate namespace, including a new earlier-precedence target, is cold.
    let mut changed_targets = ReferenceRun::start(ReferenceNamespace([9; 64]), Some(&prior));
    assert_eq!(
        changed_targets.resolve(0, [1; 32], "readme.md", || Some((1, Confidence::Low))),
        Some((1, Confidence::Low))
    );
}
