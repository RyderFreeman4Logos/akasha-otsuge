// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright The Lance Authors

use super::*;
use crate::scalar::lance_format::{DetachedIndexBinding, LanceIndexStore};

/// Exact token IDs for a second scoring pass over the same immutable index directory.
/// Holds no dictionary, posting reader, document reader or strong storage handle.
pub struct DetachedExactSearch {
    binding: DetachedIndexBinding,
    tokens: Arc<Tokens>,
    parts: Box<[(u64, Box<[Option<u32>]>)]>,
    format: InvertedListFormatVersion,
    charged: usize,
}

impl InvertedIndex {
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
        // Charge retained arrays plus the temporary per-partition exact lookup maps.
        let per_part = tokens.as_ref().into_iter().try_fold(
            std::mem::size_of::<(u64, Box<[Option<u32>]>)>()
                + 4 * std::mem::size_of::<(String, u32)>(),
            |n, t| {
                n.checked_add(
                    std::mem::size_of::<Option<u32>>()
                        + 2 * std::mem::size_of::<(String, u32)>()
                        + 2,
                )?
                .checked_add(t.len())
            },
        )?;
        let charged = self
            .partitions
            .len()
            .checked_mul(per_part)?
            .checked_add(std::mem::size_of::<DetachedExactSearch>())?
            .checked_add(store.binding_bytes())?;
        if charged > max_bytes {
            return None;
        }
        let mut parts: Vec<_> = self
            .partitions
            .iter()
            .map(|p| {
                (
                    p.id(),
                    tokens
                        .as_ref()
                        .into_iter()
                        .map(|term| p.tokens.get(term))
                        .collect::<Box<[_]>>(),
                )
            })
            .collect();
        parts.sort_unstable_by_key(|p| p.0);
        if parts.windows(2).any(|p| p[0].0 == p[1].0) {
            return None;
        }
        Some(DetachedExactSearch {
            binding: store.detached_binding(),
            tokens,
            parts: parts.into_boxed_slice(),
            format: self.format_version(),
            charged,
        })
    }
}

impl DetachedExactSearch {
    /// Charge for plan-owned allocations and transient exact maps. The query tokens
    /// are shared with the caller and with the other segments in the request.
    pub fn size_bytes(&self) -> usize {
        self.charged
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
        if format != TokenSetFormat::Fst
            || version != self.format
            || !sorted.into_iter().eq(self.parts.iter().map(|p| p.0))
        {
            return Err(Error::index("detached FTS partition metadata changed"));
        }
        Ok(())
    }

    pub(super) fn partition_terms(&self, id: u64) -> Result<TokenSet> {
        let i = self
            .parts
            .binary_search_by_key(&id, |p| p.0)
            .map_err(|_| Error::index("unknown detached FTS partition"))?;
        Ok(TokenSet::exact_terms(&self.tokens, &self.parts[i].1))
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
        if !self.binding.matches(store.as_ref()) || uses_fuzzy_expansion(params.fuzziness) {
            return Err(Error::invalid_input(
                "detached FTS search requires the same immutable directory and exact terms",
            ));
        }
        let index = InvertedIndex::load_for_search(store, None, cache, Some(self)).await?;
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
