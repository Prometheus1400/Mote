//! What a capturing terminal was told about the program, as short words.

use std::sync::Mutex;
use std::time::Duration;

use mote::clients::tui::{ProgramStatus, StatusReport};
use mote::contracts::WaitKind;

pub fn name(report: StatusReport) -> &'static str {
    match report {
        StatusReport::Clear => "clear",
        StatusReport::State(status) => match status {
            ProgramStatus::Idle => "idle",
            ProgramStatus::Working => "working",
            ProgramStatus::Blocked(WaitKind::Question) => "question",
            ProgramStatus::Blocked(WaitKind::Permission) => "permission",
            ProgramStatus::Blocked(WaitKind::Auth) => "auth",
            ProgramStatus::Blocked(WaitKind::Other) => "blocked",
            ProgramStatus::Done => "done",
            ProgramStatus::Error => "error",
        },
    }
}

/// Wait until the reports are `want`, in that order. One that does not belong
/// there fails at once.
pub async fn reported(reports: &Mutex<Vec<StatusReport>>, want: &[&str]) {
    let named = || -> Vec<&str> {
        let reports = reports.lock().unwrap();
        reports.iter().copied().map(name).collect()
    };
    for _ in 0..1000 {
        let got = named();
        assert!(want.starts_with(&got), "want {want:?}\n got {got:?}");
        if got.len() == want.len() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("want {want:?}\n got {:?}", named());
}
