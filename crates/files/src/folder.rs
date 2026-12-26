//! EDIT-102. Read-only directory inventories and byte-level comparison.

mod local;
mod sftp;

use jettyterm_compare_core::folder::{CHUNK, Entry, Kind, MAX_PATH_BYTES, SCAN_TIME, Scan};
use std::{sync::mpsc, time::Duration};
use tokio::sync::watch;

pub use jettyterm_compare_core::folder::{
    FolderComparison, FolderDifference, FolderDifferenceKind, FolderScanOptions, FolderSnapshot,
    compare_folders,
};
pub use local::scan_local_folder;
pub(crate) use sftp::RemoteJob;

#[derive(Clone, Debug)]
pub struct FolderScanCancel(watch::Sender<bool>);

impl FolderScanCancel {
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }
}

/// A single scan result. Receive on a worker thread. Dropping the job requests cancellation.
#[derive(Debug)]
pub struct FolderScanJob {
    result: mpsc::Receiver<Result<FolderSnapshot, String>>,
    cancel: FolderScanCancel,
}

impl FolderScanJob {
    pub fn recv_timeout(
        &self,
        timeout: Duration,
    ) -> Result<Result<FolderSnapshot, String>, mpsc::RecvTimeoutError> {
        self.result.recv_timeout(timeout)
    }

    pub fn cancel_handle(&self) -> FolderScanCancel {
        self.cancel.clone()
    }
}

impl Drop for FolderScanJob {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

type Reply = mpsc::Sender<Result<FolderSnapshot, String>>;

fn channel() -> (Reply, watch::Receiver<bool>, FolderScanJob) {
    let (reply, result) = mpsc::channel();
    let (cancel, signal) = watch::channel(false);
    (
        reply,
        signal,
        FolderScanJob {
            result,
            cancel: FolderScanCancel(cancel),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_scan_dropping_a_job_sets_its_cancel_signal() {
        let (_reply, cancelled, job) = channel();
        assert!(!*cancelled.borrow());
        drop(job);
        assert!(*cancelled.borrow());
    }
}
