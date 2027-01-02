//! A loopback port served by a handler on a thread per connection, for the
//! fixtures that stand in for a provider. Dropping the listener ends all of it.

use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

/// How long the accept loop rests when no connection is waiting.
const IDLE: Duration = Duration::from_millis(2);

/// Whether the listener is being dropped. A handler that waits for its client
/// checks it, so that the wait ends with the listener.
#[derive(Clone)]
pub struct Stop(Arc<AtomicBool>);

impl Stop {
    pub fn stopping(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// A connection being served. The listener keeps a copy of its socket, so it
/// can shut the connection down while the handler is blocked on it.
struct Connection {
    socket: TcpStream,
    worker: JoinHandle<()>,
}

/// Serves `handler` on a free loopback port. Dropping it closes the port,
/// shuts down every open connection and waits for their handlers to return.
pub struct Listener {
    addr: SocketAddr,
    stop: Stop,
    accept: Option<JoinHandle<Vec<Connection>>>,
}

impl Listener {
    pub fn start(handler: impl Fn(&mut TcpStream, &Stop) + Send + Sync + 'static) -> Listener {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        // Polled, so that ending the loop needs nothing from the network. A
        // connection made only to wake it can fail, as when ports run out, and
        // the drop would then wait forever.
        listener.set_nonblocking(true).expect("poll the listener");
        let stop = Stop(Arc::new(AtomicBool::new(false)));
        let accept = {
            let (handler, stop) = (Arc::new(handler), stop.clone());
            std::thread::spawn(move || accept(&listener, &handler, &stop))
        };
        Listener {
            addr,
            stop,
            accept: Some(accept),
        }
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.0.store(true, Ordering::SeqCst);
        let Some(accept) = self.accept.take() else {
            return;
        };
        let connections = accept.join().unwrap_or_default();
        for connection in &connections {
            let _ = connection.socket.shutdown(Shutdown::Both);
        }
        for connection in connections {
            let _ = connection.worker.join();
        }
    }
}

/// Serve until `stop` is set, and return the connections still open.
fn accept(
    listener: &TcpListener,
    handler: &Arc<impl Fn(&mut TcpStream, &Stop) + Send + Sync + 'static>,
    stop: &Stop,
) -> Vec<Connection> {
    let mut connections = Vec::new();
    while !stop.stopping() {
        let Ok((stream, _)) = listener.accept() else {
            std::thread::sleep(IDLE);
            continue;
        };
        // Some systems pass the listener's mode on to what it accepts.
        if stream.set_nonblocking(false).is_err() {
            continue;
        }
        let Ok(socket) = stream.try_clone() else {
            continue;
        };
        // A finished handler needs no join, so only the open ones are kept.
        connections.retain(|connection: &Connection| !connection.worker.is_finished());
        let (handler, stop) = (Arc::clone(handler), stop.clone());
        let worker = std::thread::spawn(move || {
            let mut stream = stream;
            handler(&mut stream, &stop);
            // Ends the connection even though the listener still holds a copy.
            let _ = stream.shutdown(Shutdown::Both);
        });
        connections.push(Connection { socket, worker });
    }
    connections
}
