use super::wire::*;
use super::{Action, Outcome, Receipt, Revision, View};
use std::io;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

/// The UI only locks a small in-memory cache. No I/O, sleeping or
/// serialization takes place while that lock is held.
pub struct Client(Arc<Shared>);

#[derive(Default)]
struct Shared {
    closed: AtomicBool,
    cache: Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    view: View,
    selection: Selection,
    since: Option<u64>,
    pending: Option<Command>,
    next: u64,
}

impl Client {
    pub fn connect(ticket: &str) -> Result<Self, String> {
        let ticket = Ticket::parse(ticket)?;
        let client = random_id()?;
        let shared = Arc::new(Shared::default());
        shared.cache().view.game_id = ticket.game;
        let worker = shared.clone();
        thread::Builder::new()
            .name("native-client".into())
            .spawn(move || {
                while !worker.closed.load(Ordering::Acquire) {
                    if let Err(err) = worker.observe(&ticket, client) {
                        let mut cache = worker.cache();
                        cache.view.connected = false;
                        cache.view.error =
                            Some(format!("Connection unavailable ({err}). Retrying…"));
                        cache.invalidate();
                    }
                    thread::sleep(Duration::from_millis(250));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self(shared))
    }

    pub fn view(&self) -> View {
        self.0.cache().view.clone()
    }

    pub fn select(&self, selected: Option<u64>, debug: bool) -> Result<(), String> {
        let mut cache = self.0.cache();
        cache.check_idle()?;
        cache.selection.selected = selected;
        cache.selection.debug = debug;
        cache.invalidate();
        Ok(())
    }

    pub fn refresh(&self) -> Result<(), String> {
        let mut cache = self.0.cache();
        cache.check_idle()?;
        cache.invalidate();
        Ok(())
    }

    pub fn submit(&self, expected: Revision, action: Action) -> Result<u64, String> {
        let mut cache = self.0.cache();
        cache.check_idle()?;
        if !cache.view.connected || cache.view.state.is_none() {
            return Err("Wait for a current Inspector sample".into());
        }
        if let Action::SetColor { id, .. } = action
            && cache
                .view
                .state
                .as_ref()
                .and_then(|s| s.object.as_ref())
                .map(|o| o.id)
                != Some(id)
        {
            return Err("Select a live object first".into());
        }
        let seq = cache.next;
        cache.pending = Some(Command {
            seq,
            expected,
            action,
        });
        cache.view.receipt = Some(Receipt {
            seq,
            outcome: Outcome::Queued,
        });
        Ok(seq)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.0.closed.store(true, Ordering::Release);
    }
}

impl Shared {
    fn cache(&self) -> MutexGuard<'_, Cache> {
        self.cache.lock().expect("native Inspector cache poisoned")
    }

    fn observe(&self, ticket: &Ticket, client: u64) -> io::Result<()> {
        let mut stream = TcpStream::connect_timeout(&ticket.addr, TIMEOUT)?;
        configure(&stream)?;
        let hello: Hello = receive(&mut stream)?;
        if hello.version != VERSION || hello.game != ticket.game {
            return Err(io::Error::other(
                "Game identity or protocol version changed",
            ));
        }
        send(
            &mut stream,
            &Login {
                version: VERSION,
                game: ticket.game,
                grant: ticket.grant.clone(),
                client,
            },
        )?;
        while !self.closed.load(Ordering::Acquire) {
            let start = Instant::now();
            let poll = {
                let cache = self.cache();
                Poll {
                    selection: cache.selection,
                    since: cache.since,
                    command: cache.pending,
                }
            };
            send(&mut stream, &poll)?;
            let answer: Answer = receive(&mut stream)?;
            self.cache().ingest(&poll, answer)?;
            thread::sleep(PERIOD.saturating_sub(start.elapsed()));
        }
        Ok(())
    }
}

impl Cache {
    fn invalidate(&mut self) {
        self.view.state = None;
        self.since = None;
        self.selection.revision = self.selection.revision.wrapping_add(1);
    }

    fn check_idle(&self) -> Result<(), String> {
        if self.pending.is_some() {
            Err("Waiting for the previous command result".into())
        } else {
            Ok(())
        }
    }

    fn ingest(&mut self, poll: &Poll, answer: Answer) -> io::Result<()> {
        if poll.command.map(|c| c.seq) != answer.receipt.as_ref().map(|r| r.seq) {
            return Err(io::Error::other("Incorrect command receipt"));
        }
        self.view.connected = true;
        self.view.error = None;
        self.next = answer.next;
        if let Some(receipt) = answer.receipt {
            if receipt.outcome != Outcome::Accepted {
                self.pending = None;
                // The sample may have been taken before application.
                if matches!(receipt.outcome, Outcome::Applied(_)) {
                    self.invalidate();
                }
            }
            self.view.receipt = Some(receipt);
        }
        if self.selection == poll.selection
            && let Some(update) = answer.update
        {
            self.apply(update);
        }
        Ok(())
    }

    fn apply(&mut self, update: Update) {
        let mut state = update.state;
        if let Some(base) = update.base {
            let Some(previous) = self.view.state.take() else {
                self.invalidate();
                return;
            };
            if self.since != Some(base)
                || update.serial != base.checked_add(1).unwrap_or_default()
                || state.revision.generation != previous.revision.generation
            {
                self.invalidate();
                return;
            }
            if update.same_object {
                state.object = previous.object;
            }
            state.objects = previous.objects;
        }
        self.since = Some(update.serial);
        self.view.state = Some(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_link::{Inspection, ObjectView};

    fn sample(base: Option<u64>, serial: u64) -> Update {
        Update {
            base,
            serial,
            same_object: base.is_some(),
            state: Inspection {
                object: base.is_none().then(|| ObjectView {
                    id: 8,
                    name: "entity".into(),
                    color: [5; 4],
                    position: [0.; 3],
                }),
                ..Default::default()
            },
        }
    }

    #[test]
    fn missing_delta_invalidates_instead_of_reusing_old_values() {
        let mut cache = Cache::default();
        cache.apply(sample(None, 1));
        cache.apply(sample(Some(1), 2));
        assert_eq!(
            cache
                .view
                .state
                .as_ref()
                .unwrap()
                .object
                .as_ref()
                .unwrap()
                .id,
            8
        );
        cache.apply(sample(Some(3), 4));
        assert!(cache.view.state.is_none() && cache.since.is_none());
        cache.apply(sample(None, 5));
        assert_eq!(cache.since, Some(5));
    }

    #[test]
    fn obsolete_response_cannot_restore_a_previous_selection() {
        let mut cache = Cache::default();
        cache.invalidate();
        cache
            .ingest(
                &Poll::default(),
                Answer {
                    next: 1,
                    receipt: None,
                    update: Some(sample(None, 1)),
                },
            )
            .unwrap();
        assert!(cache.view.state.is_none());
    }
}
