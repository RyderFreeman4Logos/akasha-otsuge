use super::*;
use lance::deps::datafusion::arrow::compute::concat_batches;
use std::collections::BTreeMap;

/// Backfill state belongs to one serialized native writer and its pinned target.
pub(crate) enum SyncMode<'a> {
    Incremental(&'a (dyn Fn() -> Result<()> + Sync)),
    Bulk {
        native_ceiling: Option<u64>,
        check: &'a (dyn Fn() -> Result<()> + Sync),
    },
}

impl<'a> SyncMode<'a> {
    pub(crate) fn for_backlog(
        sequences: u64,
        fresh: bool,
        check: &'a (dyn Fn() -> Result<()> + Sync),
    ) -> Self {
        if sequences >= 2048 || (fresh && sequences >= 256) {
            Self::Bulk {
                native_ceiling: None,
                check,
            }
        } else {
            Self::Incremental(check)
        }
    }

    pub(crate) fn bulk(&self) -> bool {
        matches!(self, Self::Bulk { .. })
    }

    pub(super) fn check(&self) -> Result<()> {
        match self {
            Self::Incremental(check) | Self::Bulk { check, .. } => check(),
        }
    }

    pub(super) fn window(&self, before: u64, target: u64) -> (u64, CompletionLedger) {
        let limit = if self.bulk() {
            4 * COMPLETION_RANGE as u64
        } else {
            32
        };
        let end = target.min(before.saturating_add(limit));
        let range = self.bulk() || end - before == limit;
        (end, CompletionLedger::new(range))
    }

    pub(super) async fn prepare_batch(
        &mut self,
        batch: &mut NativeBatch,
        table: &Table,
        before: u64,
        first_revision: bool,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<()> {
        if let Self::Bulk {
            native_ceiling,
            check,
        } = self
            && batch.observed_ceiling.is_none()
        {
            // A failed window may have made only some of its native writes. Its next
            // attempt rescans the table unless we publish the whole completed prefix.
            let high = match native_ceiling.take() {
                Some(high) => high,
                // A window starting with a replacement can use keyed merges throughout.
                // Leave an unknown ceiling unknown so the next append still checks for replay.
                None if !first_revision => return Ok(()),
                None => {
                    // A killed writer can leave rows beyond the durable watermark.
                    let mut stream = table
                        .query()
                        .only_if(format!("revision > {before}"))
                        .select(Select::Columns(vec!["revision".into()]))
                        .execute()
                        .await
                        .map_err(index_error)?;
                    let mut high = 0;
                    while let Some(rows) = stream.try_next().await.map_err(index_error)? {
                        check()?;
                        authorize()?;
                        let revisions = rows
                            .column(0)
                            .as_any()
                            .downcast_ref::<UInt64Array>()
                            .ok_or_else(|| error("INDEX_CORRUPT"))?;
                        high = high.max(revisions.values().iter().copied().max().unwrap_or(0));
                    }
                    high
                }
            };
            batch.append_only = high <= before;
            batch.observed_ceiling = Some(high);
        }
        Ok(())
    }

    pub(super) fn published(&mut self, batch: &NativeBatch, through: u64) {
        // A window with no row changes need not inspect the revision ceiling.
        if let Self::Bulk { native_ceiling, .. } = self
            && let Some(high) = batch.observed_ceiling
        {
            *native_ceiling = Some(high.max(through));
        }
    }
}

/// Bounds Arrow buffers while coalescing repeated operations on the same native key.
pub(super) struct NativeBatch {
    rows: BTreeMap<String, Option<RecordBatch>>,
    bytes: usize,
    limit: usize,
    pub(super) append_only: bool,
    observed_ceiling: Option<u64>,
}

impl NativeBatch {
    pub(super) fn new(budget_mib: u32) -> Self {
        Self {
            rows: BTreeMap::new(),
            append_only: false,
            observed_ceiling: None,
            bytes: 0,
            limit: (budget_mib as usize * 1024 * 1024 / 32).clamp(128 * 1024, 4 * 1024 * 1024),
        }
    }

    pub(super) async fn push(
        &mut self,
        table: &Table,
        key: String,
        row: Option<RecordBatch>,
    ) -> Result<()> {
        self.bytes += row.as_ref().map_or(0, RecordBatch::get_array_memory_size);
        if let Some(Some(previous)) = self.rows.insert(key, row) {
            self.bytes -= previous.get_array_memory_size();
        }
        if self.bytes >= self.limit || self.rows.len() >= NATIVE_BATCH_ROWS {
            self.flush(table).await?;
        }
        Ok(())
    }

    pub(super) async fn flush(&mut self, table: &Table) -> Result<()> {
        let mut upserts = Vec::new();
        let mut removals = Vec::new();
        for (key, row) in std::mem::take(&mut self.rows) {
            match row {
                Some(row) => upserts.push(row),
                // Both callers generate keys with SHA-256, never raw user text.
                None => removals.push(format!("'{key}'")),
            }
        }
        let bytes = std::mem::take(&mut self.bytes);
        // Lance probes the key index once per input batch. Leave room for the copy.
        if !self.append_only && upserts.len() > 1 && bytes <= self.limit / 2 {
            upserts = vec![concat_batches(&upserts[0].schema(), &upserts).map_err(index_error)?];
        }
        if !removals.is_empty() {
            delete_matching(table, format!("key IN ({})", removals.join(","))).await?;
        }
        if let Some(first) = upserts.first() {
            let schema = first.schema();
            let data: Box<dyn arrow_array::RecordBatchReader + Send> = Box::new(
                RecordBatchIterator::new(upserts.into_iter().map(Ok), schema),
            );
            if self.append_only {
                table.add(data).execute().await.map_err(index_error)?;
                return Ok(());
            }
            let mut merge = table.merge_insert(&["key"]);
            merge
                .when_matched_update_all(None)
                .when_not_matched_insert_all();
            merge.execute(data).await.map_err(index_error)?;
        }
        Ok(())
    }
}

// Lance commits a new version even for zero matches. Stage the same native scan
// once so excluded revisions cannot invalidate an unchanged snapshot's rankings.
async fn delete_matching(table: &Table, predicate: String) -> Result<()> {
    use lance::dataset::{CommitBuilder, DeleteBuilder};

    if let Some(wrapper) = table.dataset() {
        wrapper.ensure_mutable().map_err(index_error)?;
        let mut dataset = wrapper.get().await.map_err(index_error)?;
        // A lazy handle may predate a different writer's append.
        if dataset.is_stale().await.map_err(index_error)? {
            wrapper.reload().await.map_err(index_error)?;
            dataset = wrapper.get().await.map_err(index_error)?;
        }
        let delete = DeleteBuilder::new(dataset.clone(), predicate.as_str());
        let staged = Box::pin(delete.execute_uncommitted())
            .await
            .map_err(index_error)?;
        if staged.num_deleted_rows == 0 {
            return Ok(());
        }
        let mut commit = CommitBuilder::new(dataset);
        if let Some(rows) = staged.affected_rows {
            commit = commit.with_affected_rows(rows);
        }
        match Box::pin(commit.execute(staged.transaction)).await {
            Ok(next) => {
                wrapper.update(next);
                return Ok(());
            }
            // Leave native conflict retries and non-local tables to LanceDB.
            Err(lance::Error::RetryableCommitConflict { .. }) => {}
            Err(err) => return Err(index_error(err)),
        }
    }
    table.delete(&predicate).await.map_err(index_error)?;
    Ok(())
}
