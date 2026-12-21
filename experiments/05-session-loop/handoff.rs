// An in-memory scheduling experiment, not production types or a storage format.
#![cfg(test)]
use std::{collections::VecDeque, time::Duration};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

type Turn = u32;
type Text = &'static str;
type Reply<T> = oneshot::Sender<T>;

enum Message {
    Submit(Text, Reply<Turn>),
    Steer(Turn, Text, Reply<bool>),
    FollowUp(Text, Reply<()>),
    Record(Turn, Text, Reply<usize>),
    EndStep(Turn, Reason, Reply<Next>),
    Saved(usize, Reply<()>),
}

enum Reason {
    Tools,
    Workflow,
    Answer,
}

#[derive(Debug, PartialEq)]
enum Next {
    // Copy a tiny history here so tests can inspect exactly what became readable.
    Continue(Vec<Text>),
    Closed,
}

#[derive(Debug, PartialEq)]
enum Event {
    Started(Turn),
    Finished(Turn),
}

#[derive(Clone)]
struct Session(mpsc::Sender<Message>);

impl Session {
    async fn request<T>(&self, make: impl FnOnce(Reply<T>) -> Message) -> T {
        let (reply, rx) = oneshot::channel();
        self.0.send(make(reply)).await.unwrap();
        rx.await.unwrap()
    }
}

fn start() -> (Session, mpsc::UnboundedReceiver<Event>) {
    start_with_store(None)
}

// The default store confirms immediately. A test can instead receive entries
// in order and confirm a contiguous prefix with a Saved message.
fn start_with_store(
    store: Option<mpsc::UnboundedSender<Text>>,
) -> (Session, mpsc::UnboundedReceiver<Event>) {
    let (send, mut inbox) = mpsc::channel(8);
    // No renderer in this fixture. Only start/finish events use this channel.
    let (events, output) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut active = None;
        let mut id = 0;
        let mut history = Vec::new();
        let mut steering = Vec::new();
        let mut follow_ups = VecDeque::new();
        let mut saved = 0;
        let mut closing = None;
        while let Some(msg) = inbox.recv().await {
            let before = history.len();
            match msg {
                Message::Submit(text, reply) => {
                    assert!(active.is_none());
                    id += 1;
                    active = Some(id);
                    history.push(text);
                    events.send(Event::Started(id)).unwrap();
                    reply.send(id).unwrap();
                }
                Message::Steer(turn, text, reply) => {
                    let accepted = active == Some(turn) && closing.is_none();
                    if accepted {
                        steering.push(text);
                    }
                    reply.send(accepted).unwrap();
                }
                Message::FollowUp(text, reply) => {
                    assert!(active.is_some());
                    follow_ups.push_back(text);
                    reply.send(()).unwrap();
                }
                Message::Saved(through, reply) => {
                    assert!((saved..=history.len()).contains(&through));
                    saved = through;
                    reply.send(()).unwrap();
                }
                Message::Record(turn, entry, reply) => {
                    assert!(closing.is_none());
                    assert_eq!(active, Some(turn));
                    history.push(entry);
                    reply.send(history.len()).unwrap();
                }
                Message::EndStep(turn, reason, reply) => {
                    assert!(closing.is_none());
                    assert_eq!(active, Some(turn));
                    if !steering.is_empty() || !matches!(reason, Reason::Answer) {
                        history.append(&mut steering);
                        reply.send(Next::Continue(history.clone())).unwrap();
                    } else {
                        closing = Some(reply);
                    }
                }
            }
            if saved == history.len()
                && let Some(reply) = closing.take()
            {
                let turn = active.take().unwrap();
                events.send(Event::Finished(turn)).unwrap();
                if let Some(input) = follow_ups.pop_front() {
                    id += 1;
                    active = Some(id);
                    history.push(input);
                    events.send(Event::Started(id)).unwrap();
                }
                reply.send(Next::Closed).unwrap();
            }
            if let Some(store) = &store {
                for &entry in &history[before..] {
                    store.send(entry).unwrap();
                }
            } else {
                saved = history.len();
            }
        }
    });
    (Session(send), output)
}

const LIMIT: Duration = Duration::from_secs(3);

#[tokio::test]
async fn held_batch_accepts_steering_before_any_render() {
    let (session, mut events) = start();
    let t = session.request(|r| Message::Submit("fix typos", r)).await;
    let worker = session.clone();
    let (begun, started) = oneshot::channel();
    let (release, held) = oneshot::channel();
    let task = tokio::spawn(async move {
        worker
            .request(|r| Message::Record(t, "request two edits", r))
            .await;
        begun.send(()).unwrap();
        held.await.unwrap();
        for result in ["README done", "CHANGELOG done"] {
            worker.request(|r| Message::Record(t, result, r)).await;
        }
        let next = worker
            .request(|r| Message::EndStep(t, Reason::Tools, r))
            .await;
        assert_eq!(
            next,
            Next::Continue(vec![
                "fix typos",
                "request two edits",
                "README done",
                "CHANGELOG done",
                "explain both"
            ])
        );
        let position = worker.request(|r| Message::Record(t, "explained", r)).await;
        assert_eq!(position, 6);
        worker
            .request(|r| Message::EndStep(t, Reason::Answer, r))
            .await
    });
    timeout(LIMIT, started).await.unwrap().unwrap();
    assert!(
        timeout(
            LIMIT,
            session.request(|r| Message::Steer(t, "explain both", r))
        )
        .await
        .unwrap()
    );
    release.send(()).unwrap();
    assert_eq!(timeout(LIMIT, task).await.unwrap().unwrap(), Next::Closed);
    assert_eq!(events.try_recv().unwrap(), Event::Started(t));
    assert_eq!(events.try_recv().unwrap(), Event::Finished(t));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn steer_before_completion_extends_only_the_original_turn() {
    let (session, mut events) = start();
    let t = session.request(|r| Message::Submit("read", r)).await;
    session.request(|r| Message::FollowUp("test", r)).await;
    session
        .request(|r| Message::Record(t, "read done", r))
        .await;
    assert!(session.request(|r| Message::Steer(t, "explain", r)).await);
    assert_eq!(
        session
            .request(|r| Message::EndStep(t, Reason::Answer, r))
            .await,
        Next::Continue(vec!["read", "read done", "explain"])
    );
    session
        .request(|r| Message::Record(t, "explained", r))
        .await;
    assert_eq!(
        session
            .request(|r| Message::EndStep(t, Reason::Answer, r))
            .await,
        Next::Closed
    );
    assert_eq!(events.try_recv().unwrap(), Event::Started(t));
    assert_eq!(events.try_recv().unwrap(), Event::Finished(t));
    assert_eq!(events.try_recv().unwrap(), Event::Started(t + 1));
    assert!(!session.request(|r| Message::Steer(t, "too late", r)).await);
    // A new step can inspect the second turn's history without the stale correction.
    assert_eq!(
        session
            .request(|r| Message::EndStep(t + 1, Reason::Workflow, r))
            .await,
        Next::Continue(vec!["read", "read done", "explain", "explained", "test"])
    );
}

#[tokio::test]
async fn workflow_and_steering_share_one_continuation() {
    let (session, mut events) = start();
    let t = session.request(|r| Message::Submit("edit", r)).await;
    assert!(session.request(|r| Message::Steer(t, "verify", r)).await);
    assert_eq!(
        session
            .request(|r| Message::EndStep(t, Reason::Workflow, r))
            .await,
        Next::Continue(vec!["edit", "verify"])
    );
    session.request(|r| Message::Record(t, "verified", r)).await;
    assert_eq!(
        session
            .request(|r| Message::EndStep(t, Reason::Answer, r))
            .await,
        Next::Closed
    );
    assert_eq!(events.try_recv().unwrap(), Event::Started(t));
    assert_eq!(events.try_recv().unwrap(), Event::Finished(t));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn one_prompt_three_steps_one_finish() {
    let (session, mut events) = start();
    let id = session.request(|r| Message::Submit("fix README", r)).await;
    let mut expected = vec!["fix README"];
    for (call, outcome) in [("read #1", "recieve"), ("edit #2", "written")] {
        for entry in [call, outcome] {
            expected.push(entry);
            let through = session.request(|r| Message::Record(id, entry, r)).await;
            assert_eq!(through, expected.len());
        }
        let reply = session
            .request(|r| Message::EndStep(id, Reason::Tools, r))
            .await;
        assert_eq!(reply, Next::Continue(expected.clone()));
    }
    assert_eq!(
        session.request(|r| Message::Record(id, "fixed", r)).await,
        6
    );
    assert_eq!(
        session
            .request(|r| Message::EndStep(id, Reason::Answer, r))
            .await,
        Next::Closed
    );
    assert_eq!(events.try_recv().unwrap(), Event::Started(id));
    assert_eq!(events.try_recv().unwrap(), Event::Finished(id));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn next_step_reads_before_save_but_completion_and_follow_up_wait() {
    timeout(LIMIT, async {
        let (store, mut writes) = mpsc::unbounded_channel();
        let (session, mut events) = start_with_store(Some(store));
        let t = session.request(|r| Message::Submit("fix README", r)).await;
        assert_eq!(events.recv().await, Some(Event::Started(t)));
        session.request(|r| Message::Record(t, "edit #1", r)).await;
        assert_eq!(writes.recv().await, Some("fix README"));
        assert_eq!(writes.recv().await, Some("edit #1"));
        session.request(|r| Message::Saved(2, r)).await;

        session.request(|r| Message::Record(t, "written", r)).await;
        assert_eq!(writes.recv().await, Some("written"));
        let next = session
            .request(|r| Message::EndStep(t, Reason::Tools, r))
            .await;
        assert_eq!(
            next,
            Next::Continue(vec!["fix README", "edit #1", "written"])
        );
        session.request(|r| Message::Record(t, "fixed", r)).await;
        assert_eq!(writes.recv().await, Some("fixed"));

        let (reply, mut closed) = oneshot::channel();
        session
            .0
            .send(Message::EndStep(t, Reason::Answer, reply))
            .await
            .unwrap();
        // The follow-up reply proves the session handled the preceding EndStep.
        session.request(|r| Message::FollowUp("run tests", r)).await;
        session.request(|r| Message::Saved(3, r)).await;
        assert_eq!(closed.try_recv(), Err(oneshot::error::TryRecvError::Empty));
        assert_eq!(events.try_recv(), Err(mpsc::error::TryRecvError::Empty));
        assert_eq!(writes.try_recv(), Err(mpsc::error::TryRecvError::Empty));

        session.request(|r| Message::Saved(4, r)).await;
        assert_eq!(closed.await.unwrap(), Next::Closed);
        assert_eq!(events.recv().await, Some(Event::Finished(t)));
        assert_eq!(events.recv().await, Some(Event::Started(t + 1)));
        assert_eq!(writes.recv().await, Some("run tests"));
    })
    .await
    .unwrap();
}
