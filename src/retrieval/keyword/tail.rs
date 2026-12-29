use super::*;
use lance::dataset::scanner::Scanner;
use lance::deps::datafusion::physical_plan::{
    SendableRecordBatchStream, stream::RecordBatchStreamAdapter,
};
use lance_index::scalar::inverted::{
    FlatBm25SearchOptions, builder::ScoredDoc, flat_bm25_search_stream_with_options_and_scorer,
    tokenizer::document_tokenizer::LanceTokenizer,
};

pub(super) fn scan(
    dataset: &Dataset,
    fragments: Vec<Fragment>,
    scope: &str,
    column: &str,
) -> Result<Scanner> {
    let mut scan = dataset.scan();
    scan.with_fragments(fragments)
        .use_scalar_index(false)
        .with_row_id()
        .fragment_readahead(1)
        .batch_readahead(1)
        .batch_size(64)
        .batch_size_bytes(256 * 1024);
    scan.project(&[column]).map_err(index_error)?;
    scan.filter(&format!("scope = '{scope}'"))
        .map_err(index_error)?;
    Ok(scan)
}

async fn flat(
    batch: RecordBatch,
    query: &str,
    tokenizer: &dyn LanceTokenizer,
    base: Option<MemBM25Scorer>,
) -> Result<(SendableRecordBatchStream, MemBM25Scorer)> {
    let stream = RecordBatchStreamAdapter::new(batch.schema(), futures::stream::iter([Ok(batch)]));
    flat_bm25_search_stream_with_options_and_scorer(
        Box::pin(stream),
        "body".into(),
        query.to_owned(),
        tokenizer.box_clone(),
        base,
        FlatBm25SearchOptions {
            target_batch_size: 64,
            elapsed_compute: None,
            document_granularity: DocumentGranularity::Row,
            operator: Operator::Or,
            boost: 1.0,
            phrase_slop: None,
        },
    )
    .await
    .map_err(index_error)
}

async fn keep(
    mut rows: SendableRecordBatchStream,
    limit: usize,
    best: &mut Vec<ScoredDoc>,
) -> Result<()> {
    while let Some(batch) = rows.try_next().await.map_err(index_error)? {
        let ids = batch
            .column_by_name("_rowid")
            .and_then(|v| v.as_any().downcast_ref::<UInt64Array>())
            .ok_or_else(|| error("INDEX_CORRUPT"))?;
        let scores = batch
            .column_by_name("_score")
            .and_then(|v| v.as_any().downcast_ref::<arrow_array::Float32Array>())
            .ok_or_else(|| error("INDEX_CORRUPT"))?;
        if ids.null_count() != 0 || scores.null_count() != 0 {
            return Err(error("INDEX_CORRUPT"));
        }
        best.extend(
            ids.values()
                .iter()
                .zip(scores.values())
                .map(|(&id, &score)| ScoredDoc::new(id, score)),
        );
        best.sort_by_key(|doc| std::cmp::Reverse(doc.score));
        best.truncate(limit);
    }
    Ok(())
}

// The native row-level Match scores its indexed postings against indexed statistics.
// Its flat branch adds the scoped live tail to that same corpus before scoring tail rows.
// Lance's flat scorer retains its input. Give it one bounded scan batch at a time.
pub(super) async fn score(
    scan: &Scanner,
    query: &str,
    tokenizer: &dyn LanceTokenizer,
    base: MemBM25Scorer,
    limit: usize,
    best: &mut Vec<ScoredDoc>,
) -> Result<()> {
    let open = || {
        #[cfg(test)]
        let _ = crate::retrieval::tests::TAIL_SCANS.try_with(|n| n.set(n.get() + 1));
        scan.try_into_stream()
    };
    let mut batches = open().await.map_err(index_error)?;
    let Some(first) = batches.try_next().await.map_err(index_error)? else {
        return Ok(());
    };
    let (first_hits, mut total) = flat(first, query, tokenizer, Some(base.clone())).await?;
    let Some(second) = batches.try_next().await.map_err(index_error)? else {
        return keep(first_hits, limit, best).await;
    };
    drop(first_hits);
    let (_, updated) = flat(second, query, tokenizer, Some(total)).await?;
    total = updated;
    while let Some(batch) = batches.try_next().await.map_err(index_error)? {
        (_, total) = flat(batch, query, tokenizer, Some(total)).await?;
    }
    // Every matching row increments a query term's document frequency.
    if total.token_docs == base.token_docs {
        return Ok(());
    }
    let mut batches = open().await.map_err(index_error)?;
    while let Some(batch) = batches.try_next().await.map_err(index_error)? {
        // The native scorer adds its current batch to the supplied base. Exclude
        // this batch's contribution so every row is scored against exactly total.
        let (_, part) = flat(batch.clone(), query, tokenizer, None).await?;
        let mut others = total.clone();
        others.num_docs = others
            .num_docs
            .checked_sub(part.num_docs)
            .ok_or_else(|| error("INDEX_CORRUPT"))?;
        others.total_tokens = others
            .total_tokens
            .checked_sub(part.total_tokens)
            .ok_or_else(|| error("INDEX_CORRUPT"))?;
        for (token, n) in part.token_docs {
            let df = others
                .token_docs
                .get_mut(&token)
                .ok_or_else(|| error("INDEX_CORRUPT"))?;
            *df = df.checked_sub(n).ok_or_else(|| error("INDEX_CORRUPT"))?;
        }
        let (hits, _) = flat(batch, query, tokenizer, Some(others)).await?;
        keep(hits, limit, best).await?;
    }
    Ok(())
}
