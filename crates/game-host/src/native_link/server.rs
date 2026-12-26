use super::wire::*;
use super::{Action, GamePort, Inspection, Outcome, Receipt, Request, Signal, Subscription};
use std::collections::VecDeque;
use std::io;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;
use std::time::Instant;

/// No listener exists unless the game explicitly calls serve. The returned
/// bearer ticket belongs to this process only. Never persist it in a project.
pub fn serve() -> Result<(GamePort, String), String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let game = random_id()?;
    let grant = format!("{:016x}{:016x}", random_id()?, random_id()?);
    let ticket = format!("ME2-{port}-{game:016x}-{grant}");
    let (mut broker, owner) = Broker::pair();
    thread::Builder::new()
        .name("native-inspector".into())
        .spawn(move || {
            let mut session = 0_u64;
            while !broker.signal.closed.load(Ordering::Acquire) {
                if let Ok((mut stream, addr)) = listener.accept()
                    && addr.ip().is_loopback()
                {
                    session = session.wrapping_add(1).max(1);
                    let _ = broker.run(&mut stream, game, &grant, session);
                    if broker.signal.session.swap(0, Ordering::AcqRel) != 0 {
                        broker.signal.notify();
                    }
                }
                thread::sleep(PERIOD);
            }
        })
        .map_err(|e| e.to_string())?;
    Ok((owner, ticket))
}

const HISTORY: usize = 32;

struct Record {
    client: u64,
    command: Command,
    outcome: Outcome,
}

struct Broker {
    signal: Arc<Signal>,
    requests: SyncSender<Request>,
    replies: Receiver<Receipt>,
    samples: SyncSender<Subscription>,
    history: VecDeque<Record>,
    next: u64,
}

impl Broker {
    fn pair() -> (Self, GamePort) {
        let signal = Arc::new(Signal::default());
        let (requests, rx) = sync_channel(1);
        let (tx, replies) = sync_channel(1);
        let (samples, sub) = sync_channel(1);
        let owner = GamePort {
            signal: signal.clone(),
            requests: rx,
            replies: tx,
            samples: sub,
        };
        (
            Self {
                signal,
                requests,
                replies,
                samples,
                history: VecDeque::with_capacity(HISTORY),
                next: 1,
            },
            owner,
        )
    }

    fn run(
        &mut self,
        stream: &mut TcpStream,
        game: u64,
        grant: &str,
        session: u64,
    ) -> io::Result<()> {
        stream.set_nonblocking(false)?;
        configure(stream)?;
        send(
            stream,
            &Hello {
                version: VERSION,
                game,
            },
        )?;
        let login: Login = receive(stream)?;
        if login.version != VERSION || login.game != game || login.grant != grant {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        self.signal.session.store(session, Ordering::Release);
        let mut feed = Feed::default();
        while !self.signal.closed.load(Ordering::Acquire) {
            let poll: Poll = receive(stream)?;
            let start = Instant::now();
            if let Ok(result) = self.replies.try_recv()
                && let Some(last) = self.history.back_mut()
                && last.command.seq == result.seq
            {
                last.outcome = result.outcome;
            }
            let receipt = poll.command.map(|command| Receipt {
                seq: command.seq,
                outcome: self.admit(login.client, command, feed.observed(&poll)),
            });
            let update = feed.poll(&poll, self);
            send(
                stream,
                &Answer {
                    next: self.next,
                    receipt,
                    update,
                },
            )?;
            thread::sleep(PERIOD.saturating_sub(start.elapsed()));
        }
        Ok(())
    }

    // The watermark survives reattachment AND history eviction. Never
    // interpret a retry with different arguments as a new mutation.
    fn admit(&mut self, client: u64, command: Command, selected: Option<u64>) -> Outcome {
        if command.seq != self.next || self.next == u64::MAX {
            return self
                .history
                .iter()
                .find(|r| r.client == client && r.command == command)
                .map(|r| r.outcome.clone())
                .unwrap_or_else(|| Outcome::Refused("Unknown or expired command ID".into()));
        }
        if self
            .history
            .back()
            .is_some_and(|r| r.outcome == Outcome::Accepted)
        {
            return Outcome::Refused("Another command is still in flight".into());
        }
        if let Action::SetColor { id, .. } = command.action
            && selected != Some(id)
        {
            return Outcome::Refused("Select the object first".into());
        }
        let request = Request {
            seq: command.seq,
            action: command.action,
            expected: command.expected,
            session: self.signal.session.load(Ordering::Acquire),
        };
        if self.requests.try_send(request).is_err() {
            return Outcome::Refused("Game mailbox unavailable".into());
        }
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(Record {
            client,
            command,
            outcome: Outcome::Accepted,
        });
        self.next += 1;
        self.signal.notify();
        Outcome::Accepted
    }
}

#[derive(Default)]
struct Feed {
    selection: Selection,
    previous: Option<(u64, Inspection)>,
    pending: Option<Receiver<Inspection>>,
    serial: u64,
}

impl Feed {
    fn observed(&self, poll: &Poll) -> Option<u64> {
        let (serial, state) = self.previous.as_ref()?;
        let id = state.object.as_ref()?.id;
        (poll.selection == self.selection
            && poll.since == Some(*serial)
            && Some(id) == self.selection.selected)
            .then_some(id)
    }

    fn poll(&mut self, poll: &Poll, broker: &Broker) -> Option<Update> {
        if self.selection != poll.selection
            || self
                .previous
                .as_ref()
                .is_some_and(|p| Some(p.0) != poll.since)
        {
            self.selection = poll.selection;
            self.previous = None;
            self.pending = None;
        }
        let mut update = None;
        if let Some(mut state) = self.pending.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.pending = None;
            let reset = self
                .previous
                .as_ref()
                .is_some_and(|(_, prior)| prior.revision.generation != state.revision.generation);
            if reset {
                // This sample lacks a directory for the new generation.
                self.previous = None;
            } else {
                let base = self.previous.as_ref().map(|(id, _)| *id);
                let same_object = self
                    .previous
                    .as_ref()
                    .is_some_and(|(_, prior)| prior.object == state.object);
                self.serial += 1;
                self.previous = Some((self.serial, state.clone()));
                if same_object {
                    state.object = None;
                }
                update = Some(Update {
                    base,
                    serial: self.serial,
                    same_object,
                    state,
                });
            }
        }
        if self.pending.is_none() {
            let (reply, rx) = sync_channel(1);
            let sub = Subscription {
                session: broker.signal.session.load(Ordering::Acquire),
                selected: self.selection.selected,
                debug: self.selection.debug,
                list: self.previous.is_none(),
                reply,
            };
            if broker.samples.try_send(sub).is_ok() {
                self.pending = Some(rx);
                broker.signal.notify();
            }
        }
        update
    }
}
