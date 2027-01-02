use super::ranking::{Projection, Ranking, RankingKey, bounded_prefix, project};
use super::*;
mod postings;
mod tail;
use lance::{
    Dataset,
    cache::{CacheKey, Context, DeepSizeOf, LanceCache},
    dataset::index::LanceIndexStoreExt,
    index::{DatasetIndexExt, prefilter::DatasetPreFilter, scalar::open_scalar_index},
    table::format::{Fragment, IndexMetadata},
};
use lance_index::{
    metrics::NoOpMetricsCollector,
    prefilter::PreFilter,
    scalar::{
        SargableQuery, SearchResult,
        inverted::{
            DetachedExactSearch, DocumentGranularity, InvertedIndex, MemBM25Scorer,
            query::{FtsSearchParams, Operator, try_collect_query_tokens, uses_fuzzy_expansion},
        },
        lance_format::LanceIndexStore,
    },
};
use lance_io::object_store::ObjectStore;
use lance_select::{NullableRowAddrMask, RowAddrMask, RowAddrTreeMap, RowSetOps};
use postings::Posting;
use sha2::{Digest, Sha256};

struct StatsKey(String);

impl CacheKey for StatsKey {
    type ValueType = SegmentStats;

    fn key(&self) -> std::borrow::Cow<'_, str> {
        self.0.as_str().into()
    }

    fn type_name() -> &'static str {
        "AkashaSegmentStatsV1"
    }
}

// Immutable posting statistics survive appends and row deletions. Scope and live
// deletion masks still come from the current snapshot.
struct SegmentStats {
    store: std::sync::Weak<ObjectStore>,
    rows: Box<[Counts]>,
    indexed: Option<IndexedScores>,
    postings: Box<[Posting]>,
}

// Only the indexed branch uses fixed corpus statistics. The flat tail is
// always scored separately on the current snapshot, including new matches.
struct IndexedScores {
    version: u64,
    missing: usize,
    binding: [u8; 32],
    hits: Box<[(u64, f32)]>,
}

struct MaskDigest(Sha256);

impl std::io::Write for MaskDigest {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[derive(Clone, PartialEq)]
struct Counts {
    segment: u128,
    total_tokens: u64,
    num_docs: usize,
    frequencies: Box<[usize]>,
}

impl DeepSizeOf for SegmentStats {
    fn deep_size_of_children(&self, _: &mut Context) -> usize {
        size_of::<ObjectStore>()
            + 2 * size_of::<usize>()
            + size_of_val(&*self.rows)
            + self.postings.iter().map(Posting::bytes).sum::<usize>()
            + self
                .indexed
                .as_ref()
                .map_or(0, |prefix| size_of_val(&*prefix.hits))
            + self
                .rows
                .iter()
                .map(|r| size_of_val(&*r.frequencies))
                .sum::<usize>()
    }
}

fn add_corpus(global: &mut MemBM25Scorer, total_tokens: u64, num_docs: usize) -> Result<()> {
    global.total_tokens = global
        .total_tokens
        .checked_add(total_tokens)
        .ok_or_else(|| error("INDEX_CORRUPT"))?;
    global.num_docs = global
        .num_docs
        .checked_add(num_docs)
        .ok_or_else(|| error("INDEX_CORRUPT"))?;
    Ok(())
}

struct EmptyScopeKey(String);

impl CacheKey for EmptyScopeKey {
    type ValueType = EmptyScopeSegments;

    fn key(&self) -> std::borrow::Cow<'_, str> {
        self.0.as_str().into()
    }

    fn type_name() -> &'static str {
        "AkashaEmptyScopeSegmentsV1"
    }
}

struct EmptyScopeSegments {
    store: std::sync::Weak<ObjectStore>,
    segments: Box<[u128]>,
}

impl DeepSizeOf for EmptyScopeSegments {
    fn deep_size_of_children(&self, _: &mut Context) -> usize {
        size_of::<ObjectStore>() + 2 * size_of::<usize>() + size_of_val(&*self.segments)
    }
}

struct ScopeRows(Arc<RowAddrMask>);

impl ScopeRows {
    fn new(allowed: RowAddrTreeMap, visible: Arc<RowAddrMask>) -> Self {
        Self(Arc::new(
            RowAddrMask::from_allowed(allowed) & Arc::unwrap_or_clone(visible),
        ))
    }
}

#[async_trait::async_trait]
impl PreFilter for ScopeRows {
    async fn wait_for_ready(&self) -> lance::Result<()> {
        Ok(())
    }

    fn is_empty(&self) -> bool {
        // An empty allow list rejects every row. The scope filter always applies.
        false
    }

    fn mask(&self) -> Arc<RowAddrMask> {
        self.0.clone()
    }

    fn filter_row_ids<'a>(&self, rows: Box<dyn Iterator<Item = &'a u64> + 'a>) -> Vec<u64> {
        self.0.selected_indices(rows)
    }
}

fn scope_rows(result: SearchResult) -> Option<RowAddrTreeMap> {
    let SearchResult::Exact(rows) = result else {
        return None;
    };
    let RowAddrMask::AllowList(set) = NullableRowAddrMask::AllowList(rows).drop_nulls() else {
        return None;
    };
    Some(set)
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
async fn body_store(
    dataset: &Dataset,
    segment: &IndexMetadata,
    cache: &LanceCache,
) -> Result<(Arc<LanceIndexStore>, LanceCache)> {
    let store = LanceIndexStore::from_dataset_for_existing(dataset, segment)
        .await
        .map_err(index_error)?;
    Ok((
        Arc::new(store),
        cache.with_key_prefix(&segment.uuid.to_string()),
    ))
}

async fn open_body(store: Arc<LanceIndexStore>, cache: &LanceCache) -> Result<Arc<InvertedIndex>> {
    let index = InvertedIndex::load(store, None, cache)
        .await
        .map_err(index_error)?;
    if index.params().get_document_granularity() != DocumentGranularity::Row {
        return Err(error("INDEX_CORRUPT"));
    }
    Ok(index)
}

enum SegmentRead {
    Fresh(Option<DetachedExactSearch>),
    Counted,
    Single(Option<DetachedExactSearch>),
}

// Each scoring pass below finishes before the next segment opens. Retain all
// term IDs, but reserve space for just the largest segment's temporary maps.
struct PlanBudget {
    remaining: usize,
    scratch: usize,
}

impl PlanBudget {
    fn accept(&mut self, total: usize, retained: usize) -> Result<bool> {
        if retained > total || total > self.remaining {
            return Err(error("INDEX_CORRUPT"));
        }
        let scratch = self.scratch.max(total - retained);
        if scratch > self.remaining - retained {
            return Ok(false);
        }
        self.remaining -= retained;
        self.scratch = scratch;
        Ok(true)
    }
}

#[derive(Default)]
pub(crate) struct Page {
    pub(crate) rows: Vec<(String, u64)>,
    pub(crate) tail: Option<RemainingRows>,
}

// Only a request may pin a snapshot between reads. The shared ranking stays weak.
pub(crate) struct RemainingRows {
    dataset: Arc<Dataset>,
    ranking: Arc<Ranking>,
    offset: usize,
}

impl RemainingRows {
    pub(crate) async fn project(self) -> Result<Vec<(String, u64)>> {
        if self.ranking.prefix.len() == self.ranking.ids.len() {
            return Ok(self.ranking.prefix[self.offset..].to_vec());
        }
        let ids = &self.ranking.ids[self.offset..];
        project(&self.dataset, ids, ids.len()).await
    }
}

async fn cached_page(dataset: Arc<Dataset>, hit: Arc<Ranking>, first: usize) -> Result<Page> {
    let offset = first.min(hit.ids.len());
    let rows = match hit.prefix.get(..offset) {
        Some(rows) => rows.to_vec(),
        None => project(&dataset, &hit.ids[..offset], offset).await?,
    };
    let tail = (offset < hit.ids.len()).then_some(RemainingRows {
        dataset,
        ranking: hit,
        offset,
    });
    Ok(Page { rows, tail })
}

// A physical address is meaningful only in the same immutable Lance files.
fn projection_digest(dataset: &Dataset, ids: &[u64]) -> Option<[u8; 32]> {
    if dataset.manifest().uses_stable_row_ids() {
        return None;
    }
    let mut digest = MaskDigest(Sha256::new());
    for (name, ty) in [("id", DataType::Utf8), ("revision", DataType::UInt64)] {
        let field = dataset.schema().field(name)?;
        if field.data_type() != ty || field.nullable {
            return None;
        }
        digest.0.update(field.id.to_le_bytes());
    }
    serde_json::to_writer(&mut digest, &dataset.data_dir().to_string()).ok()?;
    digest_fragments(digest, dataset.fragments(), ids)
}

fn digest_fragments(
    mut digest: MaskDigest,
    fragments: &[Fragment],
    ids: &[u64],
) -> Option<[u8; 32]> {
    if !fragments.is_sorted_by(|a, b| a.id < b.id) {
        return None;
    }
    for &row in ids {
        let pos = fragments
            .binary_search_by_key(&(row >> 32), |f| f.id)
            .ok()?;
        let f = &fragments[pos];
        if row as u32 as usize >= f.physical_rows?
            || f.files.is_empty()
            || f.row_id_meta.is_some()
            || !f.overlays.is_empty()
            || f.files.iter().any(|file| file.base_id.is_some())
            || f.deletion_file
                .as_ref()
                .is_some_and(|d| d.base_id.is_some())
        {
            return None;
        }
        serde_json::to_writer(&mut digest, f).ok()?;
    }
    Some(digest.0.finalize().into())
}

#[cfg(test)]
pub(super) async fn segmented(
    index: &Index,
    query: &str,
    scope: &str,
    limit: usize,
) -> Result<Option<Vec<(String, u64)>>> {
    Ok(segmented_page(index, query, scope, limit, limit)
        .await?
        .map(|page| page.rows))
}

pub(super) async fn segmented_page(
    index: &Index,
    query: &str,
    scope: &str,
    limit: usize,
    first: usize,
) -> Result<Option<Page>> {
    let Some(wrapper) = index.table.dataset() else {
        return Ok(None);
    };
    let dataset = wrapper.get().await.map_err(index_error)?;
    let search_cache = index
        .owner
        .search_cache
        .with_key_prefix("akasha-segmented-fts")
        .with_key_prefix(dataset.uri());
    let key = RankingKey(format!("{scope}:{limit}:{}", hash(query.as_bytes())));
    let snapshot = Arc::downgrade(&dataset);
    let cached = search_cache.get_with_key(&key).await;
    if let Some(hit) = &cached
        && hit.snapshot.ptr_eq(&snapshot)
    {
        return cached_page(dataset, hit.clone(), first).await.map(Some);
    }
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
    // Share detached posting metadata and row IDs within the session's existing byte budget.
    // Store-bound FTS readers still close after each segment.
    let cache = dataset
        .session()
        .file_metadata_cache()
        .with_key_prefix("akasha-segmented-fts")
        .with_key_prefix(dataset.uri());
    let params = Arc::new(FtsSearchParams::new().with_limit(Some(limit)));
    // Scope resolution can still return an empty page without a usable FTS index.
    let tokenized = async {
        let mut tokenizer = {
            let (store, _) = body_store(&dataset, &body[0], &cache).await?;
            InvertedIndex::load_params(store.as_ref())
                .await
                .map_err(index_error)?
                .build()
                .map_err(index_error)?
        };
        let tail_tokenizer = (!missing_body.is_empty()).then(|| tokenizer.clone());
        let tokens =
            Arc::new(try_collect_query_tokens(query, &mut tokenizer).map_err(index_error)?);
        Ok::<_, StorageError>((tokens, tail_tokenizer))
    }
    .await;
    let token_count = tokenized.as_ref().map_or(0, |(tokens, _)| tokens.len());
    let mut global = MemBM25Scorer::new(0, 0, Default::default());
    // Store numeric frequencies together per query, without retaining terms or readers.
    let per_row =
        size_of::<Counts>().saturating_add(token_count.saturating_mul(size_of::<usize>()));
    let mut terms: Vec<&String> = Vec::new();
    let mut previous = None;
    let mut binding = None;
    if let Ok((tokens, _)) = &tokenized
        && !uses_fuzzy_expansion(params.fuzziness)
        && body.len() <= 128
        && body.len().saturating_mul(per_row) <= search_cache.capacity_bytes().unwrap_or(0) / 32
    {
        terms.extend(tokens.as_ref());
        terms.sort_unstable();
        terms.dedup();
        let key = StatsKey(format!(
            "{}:{}",
            dataset.indices_dir(),
            hash(&serde_json::to_vec(&terms)?)
        ));
        let objects = Arc::downgrade(&dataset.object_store(None).await.map_err(index_error)?);
        previous = search_cache
            .get_with_key(&key)
            .await
            .filter(|s| s.store.ptr_eq(&objects));
        binding = Some((key, objects));
    }
    let mut retained = Vec::new();
    // Match Lance's sparse dictionary lookup limits before deduplication. Only
    // document frequencies are shared across different orders and repetitions.
    let sparse = (1..=16).contains(&token_count) && terms.iter().all(|term| term.len() <= 256);
    let single = sparse && token_count == 1;
    let wide = token_count > 16;
    let projections = index.owner.term_rows.with_key_prefix(dataset.uri());

    let equals = SargableQuery::Equals(scope.to_owned().into());
    let mut allowed = RowAddrTreeMap::new();
    // Restrict scope reuse to immutable local segments with physical addresses.
    let scope_binding = if scope_indices.len() <= 128
        && scope_indices.len() * size_of::<u128>()
            <= search_cache.capacity_bytes().unwrap_or(0) / 32
        && !dataset.manifest().uses_stable_row_ids()
        && scope_indices.iter().all(|s| s.base_id.is_none())
    {
        Some((
            EmptyScopeKey(format!("{}:{scope}", dataset.indices_dir())),
            Arc::downgrade(&dataset.object_store(None).await.map_err(index_error)?),
        ))
    } else {
        None
    };
    let previous_empty = match &scope_binding {
        Some((key, store)) => search_cache
            .get_with_key(key)
            .await
            .filter(|v| v.store.ptr_eq(store)),
        None => None,
    };
    let mut empty = Vec::new();
    let mut postings = Vec::new();
    let mut posting_budget = search_cache.capacity_bytes().unwrap_or(0) / 16;
    let mut pending = Vec::new();
    for segment in &scope_indices {
        let id = segment.uuid.as_u128();
        if previous_empty
            .as_ref()
            .is_some_and(|v| v.segments.contains(&id))
        {
            empty.push(id);
            continue;
        }
        // A posting can replace only the matching B-tree segment. Unpaired
        // fragments, external bases and stable IDs use the normal scope lookup.
        if single
            && binding.is_some()
            && scope_binding.is_some()
            && let Some(text) = body
                .iter()
                .find(|b| b.base_id.is_none() && b.fragment_bitmap == segment.fragment_bitmap)
        {
            let uuid = text.uuid.as_u128();
            if let Some(saved) = previous.as_ref().and_then(|stats| {
                stats
                    .postings
                    .iter()
                    .find(|p| p.body == uuid && p.tree == id)
            }) && saved.bytes() <= posting_budget
                && let Some(ids) = InvertedIndex::cached_single_term_addresses(
                    body_store(&dataset, text, &cache).await?.0.as_ref(),
                    &projections.with_key_prefix(&text.uuid.to_string()),
                    terms[0],
                )
                .await
                .map_err(index_error)?
                && saved.restore(text, scope, &ids, &mut allowed)
            {
                posting_budget -= saved.bytes();
                postings.push(saved.clone());
                continue;
            }
            pending.push((uuid, id));
        }
        #[cfg(test)]
        let _ = super::tests::SCOPE_LOOKUPS.try_with(|n| n.set(n.get() + 1));
        let index = open_scalar_index(&dataset, "scope", segment, &NoOpMetricsCollector)
            .await
            .map_err(index_error)?;
        let result = index
            .search(&equals, &NoOpMetricsCollector)
            .await
            .map_err(index_error)?;
        let Some(set) = scope_rows(result) else {
            return Ok(None);
        };
        if set.is_empty() && scope_binding.is_some() {
            empty.push(id);
        }
        allowed.extend([set]);
    }
    if let Some((key, store)) = scope_binding
        && !empty.is_empty()
        && previous_empty
            .as_ref()
            .is_none_or(|v| *v.segments != *empty)
    {
        search_cache
            .insert_with_key(
                &key,
                Arc::new(EmptyScopeSegments {
                    store,
                    segments: empty.into_boxed_slice(),
                }),
            )
            .await;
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
        return Ok(Some(Page::default()));
    }

    let (tokens, tail_tokenizer) = tokenized.as_ref().map_err(index_error)?;
    let mut deleted = None;
    let mut matching = Vec::new();
    // Divide one metadata-cache-sized allowance among the daemon's 16 possible readers.
    let mut budget = PlanBudget {
        remaining: (cache.capacity_bytes().unwrap_or(0)
            + search_cache.capacity_bytes().unwrap_or(0))
            / 16,
        scratch: 0,
    };
    // BM25 document frequencies and average length come from the whole indexed corpus.
    for segment in &body {
        // Stable row IDs do not encode their physical fragment.
        let in_scope = dataset.manifest().uses_stable_row_ids()
            || segment
                .fragment_bitmap
                .as_ref()
                .is_none_or(|ids| ids.iter().any(|id| allowed.get(&id).is_some()));
        // External bases can resolve elsewhere.
        let cacheable = binding.is_some() && segment.base_id.is_none();
        let uuid = segment.uuid.as_u128();
        let hit = previous
            .as_ref()
            .and_then(|s| s.rows.iter().find(|r| r.segment == uuid));
        let needs_score = in_scope && hit.is_some_and(|h| h.frequencies.iter().any(|&n| n != 0));
        if cacheable
            && let Some(hit) = hit
            && (sparse || wide || !needs_score)
        {
            add_corpus(&mut global, hit.total_tokens, hit.num_docs)?;
            for (&term, &df) in terms.iter().zip(&hit.frequencies) {
                let count = global.token_docs.entry(term.clone()).or_default();
                *count = count
                    .checked_add(df)
                    .ok_or_else(|| error("INDEX_CORRUPT"))?;
            }
            if needs_score {
                matching.push((
                    segment,
                    if single {
                        SegmentRead::Single(None)
                    } else {
                        SegmentRead::Counted
                    },
                ));
            }
            retained.push(hit.clone());
            continue;
        }
        let (store, segment_cache) = body_store(&dataset, segment, &cache).await?;
        let stats = InvertedIndex::exact_segment_statistics_with_witness_cache(
            store,
            &segment_cache,
            &search_cache.with_key_prefix(&segment.uuid.to_string()),
            tokens.clone(),
            &params,
            if in_scope { budget.remaining } else { 0 },
        )
        .await
        .map_err(index_error)?;
        if stats.document_granularity != DocumentGranularity::Row {
            return Err(error("INDEX_CORRUPT"));
        }
        let found = stats.scorer.token_docs.values().any(|df| *df > 0);
        if !stats.deleted_fragments.is_empty() {
            *deleted.get_or_insert_with(Default::default) |= &stats.deleted_fragments;
        } else if cacheable && (sparse || wide || !in_scope || !found) {
            retained.push(Counts {
                segment: uuid,
                total_tokens: stats.scorer.total_tokens,
                num_docs: stats.scorer.num_docs,
                frequencies: terms
                    .iter()
                    .map(|&term| {
                        stats
                            .scorer
                            .token_docs
                            .get(term)
                            .copied()
                            .ok_or_else(|| error("INDEX_CORRUPT"))
                    })
                    .collect::<Result<_>>()?,
            });
        }
        if in_scope && found {
            let plan = match stats.plan {
                Some(plan) if budget.accept(plan.size_bytes(), plan.retained_bytes())? => {
                    Some(plan)
                }
                _ => None,
            };
            if wide
                && cacheable
                && stats.deleted_fragments.is_empty()
                && let Some(plan) = &plan
            {
                plan.cache_ids(&projections.with_key_prefix(&segment.uuid.to_string()))
                    .await;
            }
            let read =
                if single && plan.is_some() && cacheable && stats.deleted_fragments.is_empty() {
                    SegmentRead::Single(plan)
                } else {
                    SegmentRead::Fresh(plan)
                };
            matching.push((segment, read));
        }
        let stats = stats.scorer;
        add_corpus(&mut global, stats.total_tokens, stats.num_docs)?;
        for (token, df) in stats.token_docs {
            let count = global.token_docs.entry(token).or_default();
            *count = count
                .checked_add(df)
                .ok_or_else(|| error("INDEX_CORRUPT"))?;
        }
    }
    // Let Lance resolve deletions first so it never clones the full scope bitmap.
    let visible = {
        let mut filter = DatasetPreFilter::new(dataset.clone(), &body, None);
        if let Some(deleted) = deleted {
            filter.set_deleted_fragments(deleted);
        }
        filter.wait_for_ready().await.map_err(index_error)?;
        filter.mask()
    };
    // Never learn a negative scope bit from a deleted row.
    if !visible.is_select_all() {
        pending.retain(|(uuid, _)| {
            visible.block_list().is_some_and(|blocked| {
                body.iter()
                    .find(|b| b.uuid.as_u128() == *uuid)
                    .and_then(|b| b.fragment_bitmap.as_ref())
                    .is_some_and(|ids| ids.iter().all(|id| blocked.get(&id).is_none()))
            })
        });
    }
    let filter = Arc::new(ScopeRows::new(allowed, visible));
    let mut best = Vec::new();
    let version = dataset.version().version;
    let missing = missing_body.len();
    // The stats key binds the store and term set. Also bind the exact ordered
    // query, scope, limit, scoring segments and current live row addresses.
    let indexed = if wide
        && retained.len() == body.len()
        && !dataset.manifest().uses_stable_row_ids()
        && let RowAddrMask::AllowList(rows) = filter.mask().as_ref()
    {
        let mut digest = MaskDigest(Sha256::new());
        digest.0.update(key.0.as_bytes());
        digest.0.update(matching.len().to_le_bytes());
        for (segment, _) in &matching {
            digest.0.update(segment.uuid.as_bytes());
        }
        rows.serialize_into(&mut digest).map_err(index_error)?;
        let binding = digest.0.finalize().into();
        if let Some(stats) = &previous
            && stats.rows.as_ref() == retained
            && let Some(saved) = &stats.indexed
            && saved.version < version
            && saved.missing < missing
            && saved.binding == binding
        {
            best.extend(saved.hits.iter().map(|&(id, score)| {
                lance_index::scalar::inverted::builder::ScoredDoc::new(id, score)
            }));
            matching.clear();
        }
        Some(binding)
    } else {
        None
    };
    for (segment, mut read) in matching {
        let (store, segment_cache) = body_store(&dataset, segment, &cache).await?;
        // Resolve ordered IDs only while scoring this segment. Its plan drops
        // before the next one, leaving the remaining allowance reusable.
        if wide
            && matches!(read, SegmentRead::Counted)
            && let Some(plan) = DetachedExactSearch::cached(
                store.as_ref(),
                &projections.with_key_prefix(&segment.uuid.to_string()),
                tokens.clone(),
                budget.remaining,
            )
            .await
        {
            read = SegmentRead::Fresh(Some(plan));
        }
        let docs = match read {
            SegmentRead::Single(plan) => {
                let uuid = segment.uuid.to_string();
                let rows = projections.with_key_prefix(&uuid);
                let docs = InvertedIndex::search_single_term_segment(
                    store.clone(),
                    &segment_cache,
                    &search_cache.with_key_prefix(&uuid),
                    &rows,
                    tokens.clone(),
                    plan.as_ref(),
                    limit,
                    filter.clone(),
                    Arc::new(NoOpMetricsCollector),
                    &global,
                )
                .await
                .map_err(index_error)?;
                if let Some(&(_, tree)) =
                    pending.iter().find(|(id, _)| *id == segment.uuid.as_u128())
                    && let Some(ids) =
                        InvertedIndex::cached_single_term_addresses(store.as_ref(), &rows, terms[0])
                            .await
                            .map_err(index_error)?
                    && let Some(saved) =
                        Posting::capture(segment, tree, scope, &ids, &filter.0, posting_budget)
                {
                    posting_budget -= saved.bytes();
                    postings.push(saved);
                }
                Ok(docs)
            }
            SegmentRead::Counted if !wide => {
                InvertedIndex::search_segment_with_witness_cache(
                    store,
                    &segment_cache,
                    &search_cache.with_key_prefix(&segment.uuid.to_string()),
                    tokens.clone(),
                    params.clone(),
                    Operator::Or,
                    filter.clone(),
                    Arc::new(NoOpMetricsCollector),
                    &global,
                )
                .await
            }
            SegmentRead::Fresh(Some(plan)) => {
                plan.search_documents(
                    store,
                    &segment_cache,
                    params.clone(),
                    Operator::Or,
                    filter.clone(),
                    Arc::new(NoOpMetricsCollector),
                    &global,
                )
                .await
            }
            SegmentRead::Fresh(None) | SegmentRead::Counted => {
                let index = open_body(store, &segment_cache).await?;
                if matches!(read, SegmentRead::Counted) {
                    if !index.deleted_fragments().is_empty() {
                        return Err(error("INDEX_CORRUPT"));
                    }
                    if let Some(plan) = index.detach_exact_search(tokens.clone(), budget.remaining)
                    {
                        plan.cache_ids(&projections.with_key_prefix(&segment.uuid.to_string()))
                            .await;
                    }
                }
                index
                    .bm25_search_documents(
                        tokens.clone(),
                        params.clone(),
                        Operator::Or,
                        filter.clone(),
                        Arc::new(NoOpMetricsCollector),
                        Some(&global),
                    )
                    .await
            }
        }
        .map_err(index_error)?;
        best.extend(docs);
        best.sort_by_key(|doc| std::cmp::Reverse(doc.score));
        best.truncate(limit);
    }
    if !retained.is_empty()
        && let Some((stats_key, objects)) = &binding
    {
        search_cache
            .insert_with_key(
                stats_key,
                Arc::new(SegmentStats {
                    store: objects.clone(),
                    rows: retained.into_boxed_slice(),
                    postings: postings.into_boxed_slice(),
                    indexed: indexed.map(|binding| IndexedScores {
                        version,
                        missing,
                        binding,
                        hits: best.iter().map(|doc| (doc.row_id, doc.score.0)).collect(),
                    }),
                }),
            )
            .await;
    }
    if let Some(tokenizer) = tail_tokenizer {
        let scan = tail::scan(&dataset, missing_body, scope, "body")?;
        tail::score(&scan, query, tokenizer.as_ref(), global, limit, &mut best).await?;
    }
    if best.is_empty() {
        return Ok(Some(Page::default()));
    }
    let ids = best.into_iter().map(|d| d.row_id).collect::<Box<[_]>>();
    let projection = binding.and_then(|(_, store)| {
        Some(Projection {
            store,
            version,
            fragments: projection_digest(&dataset, &ids)?,
        })
    });
    // Reuse only a verified unique projection after scoring all current winners.
    if let Some(hit) = cached
        && hit.ids == ids
        && let (Some(old), Some(new)) = (&hit.projection, &projection)
        && old.version < new.version
        && old.store.ptr_eq(&new.store)
        && old.fragments == new.fragments
    {
        let refreshed = Arc::new(Ranking {
            snapshot,
            projection,
            ids,
            prefix: hit.prefix.clone(),
        });
        search_cache.insert_with_key(&key, refreshed.clone()).await;
        return cached_page(dataset, refreshed, first).await.map(Some);
    }
    let rows = project(&dataset, &ids, limit).await?;
    // Fusion keeps the last lexical rank of a repeated key. Only a unique
    // ranking can be consumed in order without first projecting its tail.
    if rows.iter().collect::<std::collections::BTreeSet<_>>().len() == rows.len() {
        let prefix = bounded_prefix(
            &rows,
            first,
            search_cache.capacity_bytes().unwrap_or(0) / 32,
        );
        search_cache
            .insert_with_key(
                &key,
                Arc::new(Ranking {
                    projection,
                    snapshot,
                    ids,
                    prefix,
                }),
            )
            .await;
    }
    Ok(Some(Page { rows, tail: None }))
}

#[test]
fn projection_binds_reused_addresses_to_their_files() {
    use lance::table::format::DataFile;
    let mut f = Fragment::new(7);
    f.physical_rows = Some(1);
    f.files.push(DataFile::new_legacy_from_fields(
        "a.lance",
        vec![1, 2],
        None,
    ));
    let digest = |f: &Fragment, offset: u64| {
        digest_fragments(
            MaskDigest(Sha256::new()),
            std::slice::from_ref(f),
            &[(7 << 32) | offset],
        )
    };
    let original = digest(&f, 0).unwrap();
    assert!(digest(&f, 1).is_none());
    f.files[0].path = "b.lance".into();
    assert_ne!(digest(&f, 0).unwrap(), original);
    f.files[0].base_id = Some(1);
    assert!(digest(&f, 0).is_none());
}

#[test]
fn scope_filter_preserves_visibility_and_denies_an_empty_scope() {
    let rows = |ids: &[u64]| ids.iter().copied().collect::<RowAddrTreeMap>();
    let addresses = [1, 2, 3, 2, 1 << 32];
    let selected = |filter: &ScopeRows| {
        assert!(!filter.is_empty());
        assert!(Arc::ptr_eq(&filter.mask(), &filter.mask()));
        filter.filter_row_ids(Box::new(addresses.iter()))
    };
    let allowed = rows(&[1, 2, 1 << 32]);
    let mut blocked = rows(&[1]);
    blocked.insert_fragment(1);
    for visible in [
        RowAddrMask::from_block(blocked),
        RowAddrMask::from_allowed(rows(&[2, 3])),
    ] {
        let filter = ScopeRows::new(allowed.clone(), Arc::new(visible));
        assert_eq!(selected(&filter), [1, 3]);
    }
    let empty = ScopeRows::new(rows(&[]), Arc::default());
    assert!(selected(&empty).is_empty());
}

#[test]
fn scope_union_drops_nulls_before_merging_each_segment() {
    let rows = |ids: &[u64]| ids.iter().copied().collect::<RowAddrTreeMap>();
    let mut full = RowAddrTreeMap::new();
    full.insert_fragment(1);
    let mut expected = RowAddrTreeMap::new();
    let mut allowed = RowAddrTreeMap::new();
    for result in [
        SearchResult::exact(rows(&[])),
        SearchResult::exact(rows(&[1, 2, 1 << 32])),
        SearchResult::exact(rows(&[1, 2, 3, 4])).with_nulls(rows(&[1, 3])),
        SearchResult::exact(full),
        SearchResult::exact(rows(&[1 << 32])),
    ] {
        expected |= result.row_addrs().true_rows();
        allowed.extend([scope_rows(result).unwrap()]);
        assert_eq!(allowed, expected);
    }
    assert!(scope_rows(SearchResult::at_most(rows(&[5]))).is_none());
    assert_eq!(allowed, expected);
}

#[test]
fn serial_scoring_shares_only_the_largest_temporary_map_allowance() {
    let mut budget = PlanBudget {
        remaining: 100,
        scratch: 0,
    };
    assert!(budget.accept(50, 10).unwrap());
    assert!(budget.accept(80, 20).unwrap());
    // The next plan fits on its own but would leave only 59 for the previous 60.
    assert!(!budget.accept(20, 11).unwrap());
    assert_eq!((budget.remaining, budget.scratch), (70, 60));
    assert!(budget.accept(20, 10).unwrap());
    assert_eq!((budget.remaining, budget.scratch), (60, 60));
    assert!(budget.accept(61, 1).is_err());
    assert!(budget.accept(1, 2).is_err());
}
