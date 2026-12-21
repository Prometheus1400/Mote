use tokio::sync::watch;

/// An awaitable latch. Starts closed and opens once, remaining open.
///
/// [`Gate::wait`] panics if the opener is dropped before opening.
#[derive(Clone)]
pub struct Gate {
    rx: watch::Receiver<bool>,
}

/// Synchronous, cloneable handle that opens its paired [`Gate`].
#[derive(Clone)]
pub struct GateOpener {
    tx: watch::Sender<bool>,
}

/// Create a linked gate and opener. The gate stays closed until the opener opens it.
pub fn gate() -> (Gate, GateOpener) {
    let (tx, rx) = watch::channel(false);
    (Gate { rx }, GateOpener { tx })
}

impl Gate {
    pub async fn wait(&self) {
        let mut rx = self.rx.clone();
        loop {
            if *rx.borrow_and_update() {
                return;
            }
            if rx.changed().await.is_err() {
                panic!("gate opener dropped before opening");
            }
        }
    }

    pub fn is_open(&self) -> bool {
        *self.rx.borrow()
    }
}

impl GateOpener {
    pub fn open(&self) {
        let _ = self.tx.send(true);
    }
}
