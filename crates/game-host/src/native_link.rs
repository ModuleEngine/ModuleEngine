//! Opt-in inspection of a running native game. Only the network threads touch
//! sockets. The owner services at most one command and one sample in flight;
//! it never waits for the Inspector and never sends a frame or a world.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};

mod client;
mod server;
mod wire;

pub use client::Client;
pub use server::serve;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Revision {
    pub generation: u64,
    pub tick: u64,
    pub edit: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Action {
    Pause,
    Resume,
    SetColor { id: u64, color: [u8; 4] },
    Profile(bool),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ObjectView {
    pub id: u64,
    pub name: String,
    pub color: [u8; 4],
    pub position: [f32; 3],
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
pub struct Inspection {
    pub revision: Revision,
    pub paused: bool,
    pub closing_for_save: bool,
    pub profiling: bool,
    pub object: Option<ObjectView>,
    pub objects: Vec<(u64, String)>,
    pub debug: Option<String>,
    pub profile: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Outcome {
    Queued,
    Accepted,
    Refused(String),
    Applied(Revision),
    Failed(String),
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Receipt {
    pub seq: u64,
    pub outcome: Outcome,
}

#[derive(Clone, Default, Debug)]
pub struct View {
    pub connected: bool,
    pub game_id: u64,
    pub state: Option<Inspection>,
    pub error: Option<String>,
    pub receipt: Option<Receipt>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub seq: u64,
    pub expected: Revision,
    pub action: Action,
    pub session: u64,
}

pub struct Subscription {
    pub selected: Option<u64>,
    pub debug: bool,
    pub list: bool,
    session: u64,
    reply: SyncSender<Inspection>,
}

#[derive(Default)]
struct Signal {
    closed: AtomicBool,
    session: AtomicU64,
    wake: OnceLock<Arc<dyn Fn() + Send + Sync>>,
}

impl Signal {
    fn notify(&self) {
        if let Some(wake) = self.wake.get() {
            wake();
        }
    }
}

/// Single owner endpoint. An accepted request stays in the mailbox even
/// if the observer goes away before it receives the admission receipt.
pub struct GamePort {
    signal: Arc<Signal>,
    requests: Receiver<Request>,
    replies: SyncSender<Receipt>,
    samples: Receiver<Subscription>,
}

impl GamePort {
    pub fn set_waker(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        let _ = self.signal.wake.set(wake);
    }

    pub fn session(&self) -> u64 {
        self.signal.session.load(Ordering::Acquire)
    }

    pub fn connected(&self) -> bool {
        self.session() != 0
    }

    pub fn try_command(&mut self) -> Option<Request> {
        self.requests.try_recv().ok()
    }

    pub fn finish(&mut self, request: Request, actual: Revision, result: Result<(), String>) {
        // The broker only admits another request after consuming this reply.
        let outcome = match result {
            Ok(()) => Outcome::Applied(actual),
            Err(error) => Outcome::Failed(error.chars().take(512).collect()),
        };
        let _ = self.replies.try_send(Receipt {
            seq: request.seq,
            outcome,
        });
    }

    pub fn sample_due(&mut self) -> Option<Subscription> {
        self.samples
            .try_recv()
            .ok()
            .filter(|sub| sub.session == self.session())
    }

    pub fn publish(&mut self, subscription: Subscription, state: Inspection) {
        let _ = subscription.reply.try_send(state);
    }
}

impl Drop for GamePort {
    fn drop(&mut self) {
        self.signal.closed.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests;
