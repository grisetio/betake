#![cfg(test)]

use betake_adapter_protocol::types::{
    AdapterError, Capabilities, Capability, EngineInfo, ErrorCode, Frame, JsonResponse, LoadState,
    PageData, PlainFailure, SkippedData, StreamEndReason, Tab,
};
use betake_adapter_protocol::{
    AdapterMessage, AdapterSession, AnyOutcome, BrokerMessage, BrokerSession, Bytes, Call,
    Completion, DeadlineMs, ElementTarget, EncodeError, Event, FromAdapter, FromBroker,
    MAX_FRAME_BYTES, MINORS, MonotonicMs, Operation, Received, Reply, Request, RequestId,
    SendError, StreamId, TabId, Violation, ops,
};

fn deadline() -> DeadlineMs {
    DeadlineMs::new(30_000).unwrap()
}

fn tab() -> TabId {
    TabId::new("tab-1")
}

fn adapter(capabilities: &[Capability]) -> AdapterSession {
    let engine = EngineInfo {
        name: "fake".into(),
        version: "0".into(),
    };
    AdapterSession::new(
        engine,
        Capabilities::new(capabilities.iter().copied()).unwrap(),
        MINORS.to_vec(),
    )
}

fn to_adapter(broker: &mut BrokerSession, adapter: &mut AdapterSession) {
    while let Some(encoded) = broker.poll_transmit() {
        encoded.chunks().for_each(|chunk| adapter.extend(chunk));
    }
    broker.transmitted();
}

fn to_broker(adapter: &mut AdapterSession, broker: &mut BrokerSession) -> Vec<FromAdapter> {
    while let Some(encoded) = adapter.poll_transmit() {
        encoded.chunks().for_each(|chunk| broker.extend(chunk));
    }
    std::iter::from_fn(|| broker.poll_message().unwrap()).collect()
}

fn received(adapter: &mut AdapterSession) -> Vec<FromBroker> {
    std::iter::from_fn(|| adapter.poll_message().unwrap()).collect()
}

fn connected(capabilities: &[Capability]) -> (BrokerSession, AdapterSession) {
    let mut broker = BrokerSession::new(MINORS.to_vec()).unwrap();
    let mut adapter = adapter(capabilities);
    to_adapter(&mut broker, &mut adapter);
    assert!(matches!(
        received(&mut adapter).as_slice(),
        [FromBroker::Welcomed(_)]
    ));
    assert!(matches!(
        to_broker(&mut adapter, &mut broker).as_slice(),
        [FromAdapter::Welcomed(_)]
    ));
    (broker, adapter)
}

fn completion(message: FromAdapter) -> Completion {
    let FromAdapter::Completed(completion) = message else {
        panic!("{message:?} is not a completion");
    };
    completion
}

#[test]
fn events_precede_the_result_they_belong_to_and_streams_cancels_and_sync_keep_order() {
    let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::FrameStream]);
    let navigate = broker
        .send(
            ops::Navigate {
                tab_id: tab(),
                url: "https://example.test/".into(),
                wait_until: LoadState::Domcontentloaded,
            },
            Some(deadline()),
        )
        .unwrap();
    let open = broker
        .send(ops::StreamFramesOpen { tab_id: tab() }, Some(deadline()))
        .unwrap();
    let settle = broker
        .send(
            ops::Settle {
                tab_id: tab(),
                include_frames: false,
                quiet_ms: 500,
                timeout_ms: 5_000,
            },
            Some(deadline()),
        )
        .unwrap();
    assert_eq!(broker.cancel(&settle), Ok(true));
    assert_eq!(broker.cancel(&settle), Ok(false));
    let sync = broker.send(ops::Sync {}, Some(deadline())).unwrap();
    to_adapter(&mut broker, &mut adapter);

    let jpeg = Bytes::from_static(b"\xff\xd8\xff\xe0frame");
    let stream = StreamId::from(open.id());
    for message in received(&mut adapter) {
        match message {
            FromBroker::Call(Received::Navigate(incoming)) => {
                adapter
                    .event(Event::TabNavigated {
                        tab_id: tab(),
                        url: incoming.call.url.clone(),
                    })
                    .unwrap();
                let tab = Tab {
                    tab_id: tab(),
                    url: incoming.call.url,
                    title: "Example".into(),
                };
                adapter.answer(incoming.responder, Ok(tab)).unwrap();
            }
            FromBroker::Call(Received::StreamFramesOpen(incoming)) => {
                let early = Event::StreamFrame {
                    stream,
                    frame: Frame {
                        jpeg: jpeg.clone(),
                        width: 1,
                        height: 1,
                    },
                };
                assert_eq!(adapter.event(early), Err(SendError::StreamNotOpen(stream)));
                adapter.answer(incoming.responder, Ok(())).unwrap();
            }
            FromBroker::Call(Received::Settle(incoming)) => {
                assert_eq!(incoming.responder.id(), settle.id());
            }
            FromBroker::Cancel(id) => {
                assert_eq!(id, settle.id());
                assert!(adapter.is_cancelled(id));
            }
            FromBroker::Call(Received::Sync(incoming)) => {
                adapter
                    .event(Event::StreamFrame {
                        stream,
                        frame: Frame {
                            jpeg: jpeg.clone(),
                            width: 1,
                            height: 1,
                        },
                    })
                    .unwrap();
                adapter.answer(incoming.responder, Ok(())).unwrap();
            }
            FromBroker::Welcomed(_)
            | FromBroker::Refused(_)
            | FromBroker::Violation(_)
            | FromBroker::Call(_) => panic!("unexpected {message:?}"),
        }
    }

    let mut arrived = to_broker(&mut adapter, &mut broker).into_iter();
    assert!(matches!(
        arrived.next(),
        Some(FromAdapter::Event(Event::TabNavigated { .. }))
    ));
    let navigated = navigate
        .claim(completion(arrived.next().unwrap()))
        .unwrap()
        .unwrap();
    assert_eq!(navigated.title, "Example");
    let opened = completion(arrived.next().unwrap());
    let opened = navigate.claim(opened).unwrap_err();
    assert_eq!(open.claim(opened), Ok(Ok(())));
    assert!(broker.is_stream_open(stream));
    match arrived.next() {
        Some(FromAdapter::Event(Event::StreamFrame { frame, .. })) => assert_eq!(frame.jpeg, jpeg),
        other => panic!("{other:?}"),
    }
    assert_eq!(sync.claim(completion(arrived.next().unwrap())), Ok(Ok(())));
    assert!(arrived.next().is_none());

    let lost = broker.connection_lost();
    assert_eq!(lost.requests, vec![(settle.id(), Operation::Settle)]);
    assert_eq!(lost.streams, vec![stream]);
}

#[test]
fn a_cancelled_stream_open_leaves_no_stream_behind() {
    let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::FrameStream]);
    let open = broker
        .send(ops::StreamFramesOpen { tab_id: tab() }, Some(deadline()))
        .unwrap();
    broker.cancel(&open).unwrap();
    to_adapter(&mut broker, &mut adapter);
    let mut messages = received(&mut adapter).into_iter();
    let Some(FromBroker::Call(Received::StreamFramesOpen(incoming))) = messages.next() else {
        panic!("no stream open");
    };
    assert!(matches!(messages.next(), Some(FromBroker::Cancel(_))));
    assert_eq!(
        adapter.answer(incoming.responder, Ok(())),
        Err(SendError::CancelledStreamOpen(open.id()))
    );
    let [answer] = to_broker(&mut adapter, &mut broker).try_into().unwrap();
    assert_eq!(
        open.claim(completion(answer)),
        Ok(Err(AdapterError::Cancelled))
    );
    assert!(!broker.is_stream_open(StreamId::from(open.id())));
}

fn frame(stream: StreamId) -> Event {
    Event::StreamFrame {
        stream,
        frame: Frame {
            jpeg: Bytes::from_static(b"\xff\xd8\xff\xe0frame"),
            width: 1,
            height: 1,
        },
    }
}

#[test]
fn a_stream_open_that_succeeds_across_its_cancel_is_cancelled_and_closed_by_the_broker() {
    let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::FrameStream]);
    let framing = broker
        .send(ops::StreamFramesOpen { tab_id: tab() }, Some(deadline()))
        .unwrap();
    let ending = broker
        .send(ops::StreamFramesOpen { tab_id: tab() }, Some(deadline()))
        .unwrap();
    let (framed, ended) = (StreamId::from(framing.id()), StreamId::from(ending.id()));
    to_adapter(&mut broker, &mut adapter);
    for message in received(&mut adapter) {
        let FromBroker::Call(Received::StreamFramesOpen(incoming)) = message else {
            panic!("unexpected {message:?}");
        };
        adapter.answer(incoming.responder, Ok(())).unwrap();
    }
    assert_eq!(broker.cancel(&framing), Ok(true));
    assert_eq!(broker.cancel(&ending), Ok(true));
    adapter.event(frame(framed)).unwrap();
    adapter
        .event(Event::StreamEnded {
            stream: ended,
            reason: StreamEndReason::TabClosed,
        })
        .unwrap();

    let [first, second] = to_broker(&mut adapter, &mut broker).try_into().unwrap();
    assert_eq!(
        framing.claim(completion(first)),
        Ok(Err(AdapterError::Cancelled))
    );
    assert_eq!(
        ending.claim(completion(second)),
        Ok(Err(AdapterError::Cancelled))
    );
    assert!(!broker.is_stream_open(framed) && !broker.is_stream_open(ended));

    to_adapter(&mut broker, &mut adapter);
    let closes: Vec<_> = received(&mut adapter)
        .into_iter()
        .map(|message| {
            let FromBroker::Call(Received::StreamClose(incoming)) = message else {
                panic!("unexpected {message:?}");
            };
            incoming
        })
        .collect();
    assert_eq!(
        closes
            .iter()
            .map(|close| close.call.stream)
            .collect::<Vec<_>>(),
        vec![framed, ended]
    );
    adapter.event(frame(framed)).unwrap();
    for close in closes {
        adapter.answer(close.responder, Ok(())).unwrap();
    }
    assert!(to_broker(&mut adapter, &mut broker).is_empty());
    assert!(!adapter.is_stream_open(framed));

    broker.extend(&frame(framed).encode().unwrap().to_vec());
    assert_eq!(
        broker
            .poll_message()
            .map_err(|violation| violation.reason()),
        Err("invalid_message")
    );
    let lost = broker.connection_lost();
    assert!(lost.requests.is_empty() && lost.streams.is_empty());
}

#[derive(Debug, Clone, Copy)]
enum Consumed {
    Claimed,
    TakenAsOutcome,
}

fn cancelled_across_its_open(
    broker: &mut BrokerSession,
    adapter: &mut AdapterSession,
    consumed: Consumed,
) -> (StreamId, ops::Incoming<ops::StreamClose>) {
    cancelled_across_an_open_within(broker, adapter, consumed, Some(deadline()))
}

fn cancelled_across_an_open_within(
    broker: &mut BrokerSession,
    adapter: &mut AdapterSession,
    consumed: Consumed,
    within: Option<DeadlineMs>,
) -> (StreamId, ops::Incoming<ops::StreamClose>) {
    let open = broker
        .send(ops::StreamFramesOpen { tab_id: tab() }, within)
        .unwrap();
    to_adapter(broker, adapter);
    let Ok([FromBroker::Call(Received::StreamFramesOpen(incoming))]) =
        <[_; 1]>::try_from(received(adapter))
    else {
        panic!("no stream open");
    };
    adapter.answer(incoming.responder, Ok(())).unwrap();
    assert_eq!(broker.cancel(&open), Ok(true));
    let [answer] = to_broker(adapter, broker).try_into().unwrap();
    let answer = completion(answer);
    match consumed {
        Consumed::Claimed => assert_eq!(open.claim(answer), Ok(Err(AdapterError::Cancelled))),
        Consumed::TakenAsOutcome => assert_eq!(
            answer.into_outcome(),
            Operation::StreamFramesOpen.failed(AdapterError::Cancelled)
        ),
    }
    to_adapter(broker, adapter);
    let Ok([FromBroker::Call(Received::StreamClose(close))]) =
        <[_; 1]>::try_from(received(adapter))
    else {
        panic!("no stream close");
    };
    (StreamId::from(open.id()), close)
}

fn at(deadline: DeadlineMs, from: MonotonicMs) -> MonotonicMs {
    MonotonicMs(from.0 + deadline.get())
}

fn unanswered(close: &ops::Incoming<ops::StreamClose>) -> Violation {
    Violation::Unanswered {
        request: close.responder.id(),
        operation: Operation::StreamClose,
    }
}

#[test]
fn a_cleanup_expires_through_the_session_however_its_open_was_consumed() {
    for consumed in [Consumed::Claimed, Consumed::TakenAsOutcome] {
        let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::FrameStream]);
        let (_, close) = cancelled_across_its_open(&mut broker, &mut adapter, consumed);
        let started = MonotonicMs(1_000);
        let due = at(deadline(), started);
        assert_eq!(broker.poll_deadline(started), Some(due), "{consumed:?}");
        assert_eq!(
            broker.expire_due(due),
            Err(unanswered(&close)),
            "{consumed:?}"
        );
    }
}

#[test]
fn a_cleanup_after_an_open_without_a_deadline_is_sent_without_one_and_still_expires() {
    let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::FrameStream]);
    let (_, close) =
        cancelled_across_an_open_within(&mut broker, &mut adapter, Consumed::Claimed, None);
    assert_eq!(close.responder.deadline(), None);
    let started = MonotonicMs(1_000);
    let due = at(DeadlineMs::UNDATED_CLEANUP, started);
    assert_eq!(broker.poll_deadline(started), Some(due));
    assert_eq!(broker.expire_due(due), Err(unanswered(&close)));
}

#[test]
fn a_cleanup_the_adapter_leaves_unanswered_closes_the_connection_at_its_deadline_and_not_before() {
    let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::FrameStream]);
    let (stream, close) = cancelled_across_its_open(&mut broker, &mut adapter, Consumed::Claimed);
    assert_eq!(close.responder.deadline(), Some(deadline()));
    assert_eq!(close.call.stream, stream);
    let started = MonotonicMs(1_000);
    let due = at(deadline(), started);
    assert_eq!(broker.poll_deadline(started), Some(due));
    adapter.event(frame(stream)).unwrap();
    assert!(to_broker(&mut adapter, &mut broker).is_empty());

    assert_eq!(broker.expire_due(MonotonicMs(due.0 - 1)), Ok(()));
    assert!(broker.poll_transmit().is_none());
    assert_eq!(broker.poll_deadline(MonotonicMs(due.0 - 1)), Some(due));
    assert!(broker.send(ops::Sync {}, Some(deadline())).is_ok());
    to_adapter(&mut broker, &mut adapter);
    let Ok([FromBroker::Call(Received::Sync(_))]) = <[_; 1]>::try_from(received(&mut adapter))
    else {
        panic!("no sync");
    };

    assert_eq!(broker.expire_due(due), Err(unanswered(&close)));
    assert_eq!(
        broker
            .poll_message()
            .map_err(|violation| violation.reason()),
        Err("unanswered_request")
    );
    to_adapter(&mut broker, &mut adapter);
    let Ok([FromBroker::Violation(notice)]) = <[_; 1]>::try_from(received(&mut adapter)) else {
        panic!("no violation");
    };
    assert_eq!(notice.reason, "unanswered_request");
    assert_eq!(
        broker
            .send(ops::Sync {}, Some(deadline()))
            .map(|ticket| ticket.id()),
        Err(SendError::Closed)
    );
    assert_eq!(broker.expire_due(due), Ok(()));
    assert_eq!(broker.poll_deadline(due), None);
    let lost = broker.connection_lost();
    assert_eq!(lost.requests.len(), 1);
    assert!(lost.streams.is_empty());
    assert_eq!(broker.pending_requests(), 0);
}

#[test]
fn a_cleanup_deadline_counts_from_the_first_time_the_session_is_given_after_the_close() {
    let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::FrameStream]);
    let (_, close) = cancelled_across_its_open(&mut broker, &mut adapter, Consumed::Claimed);
    let late = MonotonicMs(1_000_000);
    assert_eq!(broker.expire_due(late), Ok(()));
    assert_eq!(
        broker.poll_deadline(MonotonicMs(2_000_000)),
        Some(at(deadline(), late))
    );
    assert_eq!(
        broker.expire_due(at(deadline(), late)),
        Err(unanswered(&close))
    );
}

#[test]
fn a_cleanup_does_not_arm_while_its_close_stays_in_the_outbox() {
    let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::FrameStream]);
    let open = broker
        .send(ops::StreamFramesOpen { tab_id: tab() }, Some(deadline()))
        .unwrap();
    to_adapter(&mut broker, &mut adapter);
    let Ok([FromBroker::Call(Received::StreamFramesOpen(incoming))]) =
        <[_; 1]>::try_from(received(&mut adapter))
    else {
        panic!("no stream open");
    };
    adapter.answer(incoming.responder, Ok(())).unwrap();
    assert_eq!(broker.cancel(&open), Ok(true));
    let [answer] = to_broker(&mut adapter, &mut broker).try_into().unwrap();
    assert_eq!(
        open.claim(completion(answer)),
        Ok(Err(AdapterError::Cancelled))
    );

    let stalled = MonotonicMs(1_000);
    let past_budget = at(deadline(), stalled);
    assert_eq!(broker.poll_deadline(stalled), None);
    assert_eq!(broker.expire_due(past_budget), Ok(()));
    assert_eq!(broker.poll_deadline(past_budget), None);

    to_adapter(&mut broker, &mut adapter);
    let Ok([FromBroker::Call(Received::StreamClose(close))]) =
        <[_; 1]>::try_from(received(&mut adapter))
    else {
        panic!("no stream close");
    };
    let sent = MonotonicMs(past_budget.0 + 500);
    let due = at(deadline(), sent);
    assert_eq!(broker.poll_deadline(sent), Some(due));
    assert_eq!(broker.expire_due(MonotonicMs(due.0 - 1)), Ok(()));
    assert_eq!(broker.expire_due(due), Err(unanswered(&close)));
}

#[test]
fn a_cleanup_does_not_arm_while_its_close_is_taken_but_not_yet_transmitted() {
    let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::FrameStream]);
    let open = broker
        .send(ops::StreamFramesOpen { tab_id: tab() }, Some(deadline()))
        .unwrap();
    to_adapter(&mut broker, &mut adapter);
    let Ok([FromBroker::Call(Received::StreamFramesOpen(incoming))]) =
        <[_; 1]>::try_from(received(&mut adapter))
    else {
        panic!("no stream open");
    };
    adapter.answer(incoming.responder, Ok(())).unwrap();
    assert_eq!(broker.cancel(&open), Ok(true));
    to_adapter(&mut broker, &mut adapter);
    let [answer] = to_broker(&mut adapter, &mut broker).try_into().unwrap();
    assert_eq!(
        open.claim(completion(answer)),
        Ok(Err(AdapterError::Cancelled))
    );

    let close = broker.poll_transmit().unwrap();
    let writing = MonotonicMs(1_000);
    let past_budget = at(deadline(), writing);
    assert_eq!(broker.poll_deadline(writing), None);
    assert_eq!(broker.expire_due(past_budget), Ok(()));
    assert_eq!(broker.poll_deadline(past_budget), None);

    close.chunks().for_each(|chunk| adapter.extend(chunk));
    broker.transmitted();
    let Ok([FromBroker::Call(Received::StreamClose(close))]) =
        <[_; 1]>::try_from(received(&mut adapter))
    else {
        panic!("no stream close");
    };
    let written = MonotonicMs(past_budget.0 + 500);
    let due = at(deadline(), written);
    assert_eq!(broker.poll_deadline(written), Some(due));
    assert_eq!(broker.expire_due(MonotonicMs(due.0 - 1)), Ok(()));
    assert_eq!(broker.expire_due(due), Err(unanswered(&close)));
}

#[derive(Debug, Clone, Copy)]
enum Progress {
    InOutbox,
    Taken,
    Transmitted,
}

#[test]
fn an_answer_or_input_visible_is_a_violation_until_its_request_is_transmitted() {
    let click = || ops::Click {
        tab_id: tab(),
        target: ElementTarget::new("e1").unwrap(),
        point: None,
    };
    for progress in [Progress::InOutbox, Progress::Taken, Progress::Transmitted] {
        for visible in [false, true] {
            let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::Input]);
            let earlier = broker.send(click(), Some(deadline())).unwrap();
            to_adapter(&mut broker, &mut adapter);
            let clicking = broker.send(click(), Some(deadline())).unwrap();
            match progress {
                Progress::InOutbox => {}
                Progress::Taken => {
                    assert!(broker.poll_transmit().is_some());
                }
                Progress::Transmitted => to_adapter(&mut broker, &mut adapter),
            }
            let reply = |id| {
                Reply {
                    id,
                    outcome: AnyOutcome::Click(Ok(())),
                }
                .encode()
                .unwrap()
                .to_vec()
            };
            let sent = if visible {
                Event::InputVisible {
                    request_id: clicking.id(),
                }
                .encode()
                .unwrap()
                .to_vec()
            } else {
                reply(clicking.id())
            };

            broker.extend(&reply(earlier.id()));
            broker.extend(&sent);

            let first = completion(broker.poll_message().unwrap().unwrap());
            assert_eq!(earlier.claim(first), Ok(Ok(())));
            let second = broker.poll_message();
            match progress {
                Progress::InOutbox | Progress::Taken => {
                    assert_eq!(
                        second.map_err(|violation| violation.reason()),
                        Err("invalid_message"),
                        "{progress:?}, visible {visible}"
                    );
                    let lost = broker.connection_lost();
                    assert_eq!(lost.requests, [(clicking.id(), Operation::Click)]);
                }
                Progress::Transmitted => assert!(
                    matches!(
                        second,
                        Ok(Some(FromAdapter::Completed(_) | FromAdapter::Event(_)))
                    ),
                    "visible {visible}: {second:?}"
                ),
            }
        }
    }
}

#[test]
fn a_stream_open_whose_success_no_caller_claims_is_closed_by_the_broker() {
    let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::FrameStream]);
    let open = broker
        .send(ops::StreamFramesOpen { tab_id: tab() }, Some(deadline()))
        .unwrap();
    broker.send(ops::Sync {}, Some(deadline())).unwrap();
    to_adapter(&mut broker, &mut adapter);
    let Ok(
        [
            FromBroker::Call(Received::StreamFramesOpen(incoming)),
            FromBroker::Call(Received::Sync(sync)),
        ],
    ) = <[_; 2]>::try_from(received(&mut adapter))
    else {
        panic!("no stream open and sync");
    };
    adapter.answer(incoming.responder, Ok(())).unwrap();
    adapter
        .answer(sync.responder, Err(AdapterError::Cancelled))
        .unwrap();
    let [opened, failed] = to_broker(&mut adapter, &mut broker).try_into().unwrap();
    let stream = StreamId::from(open.id());
    assert!(broker.is_stream_open(stream));
    assert_eq!(broker.discard(completion(failed)), Ok(false));

    assert_eq!(broker.discard(completion(opened)), Ok(true));
    assert!(!broker.is_stream_open(stream));
    to_adapter(&mut broker, &mut adapter);
    let Ok([FromBroker::Call(Received::StreamClose(close))]) =
        <[_; 1]>::try_from(received(&mut adapter))
    else {
        panic!("no stream close");
    };
    assert_eq!(
        (close.call.stream, close.responder.deadline()),
        (stream, Some(deadline()))
    );
    adapter.event(frame(stream)).unwrap();
    adapter.answer(close.responder, Ok(())).unwrap();
    assert!(to_broker(&mut adapter, &mut broker).is_empty());
    assert_eq!(broker.pending_requests(), 0);
    assert!(broker.connection_lost().streams.is_empty());
}

#[test]
fn an_answered_or_error_answered_cleanup_leaves_no_deadline() {
    let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::FrameStream]);
    let (_, answered) = cancelled_across_its_open(&mut broker, &mut adapter, Consumed::Claimed);
    let (_, refused) =
        cancelled_across_its_open(&mut broker, &mut adapter, Consumed::TakenAsOutcome);
    let started = MonotonicMs(1_000);
    assert_eq!(broker.poll_deadline(started), Some(at(deadline(), started)));
    adapter.answer(answered.responder, Ok(())).unwrap();
    adapter
        .answer(
            refused.responder,
            Err(AdapterError::Failed(PlainFailure {
                code: ErrorCode::UnsupportedOperation,
                detail: "the stream is already closed".into(),
            })),
        )
        .unwrap();
    assert!(to_broker(&mut adapter, &mut broker).is_empty());

    assert_eq!(broker.poll_deadline(started), None);
    assert_eq!(broker.expire_due(MonotonicMs(i64::MAX)), Ok(()));
    assert_eq!(broker.pending_requests(), 0);
    assert!(broker.send(ops::Sync {}, Some(deadline())).is_ok());
}

#[test]
fn cancelled_stream_opens_hold_only_their_cleanups_in_flight() {
    let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::FrameStream]);
    let rounds = 200;
    let mut withheld = Vec::new();
    for round in 0..rounds {
        let (stream, close) =
            cancelled_across_its_open(&mut broker, &mut adapter, Consumed::Claimed);
        let now = MonotonicMs(round);
        broker.poll_deadline(now);
        if round % 2 == 0 {
            adapter.answer(close.responder, Ok(())).unwrap();
            assert!(to_broker(&mut adapter, &mut broker).is_empty());
        } else {
            adapter.event(frame(stream)).unwrap();
            assert!(to_broker(&mut adapter, &mut broker).is_empty());
            withheld.push((stream, now, close));
        }
        assert_eq!(broker.pending_requests(), withheld.len());
    }
    let now = MonotonicMs(rounds);
    assert_eq!(
        broker.poll_deadline(now),
        Some(at(deadline(), withheld[0].1))
    );
    assert_eq!(broker.poll_message(), Ok(None));

    let (stream, _, close) = withheld.remove(0);
    adapter
        .event(Event::StreamEnded {
            stream,
            reason: StreamEndReason::TabClosed,
        })
        .unwrap();
    assert!(to_broker(&mut adapter, &mut broker).is_empty());
    assert_eq!(broker.pending_requests(), withheld.len() + 1);
    adapter.answer(close.responder, Ok(())).unwrap();
    assert!(to_broker(&mut adapter, &mut broker).is_empty());
    assert_eq!(broker.pending_requests(), withheld.len());

    let (_, issued, oldest) = &withheld[0];
    let due = at(deadline(), *issued);
    assert_eq!(broker.poll_deadline(now), Some(due));
    assert_eq!(broker.expire_due(MonotonicMs(due.0 - 1)), Ok(()));
    assert_eq!(
        broker.expire_due(MonotonicMs(i64::MAX)),
        Err(unanswered(oldest))
    );
    broker.connection_lost();
    assert_eq!(broker.pending_requests(), 0);
}

#[test]
fn a_result_whose_attachments_pass_the_message_limit_is_answered_as_too_large() {
    let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::PageData]);
    let ticket = broker
        .send(
            ops::PageData {
                tab_id: tab(),
                quiet_ms: 150,
                hold_ms: 10_000,
                timeout_ms: 10_000,
            },
            Some(deadline()),
        )
        .unwrap();
    to_adapter(&mut broker, &mut adapter);
    let Ok([FromBroker::Call(Received::PageData(incoming))]) =
        <[_; 1]>::try_from(received(&mut adapter))
    else {
        panic!("no page data request");
    };
    let content = Bytes::from(vec![b'0'; MAX_FRAME_BYTES]);
    let page = PageData {
        responses: (0..4)
            .map(|sequence| JsonResponse {
                sequence,
                url: "https://example.test/data.json".into(),
                size: i64::try_from(MAX_FRAME_BYTES).unwrap(),
                content: content.clone(),
            })
            .collect(),
        embedded: Vec::new(),
        loading: 0,
        meta: Vec::new(),
        skipped: SkippedData::default(),
    };
    assert_eq!(
        adapter
            .answer(incoming.responder, Ok(page))
            .map_err(|error| error.reason()),
        Err("output_too_large")
    );
    let [answer] = to_broker(&mut adapter, &mut broker).try_into().unwrap();
    assert!(matches!(
        ticket.claim(completion(answer)),
        Ok(Err(AdapterError::Failed(PlainFailure {
            code: ErrorCode::OutputTooLarge,
            ..
        })))
    ));
}

fn navigate(url_bytes: usize) -> ops::Navigate {
    ops::Navigate {
        tab_id: tab(),
        url: "x".repeat(url_bytes),
        wait_until: LoadState::Domcontentloaded,
    }
}

fn request_bytes(id: i64, call: impl Call) -> usize {
    Request {
        id: RequestId::new(id).unwrap(),
        deadline: Some(deadline()),
        call: call.into_any(),
    }
    .encode()
    .unwrap()
    .len()
}

#[test]
fn a_send_within_a_queue_limit_counts_the_new_frame_and_a_refusal_leaves_the_session_unchanged() {
    let (mut broker, mut adapter) = connected(&[Capability::Core]);
    let first = request_bytes(1, navigate(100));
    let limit = first + request_bytes(2, navigate(200));

    broker
        .send_within(navigate(100), Some(deadline()), limit)
        .unwrap();
    let over_by_one = broker
        .send_within(navigate(201), Some(deadline()), limit)
        .err();
    let filling = broker
        .send_within(navigate(200), Some(deadline()), limit)
        .unwrap();
    let queued = broker.queued_bytes();
    let full = broker
        .send_within(ops::Sync {}, Some(deadline()), limit)
        .err();
    to_adapter(&mut broker, &mut adapter);
    let alone_too_large = broker
        .send_within(navigate(limit), Some(deadline()), limit)
        .err();

    assert_eq!(
        over_by_one,
        Some(SendError::QueueFull {
            queued: first,
            limit
        })
    );
    assert_eq!((filling.id(), queued), (RequestId::new(2).unwrap(), limit));
    assert_eq!(full, Some(SendError::QueueFull { queued, limit }));
    assert_eq!(
        alone_too_large,
        Some(SendError::Encode(EncodeError::MessageTooLarge {
            bytes: request_bytes(3, navigate(limit)),
            limit
        }))
    );
    assert_eq!((broker.pending_requests(), broker.queued_bytes()), (2, 0));
    assert_eq!(received(&mut adapter).len(), 2);
}

#[test]
fn a_responder_or_ticket_from_another_session_leaves_the_pending_request_in_place() {
    let (mut broker, mut adapter) = connected(&[Capability::Core]);
    let (mut other_broker, mut other_adapter) = connected(&[Capability::Core]);
    let sync = broker.send(ops::Sync {}, Some(deadline())).unwrap();
    let other_sync = other_broker.send(ops::Sync {}, Some(deadline())).unwrap();
    assert_eq!(sync.id(), other_sync.id());
    to_adapter(&mut broker, &mut adapter);
    to_adapter(&mut other_broker, &mut other_adapter);
    let Ok([FromBroker::Call(Received::Sync(incoming))]) =
        <[_; 1]>::try_from(received(&mut adapter))
    else {
        panic!("no sync");
    };
    let Ok([FromBroker::Call(Received::Sync(other_incoming))]) =
        <[_; 1]>::try_from(received(&mut other_adapter))
    else {
        panic!("no sync");
    };

    assert_eq!(
        other_adapter.answer(incoming.responder, Ok(())),
        Err(SendError::ForeignSession(sync.id()))
    );
    assert!(other_adapter.poll_transmit().is_none());
    assert_eq!(
        other_broker.cancel(&sync),
        Err(SendError::ForeignSession(sync.id()))
    );
    assert!(other_broker.poll_transmit().is_none());

    other_adapter
        .answer(other_incoming.responder, Ok(()))
        .unwrap();
    let [answer] = to_broker(&mut other_adapter, &mut other_broker)
        .try_into()
        .unwrap();
    let answer = sync.claim(completion(answer)).unwrap_err();
    assert_eq!(other_sync.claim(answer), Ok(Ok(())));
}

#[test]
fn each_side_refuses_what_the_peer_may_not_send() {
    let (mut broker, mut adapter) = connected(&[Capability::Core, Capability::FrameStream]);
    assert_eq!(
        broker
            .send(ops::GetUrl { tab_id: tab() }, Some(deadline()))
            .map(|ticket| ticket.id()),
        Ok(RequestId::MIN)
    );
    assert!(matches!(
        broker.send(
            ops::Capture {
                tab_id: tab(),
                target: None
            },
            Some(deadline())
        ),
        Err(SendError::Unsupported(_))
    ));
    to_adapter(&mut broker, &mut adapter);
    assert!(matches!(
        received(&mut adapter).as_slice(),
        [FromBroker::Call(Received::GetUrl(_))]
    ));

    let undeclared = Request {
        id: RequestId::new(2).unwrap(),
        deadline: Some(deadline()),
        call: ops::AnyCall::Capture(ops::Capture {
            tab_id: tab(),
            target: None,
        }),
    };
    adapter.extend(&undeclared.encode().unwrap().to_vec());
    assert!(received(&mut adapter).is_empty());
    let refusal = adapter.poll_transmit().unwrap().to_vec();
    let unsupported = AdapterError::Failed(PlainFailure {
        code: ErrorCode::UnsupportedOperation,
        detail: "this adapter does not support capture".into(),
    });
    let expected = AdapterMessage::Reply(Reply {
        id: RequestId::new(2).unwrap(),
        outcome: Operation::Capture.failed(unsupported),
    });
    assert_eq!(refusal, expected.encode().unwrap().to_vec());

    adapter.extend(
        &BrokerMessage::Request(undeclared)
            .encode()
            .unwrap()
            .to_vec(),
    );
    let violation = adapter.poll_message().unwrap_err();
    assert_eq!(violation.reason(), "invalid_message");
    assert!(adapter.poll_transmit().is_some());

    let frame = Event::StreamFrame {
        stream: StreamId::from(RequestId::MIN),
        frame: Frame {
            jpeg: Bytes::new(),
            width: 0,
            height: 0,
        },
    };
    broker.extend(&frame.encode().unwrap().to_vec());
    assert_eq!(
        broker
            .poll_message()
            .map_err(|violation| violation.reason()),
        Err("invalid_message")
    );
    assert_eq!(
        broker.send(ops::Sync {}, Some(deadline())).map(|_| ()),
        Err(SendError::Closed)
    );
}
