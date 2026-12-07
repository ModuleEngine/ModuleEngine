//! Synchronous work submitted by a system to the native jobs slot.

use crate::{
    CapabilityOwner, ContractRef, ModuleCost, ModuleImplementation, ModuleManifest, RUST_STATIC_ABI,
};
use std::{
    collections::BTreeMap,
    num::NonZeroUsize,
    sync::{Arc, LazyLock},
};

pub const JOBS_CONTRACT: &str = "jobs@1";
pub const JOBS_INLINE_ID: &str = "jobs.inline";

/// A batch of independent, zero-based jobs. Each job receives only the data
/// supplied by the caller. Shared inputs and results must be safe across workers.
pub trait JobBatch: Sync {
    fn run(&self, index: usize);
}

/// Process the half-open range [start, end) of the caller's slice.
pub trait JobChunks: Sync {
    fn run_chunk(&self, start: usize, end: usize);
}

/// The synchronous rust-static@1 provider interface for jobs@1.
///
/// On normal return, every index in 0..count must have run exactly once and its
/// results must be visible to the caller. All work must finish before returning
/// or unwinding. A provider may schedule jobs in any order.
pub trait JobsProvider: Send + Sync {
    fn run_batch(&self, count: usize, batch: &dyn JobBatch);
    /// Execution capacity, including the caller if it does the work.
    fn worker_count(&self) -> NonZeroUsize;
}

/// The jobs@1 service selected by the executable composition.
pub struct Jobs(Arc<dyn JobsProvider>);

impl Jobs {
    pub fn run_batch(&self, count: usize, batch: &dyn JobBatch) {
        if count == 0 {
            return;
        }
        #[cfg(feature = "system-access-checks")]
        let audited = AuditedBatch(batch);
        #[cfg(feature = "system-access-checks")]
        let batch = &audited;
        self.0.run_batch(count, batch);
    }

    /// Divide a slice of length len into consecutive, disjoint ranges.
    /// The callback operates on the corresponding part of its own slice.
    pub fn for_each_chunk(&self, len: usize, chunk_size: NonZeroUsize, chunks: &dyn JobChunks) {
        let size = chunk_size.get();
        self.run_batch(len.div_ceil(size), &ChunkBatch { len, size, chunks });
    }

    pub fn worker_count(&self) -> NonZeroUsize {
        self.0.worker_count()
    }
}

struct ChunkBatch<'a> {
    len: usize,
    size: usize,
    chunks: &'a dyn JobChunks,
}

impl JobBatch for ChunkBatch<'_> {
    fn run(&self, index: usize) {
        let start = index * self.size;
        let end = start + (self.len - start).min(self.size);
        self.chunks.run_chunk(start, end);
    }
}

#[cfg(feature = "system-access-checks")]
struct AuditedBatch<'a>(&'a dyn JobBatch);

#[cfg(feature = "system-access-checks")]
impl JobBatch for AuditedBatch<'_> {
    fn run(&self, index: usize) {
        // Enter on the thread actually executing this job. Restore even if it
        // unwinds, so the owning system can publish outside the job boundary.
        let _scope = crate::system_access::JobScope::enter();
        self.0.run(index);
    }
}

struct Inline;

impl JobsProvider for Inline {
    fn run_batch(&self, count: usize, batch: &dyn JobBatch) {
        for index in 0..count {
            batch.run(index);
        }
    }

    fn worker_count(&self) -> NonZeroUsize {
        NonZeroUsize::MIN
    }
}

#[derive(Clone)]
pub(crate) struct JobsSlot {
    providers: BTreeMap<String, Arc<Jobs>>,
    bound: Arc<Jobs>,
}

impl Default for JobsSlot {
    fn default() -> Self {
        Self::stock().clone()
    }
}

impl JobsSlot {
    fn stock() -> &'static Self {
        static STOCK: LazyLock<JobsSlot> = LazyLock::new(|| {
            let inline = Arc::new(Jobs(Arc::new(Inline)));
            let mut slot = JobsSlot {
                providers: BTreeMap::new(),
                bound: inline.clone(),
            };
            let mut manifest = ModuleManifest::native(
                JOBS_INLINE_ID,
                env!("CARGO_PKG_VERSION"),
                CapabilityOwner::Engine,
            );
            manifest.cost = ModuleCost::Hot;
            manifest.implementation = ModuleImplementation::Builtin;
            manifest.provides.push(JOBS_CONTRACT.parse().unwrap());
            slot.install(&manifest, inline)
                .expect("built-in jobs provider");
            slot.bind(JOBS_INLINE_ID).expect("built-in jobs binding");
            slot
        });
        &STOCK
    }

    pub(crate) fn register(
        &mut self,
        manifest: &ModuleManifest,
        provider: Arc<dyn JobsProvider>,
    ) -> Result<(), String> {
        self.install(manifest, Arc::new(Jobs(provider)))
    }

    fn install(&mut self, manifest: &ModuleManifest, provider: Arc<Jobs>) -> Result<(), String> {
        manifest.validate()?;
        let compatible = |contract: &str, offered: &[ContractRef]| {
            contract
                .parse::<ContractRef>()
                .expect("native contract constant")
                .require(JOBS_CONTRACT, offered)
                .map_err(|error| format!("Jobs provider '{}': {error}", manifest.id))
        };
        compatible(JOBS_CONTRACT, &manifest.provides)?;
        compatible(RUST_STATIC_ABI, std::slice::from_ref(&manifest.abi))?;
        manifest
            .check_requirements(JOBS_CONTRACT, &[])
            .map_err(|error| format!("Jobs provider '{}': {error}", manifest.id))?;
        if self.providers.contains_key(&manifest.id) {
            return Err(format!(
                "Duplicate {JOBS_CONTRACT} provider '{}'",
                manifest.id
            ));
        }
        self.providers.insert(manifest.id.clone(), provider);
        Ok(())
    }

    pub(crate) fn bind(&mut self, id: &str) -> Result<(), String> {
        self.bound = self
            .providers
            .get(id)
            .cloned()
            .ok_or_else(|| format!("Unknown {JOBS_CONTRACT} provider '{id}'"))?;
        Ok(())
    }

    pub(crate) fn bound(&self) -> Arc<Jobs> {
        self.bound.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn inline_joins_in_order_on_the_calling_thread_and_splits_only_the_slice() {
        struct Probe {
            caller: std::thread::ThreadId,
            indices: Mutex<Vec<usize>>,
            ranges: Mutex<Vec<(usize, usize)>>,
        }
        impl JobBatch for Probe {
            fn run(&self, index: usize) {
                assert_eq!(std::thread::current().id(), self.caller);
                self.indices.lock().unwrap().push(index);
            }
        }
        impl JobChunks for Probe {
            fn run_chunk(&self, start: usize, end: usize) {
                assert_eq!(std::thread::current().id(), self.caller);
                self.ranges.lock().unwrap().push((start, end));
            }
        }

        let slot = JobsSlot::default();
        let jobs = slot.bound();
        assert_eq!(jobs.worker_count().get(), 1);
        let size = NonZeroUsize::new(3).unwrap();
        for _ in 0..2 {
            let probe = Probe {
                caller: std::thread::current().id(),
                indices: Mutex::default(),
                ranges: Mutex::default(),
            };
            jobs.run_batch(4, &probe);
            jobs.run_batch(0, &probe);
            jobs.for_each_chunk(8, size, &probe);
            jobs.for_each_chunk(0, size, &probe);
            assert_eq!(probe.indices.into_inner().unwrap(), [0, 1, 2, 3]);
            assert_eq!(probe.ranges.into_inner().unwrap(), [(0, 3), (3, 6), (6, 8)]);
        }
    }
}
