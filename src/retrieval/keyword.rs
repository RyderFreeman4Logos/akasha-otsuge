use super::*;
mod tail;
use lance::{
    Dataset,
    cache::LanceCache,
    dataset::index::LanceIndexStoreExt,
    index::{DatasetIndexExt, prefilter::DatasetPreFilter, scalar::open_scalar_index},
    table::format::{Fragment, IndexMetadata},
};
use lance_index::{
    metrics::NoOpMetricsCollector,
    prefilter::{FilterLoader, PreFilter},
    scalar::{
        SargableQuery, SearchResult,
        inverted::{
            DocumentGranularity, InvertedIndex, MemBM25Scorer,
            query::{FtsSearchParams, Operator, try_collect_query_tokens},
        },
        lance_format::LanceIndexStore,
    },
};
use lance_select::{RowAddrMask, RowAddrTreeMap, RowSetOps};

struct ScopeRows(RowAddrMask);

#[async_trait::async_trait]
impl FilterLoader for ScopeRows {
    async fn load(self: Box<Self>) -> lance::Result<RowAddrMask> {
        Ok(self.0)
    }
}

// The normal native scanner reconciles ambiguous, historic and overlay-backed indices.
// Return the live fragments that these known, disjoint segments do not index.
fn uncovered(dataset: &Dataset, column: &str, segments: &[IndexMetadata]) -> Option<Vec<Fragment>> {
    let first = segments.first()?;
    let details = first.index_details.as_ref()?;
    let field = dataset.schema().field_id(column).ok()?;
    let known = if column == "body" {
        details
            .to_msg::<lance_index::pbold::InvertedIndexDetails>()
            .is_ok_and(|d| {
                d.document_granularity
                    == lance_index::pbold::inverted_index_details::DocumentGranularity::Row as i32
            })
    } else {
        details
            .to_msg::<lance_index::pbold::BTreeIndexDetails>()
            .is_ok()
    };
    if !known
        || !lance::index::scalar::IndexDetails(details.clone())
            .index_version()
            .is_ok_and(|v| u32::try_from(first.index_version).is_ok_and(|w| w <= v))
    {
        return None;
    }
    let mut covered = first.fragment_bitmap.clone()?;
    covered.clear();
    for segment in segments {
        let bitmap = segment.fragment_bitmap.as_ref()?;
        if segment.fields != [field]
            || !segment.covering_fields.is_empty()
            || segment.index_version != first.index_version
            || segment.index_details != first.index_details
            || !covered.is_disjoint(bitmap)
        {
            return None;
        }
        covered |= bitmap;
    }
    let mut missing = Vec::new();
    for fragment in dataset.iter_fragments() {
        if !covered.contains(u32::try_from(fragment.id).ok()?) {
            missing.push(fragment.clone());
        }
    }
    // Retired or unrepresentable fragment ids need the native planner.
    (covered.len() + missing.len() as u64 == dataset.count_fragments() as u64).then_some(missing)
}

// The regular scalar-index cache keeps the store-bound FTS object, including its open
// files. Load the same native format from this snapshot without caching the reader.
// Eligibility below rules out fragment-reuse remapping and element-level documents.
async fn open_body(
    dataset: &Dataset,
    segment: &IndexMetadata,
    cache: &LanceCache,
) -> Result<Arc<InvertedIndex>> {
    let store = LanceIndexStore::from_dataset_for_existing(dataset, segment)
        .await
        .map_err(index_error)?;
    let index = InvertedIndex::load(
        Arc::new(store),
        None,
        &cache.with_key_prefix(&segment.uuid.to_string()),
    )
    .await
    .map_err(index_error)?;
    if index.params().get_document_granularity() != DocumentGranularity::Row {
        return Err(error("INDEX_CORRUPT"));
    }
    Ok(index)
}

pub(super) async fn segmented(
    table: &Table,
    query: &str,
    scope: &str,
    limit: usize,
) -> Result<Option<Vec<(String, u64)>>> {
    let Some(wrapper) = table.dataset() else {
        return Ok(None);
    };
    let dataset = wrapper.get().await.map_err(index_error)?;
    let indices = dataset.load_indices().await.map_err(index_error)?;
    let by_name = |name: &str| {
        indices
            .iter()
            .filter(|s| s.name == name)
            .cloned()
            .collect::<Vec<_>>()
    };
    let body = by_name("body_idx");
    if body.len() < 2
        || indices.iter().any(lance_index::is_system_index)
        || dataset.iter_fragments().any(|f| !f.overlays.is_empty())
    {
        return Ok(None);
    }
    let scope_indices = by_name("scope_idx");
    let Some(missing_body) = uncovered(&dataset, "body", &body) else {
        return Ok(None);
    };
    let Some(mut missing_scope) = uncovered(&dataset, "scope", &scope_indices) else {
        return Ok(None);
    };
    let equals = SargableQuery::Equals(scope.to_owned().into());
    let mut allowed = RowAddrTreeMap::new();
    for segment in scope_indices {
        let index = open_scalar_index(&dataset, "scope", &segment, &NoOpMetricsCollector)
            .await
            .map_err(index_error)?;
        let SearchResult::Exact(rows) = index
            .search(&equals, &NoOpMetricsCollector)
            .await
            .map_err(index_error)?
        else {
            return Ok(None);
        };
        allowed |= rows.true_rows();
    }
    // The flat FTS input checks its scope directly. Only fill holes in the scope
    // mask for fragments whose postings will actually be searched.
    let flat_ids: std::collections::HashSet<_> = missing_body.iter().map(|f| f.id).collect();
    missing_scope.retain(|f| !flat_ids.contains(&f.id));
    if !missing_scope.is_empty() {
        let scan = tail::scan(&dataset, missing_scope, scope, "scope")?;
        let mut batches = scan.try_into_stream().await.map_err(index_error)?;
        while let Some(batch) = batches.try_next().await.map_err(index_error)? {
            let rows = batch
                .column_by_name("_rowid")
                .and_then(|v| v.as_any().downcast_ref::<UInt64Array>())
                .ok_or_else(|| error("INDEX_CORRUPT"))?;
            if rows.null_count() != 0 {
                return Err(error("INDEX_CORRUPT"));
            }
            allowed.extend(rows.values().iter().copied());
        }
    }
    if allowed.is_empty() && missing_body.is_empty() {
        return Ok(Some(Vec::new()));
    }

    // Share detached posting metadata and row IDs within the session's existing byte budget.
    // Store-bound FTS readers still close after each segment.
    let cache = dataset
        .session()
        .file_metadata_cache()
        .with_key_prefix("akasha-segmented-fts")
        .with_key_prefix(dataset.uri());
    let params = Arc::new(FtsSearchParams::new().with_limit(Some(limit)));
    let mut tokens = None;
    let mut tail_tokenizer = None;
    let mut global = MemBM25Scorer::new(0, 0, Default::default());
    let mut deleted = None;
    let mut matching = Vec::new();
    // BM25 document frequencies and average length come from the whole indexed corpus.
    for segment in &body {
        let index = open_body(&dataset, segment, &cache).await?;
        if tail_tokenizer.is_none() && !missing_body.is_empty() {
            tail_tokenizer = Some(index.tokenizer());
        }
        let tokens = match &mut tokens {
            Some(tokens) => tokens,
            empty => empty.insert(Arc::new(
                try_collect_query_tokens(query, &mut index.tokenizer()).map_err(index_error)?,
            )),
        };
        let stats = index
            .bm25_base_scorer(tokens, &params, None)
            .await
            .map_err(index_error)?;
        // Stable row IDs do not encode their physical fragment.
        if stats.token_docs.values().any(|df| *df > 0)
            && (dataset.manifest().uses_stable_row_ids()
                || segment
                    .fragment_bitmap
                    .as_ref()
                    .is_none_or(|ids| ids.iter().any(|id| allowed.get(&id).is_some())))
        {
            matching.push(segment);
        }
        global.total_tokens = global
            .total_tokens
            .checked_add(stats.total_tokens)
            .ok_or_else(|| error("INDEX_CORRUPT"))?;
        global.num_docs = global
            .num_docs
            .checked_add(stats.num_docs)
            .ok_or_else(|| error("INDEX_CORRUPT"))?;
        for (token, df) in stats.token_docs {
            let count = global.token_docs.entry(token).or_default();
            *count = count
                .checked_add(df)
                .ok_or_else(|| error("INDEX_CORRUPT"))?;
        }
        let retired = index.deleted_fragments();
        if !retired.is_empty() {
            *deleted.get_or_insert_with(Default::default) |= retired;
        }
    }
    let tokens = tokens.ok_or_else(|| error("INDEX_CORRUPT"))?;
    let mut filter = DatasetPreFilter::new(
        dataset.clone(),
        &body,
        Some(Box::new(ScopeRows(RowAddrMask::from_allowed(allowed)))),
    );
    if let Some(deleted) = deleted {
        filter.set_deleted_fragments(deleted)
    }
    let filter = Arc::new(filter);
    filter.wait_for_ready().await.map_err(index_error)?;
    let mut best = Vec::new();
    for segment in matching {
        let index = open_body(&dataset, segment, &cache).await?;
        let docs = index
            .bm25_search_documents(
                tokens.clone(),
                params.clone(),
                Operator::Or,
                filter.clone(),
                Arc::new(NoOpMetricsCollector),
                Some(&global),
            )
            .await
            .map_err(index_error)?;
        best.extend(docs);
        best.sort_by_key(|doc| std::cmp::Reverse(doc.score));
        best.truncate(limit);
    }
    if let Some(tokenizer) = tail_tokenizer {
        let scan = tail::scan(&dataset, missing_body, scope, "body")?;
        tail::score(&scan, query, tokenizer.as_ref(), global, limit, &mut best).await?;
    }
    if best.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let ids = best.into_iter().map(|d| d.row_id).collect::<Vec<_>>();
    let projection = dataset
        .schema()
        .project(&["id", "revision"])
        .map_err(index_error)?;
    let rows = dataset
        .take_rows(&ids, projection)
        .await
        .map_err(index_error)?;
    let mut result = Vec::new();
    collect_candidates(&rows, limit, &mut result)?;
    Ok(Some(result))
}
