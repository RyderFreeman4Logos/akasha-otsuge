use std::sync::{Arc, Mutex};

use surrealkv::{Options, Transaction, Tree, TreeBuilder};
use tokio::sync::{mpsc, oneshot};

use super::{Result, SEQUENCE, StorageError, import_publish::Root, interrupted, sequence};

type CloseResult = std::result::Result<(), surrealkv::Error>;

pub(super) struct PinnedTree {
    tree: Arc<Tree>,
    pub(super) runtime: tokio::runtime::Handle,
    pub(super) root: Root,
    close: mpsc::Sender<oneshot::Sender<CloseResult>>,
    pending_wal: Mutex<interrupted::Intent>,
}

impl std::ops::Deref for PinnedTree {
    type Target = Tree;

    fn deref(&self) -> &Tree {
        &self.tree
    }
}

impl PinnedTree {
    pub(super) fn open(options: Options, root: &Root) -> Result<Arc<Self>> {
        let (initialized, ready) = std::sync::mpsc::sync_channel(1);
        let (close, mut requests) = mpsc::channel::<oneshot::Sender<CloseResult>>(1);
        let owner = root.clone();
        std::thread::Builder::new()
            .name("akasha-storage".into())
            .spawn(move || {
                // Native shutdown and its tasks must outlive the caller's runtime and cancellation.
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = initialized.send(Err(StorageError::from(error)));
                        return;
                    }
                };
                runtime.block_on(async {
                    let tree = match TreeBuilder::with_options(options).build() {
                        Ok(tree) => Arc::new(tree),
                        Err(error) => {
                            let _ = initialized.send(Err(StorageError::from(error)));
                            return;
                        }
                    };
                    let opened = (tree.clone(), tokio::runtime::Handle::current());
                    if initialized.send(Ok(opened)).is_ok() {
                        while let Some(reply) = requests.recv().await {
                            let _ = reply.send(tree.close().await);
                        }
                    }
                    let _ = tree.close().await;
                });
                // Dropping the runtime also drains any remaining native blocking work on errors.
                drop(runtime);
                drop(owner);
            })?;
        #[cfg(test)]
        super::crash_tests::native_open::checkpoint(&root.path());
        let (tree, runtime) = ready
            .recv()
            .map_err(|_| StorageError::new("STORAGE_OPEN_FAILED"))??;
        Ok(Arc::new(Self {
            tree,
            runtime,
            root: root.clone(),
            close,
            pending_wal: Mutex::default(),
        }))
    }

    pub(super) fn begin(&self) -> Result<Transaction> {
        Ok(self.begin_checked()?.0)
    }

    pub(super) fn begin_with_sequence(&self) -> Result<(Transaction, u64)> {
        let (tx, observed) = self.begin_checked()?;
        let visible = match observed {
            Some(seq) => seq,
            None => sequence(tx.get(SEQUENCE)?)?,
        };
        Ok((tx, visible))
    }

    fn begin_checked(&self) -> Result<(Transaction, Option<u64>)> {
        #[cfg(test)]
        let _ = super::crash_tests::TRANSACTION_BEGINS.try_with(|n| n.set(n.get() + 1));
        let tx = self.tree.begin()?;
        // A slow snapshot read must not hold up the writer or other readers.
        let pending = self.pending_wal.lock().unwrap().sequence;
        let Some(seq) = pending else {
            return Ok((tx, None));
        };
        #[cfg(test)]
        if let Some(pause) = super::crash_tests::BEFORE_WAL_SEQUENCE_READ.take() {
            pause();
        }
        // The native snapshot can publish before the commit future returns.
        let visible = sequence(tx.get(SEQUENCE)?)?;
        if visible >= seq {
            // Once this sequence is visible, any later writer must arm a higher one.
            let mut pending = self.pending_wal.lock().unwrap();
            if pending.sequence == Some(seq) {
                pending.clear()?;
            }
        }
        Ok((tx, Some(visible)))
    }

    pub(super) fn arm_commit(&self, seq: u64) -> Result<()> {
        // The writer lease excludes another arm. Readers can use the old
        // snapshot until the marker is installed and the commit starts.
        let mut intent = std::mem::take(&mut *self.pending_wal.lock().unwrap());
        let result = intent.arm(&self.root.path(), seq);
        // Keep the same private inode even after a short or failed write.
        *self.pending_wal.lock().unwrap() = intent;
        result.map_err(Into::into)
    }

    pub(super) fn can_cache_poll(&self) -> bool {
        self.pending_wal
            .try_lock()
            .is_ok_and(|pending| pending.sequence.is_none())
    }

    pub(super) fn ready_for_commit(&self) -> Result<()> {
        // The writer lease excludes a new commit until reconciliation finishes.
        if self.pending_wal.lock().unwrap().sequence.is_some() {
            let _ = self.begin()?;
            if self.pending_wal.lock().unwrap().sequence.is_some() {
                return Err(StorageError::new("COMMIT_RESULT_UNKNOWN"));
            }
        }
        Ok(())
    }

    pub(super) fn finish_commit(&self) -> Result<()> {
        self.pending_wal.lock().unwrap().clear()
    }

    pub(super) async fn close(&self) -> Result<()> {
        let (reply, result) = oneshot::channel();
        self.close
            .send(reply)
            .await
            .map_err(|_| StorageError::new("STORAGE_CLOSE_FAILED"))?;
        result
            .await
            .map_err(|_| StorageError::new("STORAGE_CLOSE_FAILED"))??;
        Ok(())
    }
}
