//! Opt-in prototype wall-time observation. Not part of the normal runtime API.
use serde::Serialize;
use std::{
    cell::RefCell,
    sync::{Arc, Mutex},
    time::Instant,
};

const MAX_SPANS: usize = 262_144;

pub fn stage_core_sdk(
    root: &std::path::Path,
    workspace: &std::path::Path,
) -> Result<std::path::PathBuf, crate::ScriptError> {
    crate::reproducible::stage_sdk(root, workspace)?;
    Ok(workspace.join("sdk"))
}

#[derive(Clone, Debug, Serialize)]
pub struct SpanRecord {
    pub id: u64,
    pub parent: Option<u64>,
    pub thread: String,
    pub label: &'static str,
    pub begin_ns: u64,
    pub end_ns: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Snapshot {
    pub spans: Vec<SpanRecord>,
    pub values: Vec<serde_json::Value>,
    pub dropped: u64,
}

pub struct Recorder {
    origin: Instant,
    data: Mutex<Snapshot>,
    next: std::sync::atomic::AtomicU64,
    timing: bool,
    semantic: bool,
}

impl Recorder {
    pub fn shared(origin: Instant) -> Arc<Self> {
        Arc::new(Self {
            origin,
            data: Mutex::new(Snapshot::default()),
            next: 1.into(),
            timing: true,
            semantic: false,
        })
    }
    pub fn semantic(origin: Instant, timing: bool) -> Arc<Self> {
        Arc::new(Self {
            origin,
            data: Mutex::new(Snapshot::default()),
            next: 1.into(),
            timing,
            semantic: true,
        })
    }
    pub fn capture<T>(self: &Arc<Self>, f: impl FnOnce() -> T) -> T {
        let _scope = Scope::enter(Some(self.clone()));
        f()
    }
    pub fn snapshot(&self) -> Snapshot {
        self.data.lock().unwrap().clone()
    }
    pub fn take(&self) -> Snapshot {
        std::mem::take(&mut *self.data.lock().unwrap())
    }
    pub fn record_interval(&self, label: &'static str, begin: Instant, end: Instant) {
        if !self.timing {
            return;
        }
        let record = SpanRecord {
            id: self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            parent: None,
            thread: format!("{:?}", std::thread::current().id()),
            label,
            begin_ns: begin
                .duration_since(self.origin)
                .as_nanos()
                .min(u64::MAX as u128) as u64,
            end_ns: end
                .duration_since(self.origin)
                .as_nanos()
                .min(u64::MAX as u128) as u64,
        };
        let mut data = self.data.lock().unwrap();
        if data.spans.len() < MAX_SPANS {
            data.spans.push(record);
        } else {
            data.dropped += 1;
        }
    }
    fn now(&self) -> u64 {
        self.origin.elapsed().as_nanos().min(u64::MAX as u128) as u64
    }
}

#[derive(Default)]
struct Active {
    recorder: Option<Arc<Recorder>>,
    stack: Vec<u64>,
}

thread_local! {
    static ACTIVE: RefCell<Active> = const { RefCell::new(Active {recorder: None, stack: Vec::new()}) };
}

pub(crate) struct Scope(Option<Active>);
impl Scope {
    pub(crate) fn enter(recorder: Option<Arc<Recorder>>) -> Self {
        let previous = ACTIVE.with(|current| current.replace(Active::default()));
        let stack = match (&previous.recorder, &recorder) {
            (Some(old), Some(new)) if Arc::ptr_eq(old, new) => previous.stack.clone(),
            _ => Vec::new(),
        };
        ACTIVE.with(|current| {
            current.replace(Active { recorder, stack });
        });
        Self(Some(previous))
    }
}
impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.with(|current| {
            current.replace(self.0.take().unwrap());
        });
    }
}

pub(crate) struct Span {
    recorder: Arc<Recorder>,
    record: Option<SpanRecord>,
}

pub(crate) fn span(label: &'static str) -> Option<Span> {
    ACTIVE.with(|current| {
        let mut current = current.borrow_mut();
        let recorder = current.recorder.clone()?;
        if !recorder.timing {
            return None;
        }
        let id = recorder
            .next
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let parent = current.stack.last().copied();
        current.stack.push(id);
        let record = SpanRecord {
            id,
            parent,
            thread: format!("{:?}", std::thread::current().id()),
            label,
            begin_ns: recorder.now(),
            end_ns: 0,
        };
        Some(Span {
            recorder,
            record: Some(record),
        })
    })
}

pub(crate) fn semantic(label: &'static str, value: &impl Serialize) {
    ACTIVE.with(|current| {
        let current = current.borrow();
        let Some(recorder) = &current.recorder else {
            return;
        };
        if !recorder.semantic {
            return;
        }
        let mut data = recorder.data.lock().unwrap();
        if data.values.len() < MAX_SPANS {
            data.values
                .push(serde_json::json!({"label": label, "value": value}));
        } else {
            data.dropped += 1;
        }
    });
}

impl Drop for Span {
    fn drop(&mut self) {
        let mut record = self.record.take().unwrap();
        record.end_ns = self.recorder.now();
        ACTIVE.with(|current| {
            let mut current = current.borrow_mut();
            assert_eq!(
                current.stack.pop(),
                Some(record.id),
                "prototype span nesting changed"
            );
        });
        let mut data = self.recorder.data.lock().unwrap();
        if data.spans.len() < MAX_SPANS {
            data.spans.push(record);
        } else {
            data.dropped += 1;
        }
    }
}
