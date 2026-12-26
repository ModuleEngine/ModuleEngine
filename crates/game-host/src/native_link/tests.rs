use super::wire::*;
use super::{Action, GamePort, Inspection, Outcome, Revision, serve};
use std::io::Write;
use std::net::TcpStream;
use std::thread;
use std::time::{Duration, Instant};

fn socket(ticket: &Ticket) -> TcpStream {
    let mut stream = TcpStream::connect_timeout(&ticket.addr, TIMEOUT).unwrap();
    configure(&stream).unwrap();
    let hello: Hello = receive(&mut stream).unwrap();
    assert_eq!((hello.version, hello.game), (VERSION, ticket.game));
    stream
}

fn login(ticket: &Ticket, client: u64) -> TcpStream {
    let mut stream = socket(ticket);
    send(
        &mut stream,
        &Login {
            version: VERSION,
            game: ticket.game,
            grant: ticket.grant.clone(),
            client,
        },
    )
    .unwrap();
    stream
}

fn command(seq: u64, action: Action) -> Poll {
    Poll {
        command: Some(Command {
            seq,
            expected: Revision::default(),
            action,
        }),
        ..Poll::default()
    }
}

fn poll(stream: &mut TcpStream, poll: &Poll) -> Answer {
    send(stream, poll).unwrap();
    receive(stream).unwrap()
}

fn until<T>(mut get: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(item) = get() {
            return item;
        }
        assert!(Instant::now() < deadline, "Observer deadline");
        thread::sleep(Duration::from_millis(2));
    }
}

fn no_requests(port: &mut GamePort) {
    assert!(!port.connected());
    assert!(port.try_command().is_none());
    assert!(port.sample_due().is_none());
}

#[test]
fn no_export_without_grant_and_bounded_input() {
    let (mut port, token) = serve().unwrap();
    let ticket = Ticket::parse(&token).unwrap();
    assert!(Ticket::parse("ME2-host:1234-0-bad").is_err());
    no_requests(&mut port);
    for (version, game, grant) in [
        (VERSION + 1, ticket.game, ticket.grant.clone()),
        (VERSION, ticket.game ^ 1, ticket.grant.clone()),
        (VERSION, ticket.game, String::new()),
    ] {
        let mut stream = socket(&ticket);
        send(
            &mut stream,
            &Login {
                version,
                game,
                grant,
                client: 7,
            },
        )
        .unwrap();
        assert!(receive::<Answer>(&mut stream).is_err());
        no_requests(&mut port);
    }
    let mut stream = socket(&ticket);
    stream.write_all(&u32::MAX.to_be_bytes()).unwrap();
    assert!(receive::<Answer>(&mut stream).is_err());
    no_requests(&mut port);
}

#[test]
fn dropped_ack_overload_and_conflicting_retries_do_not_repeat_effects() {
    let (mut port, token) = serve().unwrap();
    let ticket = Ticket::parse(&token).unwrap();
    let mut stream = login(&ticket, 11);
    let pause = command(1, Action::Pause);
    send(&mut stream, &pause).unwrap();
    let admitted = until(|| port.try_command());
    assert_eq!(admitted.action, Action::Pause);
    // The peer disappears with the acknowledgment unread. No listener or
    // Editor is needed by the owner to complete its admitted work.
    drop(stream);
    until(|| (!port.connected()).then_some(()));
    let mut retry = login(&ticket, 11);
    assert_eq!(
        poll(&mut retry, &pause).receipt.unwrap().outcome,
        Outcome::Accepted
    );
    for request in [command(2, Action::Resume), command(1, Action::Resume)] {
        assert!(matches!(
            poll(&mut retry, &request).receipt.unwrap().outcome,
            Outcome::Refused(_)
        ));
    }
    let applied = Revision {
        edit: 1,
        ..Default::default()
    };
    port.finish(admitted, applied, Ok(()));
    assert_eq!(
        poll(&mut retry, &pause).receipt.unwrap().outcome,
        Outcome::Applied(applied)
    );
    assert!(port.try_command().is_none());
    drop(retry);
    let mut other = login(&ticket, 22);
    assert!(matches!(
        poll(&mut other, &pause).receipt.unwrap().outcome,
        Outcome::Refused(_)
    ));
    let edit = command(
        2,
        Action::SetColor {
            id: 7,
            color: [0; 4],
        },
    );
    assert!(matches!(
        poll(&mut other, &edit).receipt.unwrap().outcome,
        Outcome::Refused(_)
    ));
    assert!(port.try_command().is_none());
}

#[test]
fn stalled_subscriber_has_one_sample_and_does_not_gate_the_owner() {
    let (mut port, token) = serve().unwrap();
    let ticket = Ticket::parse(&token).unwrap();
    let mut stream = login(&ticket, 5);
    let request = Poll::default();
    assert!(poll(&mut stream, &request).update.is_none());
    let sub = until(|| port.sample_due());
    assert!(sub.list && !sub.debug);
    for _ in 0..3 {
        assert!(poll(&mut stream, &request).update.is_none());
        assert!(port.sample_due().is_none());
    }
    let sample = Inspection {
        objects: vec![(8, "eight".into())],
        ..Default::default()
    };
    port.publish(sub, sample);
    let first = poll(&mut stream, &request).update.unwrap();
    assert!(first.base.is_none());
    assert_eq!(first.state.objects.len(), 1);
    let next = until(|| port.sample_due());
    assert!(!next.list);
    port.publish(next, Inspection::default());
    let delta = poll(
        &mut stream,
        &Poll {
            since: Some(first.serial),
            ..request
        },
    )
    .update
    .unwrap();
    assert_eq!(delta.base, Some(first.serial));
    assert!(delta.same_object && delta.state.objects.is_empty());
    // Simulate a lost delta. The in-flight incremental sample must be discarded.
    let in_flight = until(|| port.sample_due());
    port.publish(in_flight, Inspection::default());
    let gap = Poll {
        since: Some(first.serial),
        ..Default::default()
    };
    assert!(poll(&mut stream, &gap).update.is_none());
    assert!(until(|| port.sample_due()).list);
}
