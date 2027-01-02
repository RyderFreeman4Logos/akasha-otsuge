// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright The Lance Authors

use super::*;
use crate::scalar::inverted::document_tokenizer::DocType;
use crate::scalar::lance_format::{DetachedIndexBinding, LanceIndexStore};
use prost::encoding::{decode_varint, encode_varint, encoded_len_varint};

/// Exact token IDs for a second scoring pass over the same immutable index directory.
/// Holds no dictionary, posting reader, document reader or strong storage handle.
pub struct DetachedExactSearch {
    tokens: Arc<Tokens>,
    ids: PlanIds,
}

// Keep the original inline allocation for short queries. Only a long text query
// can share its numeric lookup results with a future request.
enum PlanIds {
    Inline(ExactIds<Option<u32>>),
    Shared(Arc<ExactIds<u8>>),
}

struct ExactIds<T> {
    binding: DetachedIndexBinding,
    parts: Box<[(u64, Box<[T]>)]>,
    format: InvertedListFormatVersion,
    charged: usize,
}

impl<T> ExactIds<T> {
    // LanceCache accounts for the Arc counters itself. Include them in the
    // request budget as well, even when the cache still owns this allocation.
    const SHARED_BYTES: usize = size_of::<Self>() + 2 * size_of::<usize>();

    fn collect(
        index: &InvertedIndex,
        store: &LanceIndexStore,
        charged: usize,
        encode: impl Fn(&TokenSet) -> Box<[T]>,
    ) -> Option<Self> {
        let mut parts: Vec<_> = index
            .partitions
            .iter()
            .map(|p| (p.id(), encode(&p.tokens)))
            .collect();
        parts.sort_unstable_by_key(|p| p.0);
        if parts.windows(2).any(|p| p[0].0 == p[1].0) {
            return None;
        }
        Some(Self {
            binding: store.detached_binding(),
            parts: parts.into_boxed_slice(),
            format: index.format_version(),
            charged,
        })
    }

    fn matches(&self, sorted: &[u64], version: InvertedListFormatVersion) -> bool {
        version == self.format && sorted.iter().copied().eq(self.parts.iter().map(|p| p.0))
    }

    fn partition(&self, id: u64) -> Result<&[T]> {
        let i = self
            .parts
            .binary_search_by_key(&id, |p| p.0)
            .map_err(|_| Error::index("unknown detached FTS partition"))?;
        Ok(&self.parts[i].1)
    }

    fn heap_bytes(&self) -> usize {
        self.binding.directory_bytes()
            + size_of_val(self.parts.as_ref())
            + self
                .parts
                .iter()
                .map(|(_, ids)| size_of_val(ids.as_ref()))
                .sum::<usize>()
    }
}

impl DeepSizeOf for ExactIds<u8> {
    fn deep_size_of_children(&self, _: &mut lance_core::deepsize::Context) -> usize {
        self.heap_bytes()
    }
}

// Each occurrence takes one to five bytes, including absent terms (zero).
const MAX_ID_BYTES: usize = encoded_len_varint(u32::MAX as u64 + 1);

fn pack_ids(ids: impl ExactSizeIterator<Item = Option<u32>>) -> Box<[u8]> {
    let mut bytes = Vec::with_capacity(MAX_ID_BYTES * ids.len());
    for id in ids {
        encode_varint(id.map_or(0, |v| u64::from(v) + 1), &mut bytes);
    }
    bytes.into_boxed_slice()
}

fn unpack_terms(terms: &Tokens, mut bytes: &[u8]) -> Result<TokenSet> {
    let invalid = || Error::index("invalid packed FTS token IDs");
    // Only nonzero codes end in 1..=127. Reserve the same exact map as for
    // inline IDs and decode straight into it, without a second array of IDs.
    let present = bytes.iter().filter(|&&b| b != 0 && b < 128).count();
    let mut tokens = HashMap::with_capacity(present.min(terms.len()));
    for term in terms {
        let before = bytes.len();
        let code = decode_varint(&mut bytes).map_err(|_| invalid())?;
        if before - bytes.len() != encoded_len_varint(code) {
            return Err(invalid());
        }
        if code != 0 {
            let id = u32::try_from(code - 1).map_err(|_| invalid())?;
            tokens.insert(term.clone(), id);
        }
    }
    if !bytes.is_empty() {
        return Err(invalid());
    }
    Ok(TokenSet::from_exact_map(tokens))
}

struct IdsKey<'a>(&'a Tokens);

impl CacheKey for IdsKey<'_> {
    type ValueType = ExactIds<u8>;
    fn key(&self) -> std::borrow::Cow<'_, str> {
        "exact-term-ids".into()
    }
    fn type_name() -> &'static str {
        "ExactTermIds"
    }
    fn schema() -> CacheKeySchema {
        CacheKeySchema::new("lance.scalar.inverted.exact-term-ids", 2)
    }
    fn write_key(&self, builder: &mut KeyBuilder) {
        // The backend receives only the fixed-size hash of these framed fields.
        for (i, term) in self.0.into_iter().enumerate() {
            builder.write_str(term);
            builder.write_u32(self.0.position(i));
        }
    }
}

pub(super) fn long_text(tokens: &Tokens) -> bool {
    tokens.len() > 16 && matches!(tokens.token_type(), DocType::Text)
}

/// Native global-statistics contribution and optional second-pass term IDs.
pub struct ExactSegmentStatistics {
    pub scorer: MemBM25Scorer,
    pub deleted_fragments: RoaringBitmap,
    pub document_granularity: DocumentGranularity,
    pub plan: Option<DetachedExactSearch>,
}

impl InvertedIndex {
    /// Compute native BM25 statistics for one immutable, unremapped segment. After qualifying
    /// its native token dictionary, exact queries read just the needed FST pages.
    /// Legacy, fuzzy and unsupported encodings retain the original loader.
    pub async fn exact_segment_statistics(
        store: Arc<dyn IndexStore>,
        cache: &LanceCache,
        tokens: Arc<Tokens>,
        params: &FtsSearchParams,
        max_plan_bytes: usize,
    ) -> Result<ExactSegmentStatistics> {
        Self::exact_segment_statistics_with_witness_cache(
            store,
            cache,
            cache,
            tokens,
            params,
            max_plan_bytes,
        )
        .await
    }

    /// Retain verified FST page hashes in a separately budgeted cache. Both caches
    /// must be scoped to this immutable index segment; native storage binding is
    /// also checked on every witness hit.
    pub async fn exact_segment_statistics_with_witness_cache(
        store: Arc<dyn IndexStore>,
        cache: &LanceCache,
        witness_cache: &LanceCache,
        tokens: Arc<Tokens>,
        params: &FtsSearchParams,
        max_plan_bytes: usize,
    ) -> Result<ExactSegmentStatistics> {
        let index =
            Self::load_segment_for_terms(store, cache, witness_cache, &tokens, params).await?;
        let scorer = index.bm25_base_scorer(&tokens, params, None).await?;
        Ok(ExactSegmentStatistics {
            scorer,
            deleted_fragments: index.deleted_fragments().clone(),
            document_granularity: index.params().get_document_granularity(),
            plan: if !uses_fuzzy_expansion(params.fuzziness) {
                index.detach_exact_search(tokens, max_plan_bytes)
            } else {
                None
            },
        })
    }

    // A sparse token set is valid only for the supplied query.
    async fn load_segment_for_terms(
        store: Arc<dyn IndexStore>,
        cache: &LanceCache,
        witness_cache: &LanceCache,
        tokens: &Tokens,
        params: &FtsSearchParams,
    ) -> Result<Arc<Self>> {
        let bounded = !uses_fuzzy_expansion(params.fuzziness)
            && tokens.len() <= 16
            && tokens.into_iter().all(|t| t.len() <= 256);
        Self::load_for_search(
            store,
            None,
            cache,
            None,
            bounded.then_some((tokens, witness_cache)),
        )
        .await
    }

    /// Score an immutable row segment using existing global statistics and the current mask.
    /// Scope both caches to this segment. Fuzzy search still requires a prepared vocabulary.
    #[allow(clippy::too_many_arguments)]
    pub async fn search_segment_with_witness_cache(
        store: Arc<dyn IndexStore>,
        cache: &LanceCache,
        witness_cache: &LanceCache,
        tokens: Arc<Tokens>,
        params: Arc<FtsSearchParams>,
        operator: Operator,
        prefilter: Arc<dyn PreFilter>,
        metrics: Arc<dyn MetricsCollector>,
        global: &MemBM25Scorer,
    ) -> Result<Vec<ScoredDoc>> {
        let index =
            Self::load_segment_for_terms(store, cache, witness_cache, &tokens, &params).await?;
        if index.params().get_document_granularity() != DocumentGranularity::Row
            || !index.deleted_fragments().is_empty()
        {
            return Err(Error::invalid_input(
                "segment search requires row documents and no deleted fragments",
            ));
        }
        index
            .bm25_search_documents(tokens, params, operator, prefilter, metrics, Some(global))
            .await
    }

    /// Capture a bounded plan after loading a segment for global BM25 statistics.
    /// Legacy, remapped or unsupported stores and plans over the caller's budget decline.
    pub fn detach_exact_search(
        &self,
        tokens: Arc<Tokens>,
        max_bytes: usize,
    ) -> Option<DetachedExactSearch> {
        let store = self.store.as_any().downcast_ref::<LanceIndexStore>()?;
        if tokens.is_empty() || self.token_set_format != TokenSetFormat::Fst || self.is_legacy()
            || self.partitions.iter().any(|p| !self.store.is_same_storage_binding(p.store.as_ref()) || !matches!(&p.docs, PartitionDocumentStore::Modern(docs) if !docs.has_remapping()))
        { return None; }
        let shared = long_text(&tokens)
            && self.deleted_fragments().is_empty()
            && self.params().get_document_granularity() == DocumentGranularity::Row;
        // Bound even the largest code before allocation, plus all temporary
        // per-partition exact maps. Only the actual arrays count as retained.
        let (id_bytes, shared_bytes) = if shared {
            (MAX_ID_BYTES, ExactIds::<u8>::SHARED_BYTES)
        } else {
            (size_of::<Option<u32>>(), 0)
        };
        let per_part = tokens.as_ref().into_iter().try_fold(
            std::mem::size_of::<(u64, Box<[Option<u32>]>)>()
                + 4 * std::mem::size_of::<(String, u32)>(),
            |n, t| {
                n.checked_add(
                    id_bytes
                        // Include table slack and control bytes at power-of-two boundaries.
                        + 3 * (std::mem::size_of::<(String, u32)>() + 1),
                )?
                .checked_add(t.len())
            },
        )?;
        let charged = self
            .partitions
            .len()
            .checked_mul(per_part)?
            .checked_add(std::mem::size_of::<DetachedExactSearch>())?
            .checked_add(shared_bytes)?
            .checked_add(store.binding_bytes())?;
        if charged > max_bytes {
            return None;
        }
        let ids = if shared {
            let packed = ExactIds::collect(self, store, charged, |dict| {
                pack_ids(tokens.as_ref().into_iter().map(|term| dict.get(term)))
            })?;
            PlanIds::Shared(Arc::new(packed))
        } else {
            PlanIds::Inline(ExactIds::collect(self, store, charged, |dict| {
                tokens
                    .as_ref()
                    .into_iter()
                    .map(|term| dict.get(term))
                    .collect()
            })?)
        };
        Some(DetachedExactSearch { tokens, ids })
    }
}

impl DetachedExactSearch {
    pub(super) fn sparse_postings(&self) -> bool {
        // Scattered long-query reads can evict whole repetition indexes before reuse.
        (self.tokens.len() == 1 && self.tokens.get_token(0).len() <= 256) || long_text(&self.tokens)
    }

    pub(super) fn reuse_docs_reader(&self, single_partition: bool, ordinal: usize) -> bool {
        // Bound retained readers to one default scoring chunk even if
        // LANCE_FTS_SEARCH_CHUNK is larger. Ordinals follow metadata order.
        single_partition || (ordinal < 16 && long_text(&self.tokens))
    }

    fn binding(&self) -> &DetachedIndexBinding {
        match &self.ids {
            PlanIds::Inline(ids) => &ids.binding,
            PlanIds::Shared(ids) => &ids.binding,
        }
    }

    /// Cache numeric IDs for this exact text sequence in a segment-scoped cache.
    /// Short queries and plans larger than 1/128 of the cache are skipped.
    pub async fn cache_ids(&self, cache: &LanceCache) {
        if let PlanIds::Shared(ids) = &self.ids
            && self.retained_bytes() <= cache.capacity_bytes().unwrap_or(0) / 128
        {
            cache
                .insert_with_key(&IdsKey(&self.tokens), ids.clone())
                .await;
        }
    }

    /// Rebind cached IDs to the current request's exact terms. The caller still
    /// supplies current visibility and corpus statistics at scoring time.
    pub async fn cached(
        store: &dyn IndexStore,
        cache: &LanceCache,
        tokens: Arc<Tokens>,
        max_bytes: usize,
    ) -> Option<Self> {
        if !long_text(&tokens) {
            return None;
        }
        let ids = cache.get_with_key(&IdsKey(&tokens)).await?;
        if ids.charged > max_bytes || !ids.binding.matches(store) {
            return None;
        }
        Some(Self {
            tokens,
            ids: PlanIds::Shared(ids),
        })
    }

    /// Charge for plan-owned allocations and transient exact maps. The query tokens
    /// are shared with the caller and with the other segments in the request.
    pub fn size_bytes(&self) -> usize {
        match &self.ids {
            PlanIds::Inline(ids) => ids.charged,
            PlanIds::Shared(ids) => ids.charged,
        }
    }

    /// Storage held between the statistics and scoring passes, excluding shared
    /// query tokens. When scoring segments serially, reserve the largest
    /// `size_bytes() - retained_bytes()` in addition to all retained plans.
    pub fn retained_bytes(&self) -> usize {
        // These allocations are a subset of the checked charge at construction.
        size_of_val(self)
            + match &self.ids {
                PlanIds::Inline(ids) => ids.heap_bytes(),
                PlanIds::Shared(ids) => ExactIds::<u8>::SHARED_BYTES + ids.heap_bytes(),
            }
    }

    pub(super) fn check_partitions(
        &self,
        ids: &[u64],
        format: TokenSetFormat,
        version: InvertedListFormatVersion,
    ) -> Result<()> {
        // Compare the whole set independently of the unordered partition load order.
        let mut sorted = ids.to_vec();
        sorted.sort_unstable();
        let matches = match &self.ids {
            PlanIds::Inline(ids) => ids.matches(&sorted, version),
            PlanIds::Shared(ids) => ids.matches(&sorted, version),
        };
        if format != TokenSetFormat::Fst || !matches {
            return Err(Error::index("detached FTS partition metadata changed"));
        }
        Ok(())
    }

    pub(super) fn partition_terms(&self, id: u64) -> Result<TokenSet> {
        match &self.ids {
            PlanIds::Inline(ids) => Ok(TokenSet::exact_terms(&self.tokens, ids.partition(id)?)),
            PlanIds::Shared(ids) => unpack_terms(&self.tokens, ids.partition(id)?),
        }
    }

    /// Reopen posting and document readers for the captured terms and use native BM25.
    /// The cache is the same segment-qualified cache used by the normal index loader.
    #[allow(clippy::too_many_arguments)]
    pub async fn search_documents(
        &self,
        store: Arc<dyn IndexStore>,
        cache: &LanceCache,
        params: Arc<FtsSearchParams>,
        operator: Operator,
        prefilter: Arc<dyn PreFilter>,
        metrics: Arc<dyn MetricsCollector>,
        global: &MemBM25Scorer,
    ) -> Result<Vec<ScoredDoc>> {
        if !self.binding().matches(store.as_ref()) || uses_fuzzy_expansion(params.fuzziness) {
            return Err(Error::invalid_input(
                "detached FTS search requires the same immutable directory and exact terms",
            ));
        }
        let index = InvertedIndex::load_for_search(store, None, cache, Some(self), None).await?;
        if matches!(&self.ids, PlanIds::Shared(_))
            && (!index.deleted_fragments().is_empty()
                || index.params().get_document_granularity() != DocumentGranularity::Row)
        {
            return Err(Error::index("cached FTS segment metadata changed"));
        }
        index
            .bm25_search_documents(
                self.tokens.clone(),
                params,
                operator,
                prefilter,
                metrics,
                Some(global),
            )
            .await
    }
}

// Visibility and the scorer belong to the caller's snapshot.
struct TermRows {
    binding: DetachedIndexBinding,
    rows: super::single_term::SingleTermRows,
}

impl DeepSizeOf for TermRows {
    fn deep_size_of_children(&self, _: &mut lance_core::deepsize::Context) -> usize {
        self.binding.directory_bytes() + self.rows.heap_bytes()
    }
}

struct TermKey(String);

impl CacheKey for TermKey {
    type ValueType = TermRows;
    fn key(&self) -> std::borrow::Cow<'_, str> {
        self.0.as_str().into()
    }
    fn type_name() -> &'static str {
        "ExactTermRows"
    }
    fn schema() -> CacheKeySchema {
        CacheKeySchema::new("lance.scalar.inverted.exact-term-rows", 1)
    }
    fn write_key(&self, builder: &mut KeyBuilder) {
        builder.write_str(&self.0);
    }
}

impl InvertedIndex {
    /// Read a complete cached posting in partition and document order, without I/O.
    /// Use the same segment cache as `search_single_term_segment`. These addresses
    /// are unfiltered. The caller must apply scope and current visibility.
    pub async fn cached_single_term_addresses(
        store: &dyn IndexStore,
        row_cache: &LanceCache,
        term: &str,
    ) -> Result<Option<Vec<u64>>> {
        if term.len() > 256 {
            return Ok(None);
        }
        row_cache
            .get_with_key(&TermKey(term.to_owned()))
            .await
            .filter(|hit| hit.binding.matches(store))
            .map(|hit| hit.rows.addresses())
            .transpose()
    }

    /// Score one exact term on an immutable row segment. Scope each cache to
    /// the segment and supply the original plan, or None after a counts hit.
    #[allow(clippy::too_many_arguments)]
    pub async fn search_single_term_segment(
        store: Arc<dyn IndexStore>,
        cache: &LanceCache,
        witness_cache: &LanceCache,
        row_cache: &LanceCache,
        tokens: Arc<Tokens>,
        plan: Option<&DetachedExactSearch>,
        limit: usize,
        prefilter: Arc<dyn PreFilter>,
        metrics: Arc<dyn MetricsCollector>,
        global: &MemBM25Scorer,
    ) -> Result<Vec<ScoredDoc>> {
        if tokens.len() != 1
            || tokens.get_token(0).len() > 256
            || plan.is_some_and(|p| {
                !p.binding().matches(store.as_ref()) || !Arc::ptr_eq(&tokens, &p.tokens)
            })
        {
            return Err(Error::invalid_input(
                "expected one exact term and its matching segment plan",
            ));
        }
        if limit == 0 {
            return Ok(Vec::new());
        }
        prefilter.wait_for_ready().await?;
        let key = TermKey(tokens.get_token(0).to_owned());
        if let Some(hit) = row_cache.get_with_key(&key).await
            && hit.binding.matches(store.as_ref())
        {
            return hit.rows.score(&key.0, global, &prefilter.mask(), limit);
        }
        let params = Arc::new(FtsSearchParams::new().with_limit(Some(limit)));
        let index = match plan {
            Some(plan) => {
                Self::load_for_search(store.clone(), None, cache, Some(plan), None).await?
            }
            None => {
                Self::load_segment_for_terms(store.clone(), cache, witness_cache, &tokens, &params)
                    .await?
            }
        };
        if index.params().get_document_granularity() != DocumentGranularity::Row
            || !index.deleted_fragments().is_empty()
        {
            return Err(Error::invalid_input(
                "segment search requires row documents and no deleted fragments",
            ));
        }
        // Include LanceCache's fixed key and Arc counters. The projection charges
        // its encoded rows and actual partition boundaries.
        let budget = row_cache.capacity_bytes().unwrap_or(0) / 64;
        let fixed = size_of::<TermRows>()
            + size_of::<lance_core::cache::InternalCacheKey>()
            + 2 * size_of::<usize>();
        if let Some(native) = store.as_any().downcast_ref::<LanceIndexStore>()
            && let Some(rows) = super::single_term::SingleTermRows::try_new(
                &index,
                &key.0,
                metrics.as_ref(),
                budget.saturating_sub(fixed + native.binding_bytes() + key.0.len()),
            )
            .await?
        {
            let result = rows.score(&key.0, global, &prefilter.mask(), limit)?;
            row_cache
                .insert_with_key(
                    &key,
                    Arc::new(TermRows {
                        binding: native.detached_binding(),
                        rows,
                    }),
                )
                .await;
            return Ok(result);
        }
        index
            .bm25_search_documents(
                tokens,
                params,
                Operator::Or,
                prefilter,
                metrics,
                Some(global),
            )
            .await
    }
}

#[test]
fn packed_exact_ids_preserve_absence_and_full_range_and_reject_invalid_codes() {
    let ids = [None, Some(0), Some(126), Some(127), Some(u32::MAX)];
    let terms = Tokens::new(
        (0..ids.len()).map(|i| i.to_string()).collect(),
        DocType::Text,
    );
    let bytes = pack_ids(ids.into_iter());
    assert_eq!(bytes.as_ref(), &[0, 1, 127, 128, 1, 128, 128, 128, 128, 16]);
    let decoded = unpack_terms(&terms, &bytes).unwrap();
    for (term, expected) in (&terms).into_iter().zip(ids) {
        assert_eq!(decoded.get(term), expected);
    }

    let one = Tokens::new(vec!["term".into()], DocType::Text);
    for invalid in [
        &[][..],
        &[128],
        &[128, 0],
        &[1, 0],
        &[129, 128, 128, 128, 16],
    ] {
        assert!(unpack_terms(&one, invalid).is_err());
    }
}
