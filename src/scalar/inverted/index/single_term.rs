// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright The Lance Authors

use super::*;
use prost::encoding::{decode_varint, encode_varint, encoded_len_varint};

/// Complete, unfiltered postings in partition-local DocId order.
pub(super) struct SingleTermRows {
    rows: Box<[u8]>,
    // Cumulative row counts at partition boundaries.
    ends: Box<[u16]>,
}

const MAX_ROWS: usize = 32_768;
const MIN_ROW_BYTES: usize = 2;

// Two or three varints need 2..=20 bytes. Nearby rows stay small across varint
// boundaries. Wrapping deltas also round-trip out-of-order addresses.
fn encode_row(
    rows: &mut Vec<u8>,
    budget: usize,
    previous: u64,
    row: u64,
    freq: u32,
    length: u32,
) -> bool {
    let Some(extra) = u64::from(freq).checked_sub(1) else {
        return false;
    };
    // The first 1024 tags cover all native norms and four frequency classes.
    // Store exact lengths separately when the native norm is lossy.
    let norm = quantize_doc_length(length);
    let class = extra.min(3);
    let tag = if dequantize_doc_length(norm) == length {
        (class << 8) | u64::from(norm)
    } else {
        1024 + (u64::from(length) << 2) + class
    };
    let fields = [row.wrapping_sub(previous), tag, extra - class];
    let fields = &fields[..2 + usize::from(class == 3)];
    let bytes = fields
        .iter()
        .copied()
        .map(encoded_len_varint)
        .sum::<usize>();
    if rows.len() + bytes > budget {
        return false;
    }
    for &field in fields {
        encode_varint(field, rows);
    }
    true
}

fn decode_row(rows: &mut &[u8], previous: u64) -> Result<(u64, u32, u32)> {
    let invalid = || Error::index("invalid cached single-term FTS row");
    let mut next = || decode_varint(rows).map_err(|_| invalid());
    let row = previous.wrapping_add(next()?);
    let tag = next()?;
    let (length, class) = if tag < 1024 {
        (dequantize_doc_length(tag as u8), tag >> 8)
    } else {
        (
            u32::try_from((tag - 1024) >> 2).map_err(|_| invalid())?,
            tag & 3,
        )
    };
    let freq = if class == 3 {
        u32::try_from(next()?)
            .ok()
            .and_then(|extra| extra.checked_add(4))
            .ok_or_else(invalid)?
    } else {
        class as u32 + 1
    };
    Ok((row, freq, length))
}

// The native iterator assumes complete blocks. Never publish a partial projection.
fn decode_rows(posting: &PostingList, df: usize) -> Result<(Vec<DocId>, Vec<u32>)> {
    let (ids, freqs): (Vec<_>, Vec<_>) =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            posting
                .iter()
                .take(df + 1)
                .map(|(id, freq, _)| (DocId::new(id as u32), freq))
                .unzip()
        }))
        .map_err(|_| Error::index("incomplete single-term FTS posting block"))?;
    if ids.len() != df || ids.windows(2).any(|w| w[0] >= w[1]) || freqs.contains(&0) {
        return Err(Error::index("invalid single-term FTS postings"));
    }
    Ok((ids, freqs))
}

impl SingleTermRows {
    pub(super) async fn try_new(
        index: &InvertedIndex,
        term: &str,
        metrics: &dyn MetricsCollector,
        max_bytes: usize,
    ) -> Result<Option<Self>> {
        if max_bytes < MIN_ROW_BYTES + size_of::<u16>()
            || !index.supports_wand_exactness_certificate()
            || index.params().get_document_granularity() != DocumentGranularity::Row
            || !index.deleted_fragments().is_empty()
        {
            return Ok(None);
        }

        // Bound the whole segment before fetching any postings or document columns.
        let max_rows = MAX_ROWS.min(max_bytes / MIN_ROW_BYTES);
        let mut total = 0;
        let mut parts = Vec::new();
        for part in &index.partitions {
            let Some(docs) = part.docs.modern() else {
                return Ok(None);
            };
            if docs.has_remapping()
                || docs.coordinate_rank() != 0
                || !index.store.is_same_storage_binding(part.store.as_ref())
            {
                return Ok(None);
            }
            let Some(id) = part.tokens.get(term) else {
                continue;
            };
            let reader = &part.inverted_list;
            if id as usize >= reader.len() {
                return Err(Error::index("FTS token id outside posting metadata"));
            }
            let df = reader.posting_len_for_token(id, Some(metrics)).await?;
            if df > max_rows - total {
                return Ok(None);
            }
            if df > 0 {
                total += df;
                parts.push((part, docs, id, df));
            }
        }
        let budget = max_bytes.saturating_sub(parts.len() * size_of::<u16>());
        if total == 0 || total * MIN_ROW_BYTES > budget {
            return Ok(None);
        }

        let mut rows = Vec::with_capacity(budget.min(total * 20));
        let mut ends = Vec::with_capacity(parts.len());
        let mut count = 0u16;
        // Async open order must not decide ties at the segment cutoff.
        parts.sort_unstable_by_key(|(part, ..)| part.id());
        for (part, docs, id, df) in parts {
            let posting = part
                .inverted_list
                .posting_list_with_policy(id, false, metrics, PostingReadPolicy::CacheAwareExact)
                .await?;
            if !posting.has_impacts() {
                return Ok(None);
            }
            let (ids, freqs) = decode_rows(&posting, df)?;
            // Match native search's full token-count validation, even for a sparse term.
            let lengths = docs.lengths().await?;
            let addresses = docs.resolve_addresses(&ids).await?;
            let mut previous = 0;
            for ((id, row), freq) in ids.into_iter().zip(addresses).zip(freqs) {
                if !encode_row(&mut rows, budget, previous, row, freq, lengths.scoring(id)) {
                    return Ok(None);
                }
                previous = row;
                count += 1;
            }
            ends.push(count);
        }
        if usize::from(count) != total {
            return Err(Error::index(
                "incomplete single-term FTS document projection",
            ));
        }
        Ok(Some(Self {
            rows: rows.into_boxed_slice(),
            ends: ends.into_boxed_slice(),
        }))
    }

    pub(super) fn addresses(&self) -> Result<Vec<u64>> {
        let mut bytes = self.rows.as_ref();
        let mut ids = Vec::with_capacity(self.ends.last().copied().unwrap_or(0) as usize);
        for &end in &self.ends {
            let mut previous = 0;
            for _ in ids.len()..end as usize {
                previous = decode_row(&mut bytes, previous)?.0;
                ids.push(previous);
            }
        }
        if !bytes.is_empty() {
            return Err(Error::index("trailing cached single-term FTS bytes"));
        }
        Ok(ids)
    }

    pub(super) fn score(
        &self,
        term: &str,
        global: &MemBM25Scorer,
        mask: &RowAddrMask,
        limit: usize,
    ) -> Result<Vec<ScoredDoc>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let idf = global.query_weight(term);
        let mut ranked = BinaryHeap::new();
        let mut rows = self.rows.as_ref();
        let mut start = 0;
        for &end in &self.ends {
            let count = end as usize - start;
            start = end as usize;
            let mut local = TopKCollector::new(limit, count);
            let mut previous = 0;
            for ordinal in 0..count {
                let (row, freq, length) = decode_row(&mut rows, previous)?;
                previous = row;
                if row == RowAddress::TOMBSTONE_ROW || !mask.selected(row) {
                    continue;
                }
                let score = idf * global.doc_weight(freq, length);
                if !score.is_finite() {
                    return Err(Error::index("non-finite single-term FTS score"));
                }
                if score > 0.0 {
                    local.insert(
                        ScoredDoc::new(row, score),
                        length,
                        ordinal as u64,
                        std::iter::empty(),
                    )?;
                }
            }
            // The segment heap receives the partition heap's iteration order, including ties.
            for doc in local.into_scored_docs() {
                push_scored_key(&mut ranked, limit, doc.row_id, doc.score.0);
            }
        }
        if !rows.is_empty() {
            return Err(Error::index("trailing cached single-term FTS bytes"));
        }
        Ok(ranked
            .into_sorted_vec()
            .into_iter()
            .map(|Reverse(doc)| doc)
            .collect())
    }

    pub(super) fn heap_bytes(&self) -> usize {
        std::mem::size_of_val(self.rows.as_ref()) + std::mem::size_of_val(self.ends.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scalar::inverted::document_tokenizer::DocType;
    use crate::scalar::lance_format::LanceIndexStore;
    use lance_io::object_store::ObjectStore;

    #[test]
    fn packed_norms_preserve_exact_scoring_lengths() -> Result<()> {
        for length in [
            0,
            17,
            127,
            128,
            129,
            1024,
            1025,
            16_384,
            16_385,
            262_144,
            u32::MAX,
        ] {
            let mut bytes = Vec::new();
            assert!(encode_row(&mut bytes, 20, 0, 7, 1, length));
            if length == 128 {
                assert_eq!(bytes.len(), 2);
            }
            if matches!(length, 1024 | 16_384) {
                assert_eq!(bytes.len(), 2);
                assert!(bytes.len() < 2 + encoded_len_varint(u64::from(length)));
            }
            let mut input = bytes.as_slice();
            assert_eq!(decode_row(&mut input, 0)?, (7, 1, length));
            assert!(input.is_empty());
        }
        let mut invalid = vec![7];
        encode_varint((u64::from(u32::MAX) + 257) << 2, &mut invalid);
        assert!(decode_row(&mut invalid.as_slice(), 0).is_err());
        for extra in [u64::from(u32::MAX) - 3, u64::MAX] {
            let mut invalid = vec![7];
            encode_varint(3 << 8, &mut invalid);
            encode_varint(extra, &mut invalid);
            assert!(decode_row(&mut invalid.as_slice(), 0).is_err());
        }
        Ok(())
    }

    #[test]
    fn cached_addresses_reset_deltas_at_each_partition() -> Result<()> {
        let mut rows = Vec::new();
        for (previous, row) in [(0, 27), (27, 5), (0, 8)] {
            assert!(encode_row(&mut rows, 64, previous, row, 1, 1));
        }
        let mut cached = SingleTermRows {
            rows: rows.into_boxed_slice(),
            ends: Box::new([2, 3]),
        };
        assert_eq!(cached.addresses()?, [27, 5, 8]);
        cached.ends[1] = 2;
        assert!(cached.addresses().is_err());
        cached.ends[1] = 4;
        assert!(cached.addresses().is_err());
        Ok(())
    }

    #[test]
    fn common_frequencies_share_the_length_tag() -> Result<()> {
        for (length, sizes) in [(128, [2, 3, 3, 4, 4, 8]), (129, [3, 3, 3, 4, 4, 8])] {
            for (freq, expected) in [1, 2, 3, 4, 5, u32::MAX].into_iter().zip(sizes) {
                let mut bytes = Vec::new();
                assert!(encode_row(&mut bytes, 20, 0, 1, freq, length));
                assert_eq!(bytes.len(), expected);
                let mut input = bytes.as_slice();
                assert_eq!(decode_row(&mut input, 0)?, (1, freq, length));
                assert!(input.is_empty());
            }
        }
        Ok(())
    }

    #[test]
    fn nearby_rows_cross_varint_boundaries_and_round_trip_in_either_order() -> Result<()> {
        for (prev, row) in [(127, 128), (16383, 16384), (u64::MAX, 0)] {
            let mut bytes = Vec::new();
            assert!(encode_row(&mut bytes, 2, prev, row, 1, 1));
            assert!(encode_row(&mut bytes, 13, row, prev, 1, 1));
            let mut input = bytes.as_slice();
            assert_eq!(decode_row(&mut input, prev)?, (row, 1, 1));
            assert_eq!(decode_row(&mut input, row)?, (prev, 1, 1));
            assert!(input.is_empty());
        }
        Ok(())
    }

    #[test]
    fn packed_rows_keep_full_width_values() -> Result<()> {
        let mut bytes = Vec::new();
        assert!(!encode_row(&mut bytes, 20, 0, 7, 0, 17));
        assert!(!encode_row(&mut bytes, 19, 0, u64::MAX, u32::MAX, u32::MAX));
        assert!(bytes.is_empty());
        assert!(encode_row(&mut bytes, 20, 0, u64::MAX, u32::MAX, u32::MAX));
        assert_eq!(bytes.len(), 20);
        assert!(decode_row(&mut &bytes[..19], 0).is_err());
        let mut input = bytes.as_slice();
        assert_eq!(decode_row(&mut input, 0)?, (u64::MAX, u32::MAX, u32::MAX));
        assert!(input.is_empty());
        Ok(())
    }

    #[test]
    fn projection_requires_complete_blocks() -> Result<()> {
        for count in [256u32, 257] {
            let mut builder = PostingListBuilder::new_with_block_size(false, 256);
            for id in 0..count {
                builder.add(id, PositionRecorder::Count(1));
            }
            let batch = builder.to_batch(vec![1.0; count.div_ceil(256) as usize])?;
            let mut posting = PostingList::from_batch(&batch, Some(1.0), Some(count))?;
            let df = count as usize;
            assert_eq!(decode_rows(&posting, df)?.0.len(), df);
            let PostingList::Compressed(list) = &mut posting else {
                panic!("expected compressed postings")
            };
            list.blocks = LargeBinaryArray::from_iter_values((0..list.blocks.len()).map(|i| {
                let bytes = list.blocks.value(i);
                if i == 0 {
                    &bytes[..bytes.len() - 1]
                } else {
                    bytes
                }
            }));
            assert!(decode_rows(&posting, df).is_err());
        }
        Ok(())
    }

    async fn fixture(count: u64, addresses: &[u64]) -> Result<Arc<InvertedIndex>> {
        fixture_with_stats(count, addresses, |_, doc| {
            let freqs = [1, 1, 1, 3, 2, 2, 2, 4];
            (freqs[doc % freqs.len()], 103 + doc as u32 % 2)
        })
        .await
    }

    async fn fixture_with_stats(
        count: u64,
        addresses: &[u64],
        stats: impl Fn(u64, usize) -> (u32, u32),
    ) -> Result<Arc<InvertedIndex>> {
        let cache = Arc::new(LanceCache::no_cache());
        let store = Arc::new(LanceIndexStore::new(
            Arc::new(ObjectStore::memory()),
            "single".into(),
            cache.clone(),
        ));
        let format = TokenSetFormat::Fst;
        let params = InvertedIndexParams::default()
            .with_position(false)
            .block_size(256)?;
        for part in 0..count {
            let mut builder = InnerBuilder::new_with_block_size(part, false, format, 256);
            builder.tokens.get_or_add("spruce");
            let mut posting = PostingListBuilder::new_with_block_size(false, 256);
            for (doc, &address) in addresses.iter().enumerate() {
                let (freq, length) = stats(part, doc);
                posting.add(doc as u32, PositionRecorder::Count(freq));
                builder.docs.append(part * 100 + address, length);
            }
            builder.posting_lists.push(posting);
            builder.write(store.as_ref()).await?;
        }
        let mut metadata = store
            .new_index_file(METADATA_FILE, Arc::new(Schema::empty()))
            .await?;
        metadata
            .finish_with_metadata(HashMap::from([
                (
                    "partitions".into(),
                    serde_json::to_string(&(0..count).collect::<Vec<_>>())?,
                ),
                ("params".into(), serde_json::to_string(&params)?),
                (TOKEN_SET_FORMAT_KEY.into(), format.to_string()),
                (FTS_FORMAT_VERSION_KEY.into(), "3".into()),
                (POSTING_BLOCK_SIZE_KEY.into(), "256".into()),
            ]))
            .await?;
        InvertedIndex::load(store, None, &cache).await
    }

    async fn native(
        index: &InvertedIndex,
        global: &MemBM25Scorer,
        limit: usize,
    ) -> Result<Vec<ScoredDoc>> {
        index
            .bm25_search_documents(
                Arc::new(Tokens::new(vec!["spruce".into()], DocType::Text)),
                Arc::new(FtsSearchParams::new().with_limit(Some(limit))),
                Operator::Or,
                Arc::new(NoFilter),
                Arc::new(NoOpMetricsCollector),
                Some(global),
            )
            .await
    }

    fn hits(docs: Vec<ScoredDoc>) -> Vec<(u64, u32)> {
        docs.into_iter()
            .map(|d| (d.row_id, d.score.0.to_bits()))
            .collect()
    }

    #[tokio::test]
    async fn native_cutoff_ties_survive_reversed_partitions_and_chunks() -> Result<()> {
        // Three default chunks, with one identical best score per partition.
        let mut index = fixture(33, &[0, 1, 2, 3, 4, 5, 6, 7]).await?;
        let global = MemBM25Scorer::new(40_000, 350, HashMap::from([("spruce".into(), 264)]));
        let projected = SingleTermRows::try_new(&index, "spruce", &NoOpMetricsCollector, 4096)
            .await?
            .unwrap();
        let cache = LanceCache::no_cache();
        // The per-entry budget is only 512 bytes, below the minimum for 264 hits.
        let rows = LanceCache::with_capacity(32 * 1024);
        for limit in [1, 17, 64] {
            let expected = hits(native(&index, &global, limit).await?);
            assert_eq!(expected.len(), limit);
            if limit == 1 {
                assert_eq!(expected[0].0, 7);
            }
            Arc::get_mut(&mut index).unwrap().partitions.reverse();
            assert_eq!(hits(native(&index, &global, limit).await?), expected);
            let scored = projected.score("spruce", &global, &RowAddrMask::default(), limit)?;
            assert_eq!(hits(scored), expected);
            let fallback = InvertedIndex::search_single_term_segment(
                index.store.clone(),
                &cache,
                &cache,
                &rows,
                Arc::new(Tokens::new(vec!["spruce".into()], DocType::Text)),
                None,
                limit,
                Arc::new(NoFilter),
                Arc::new(NoOpMetricsCollector),
                &global,
            )
            .await?;
            assert_eq!(hits(fallback), expected);
        }
        assert_eq!(rows.size_bytes().await, 0);
        Ok(())
    }

    #[tokio::test]
    async fn projection_matches_native_cutoff_after_a_partition_raises_the_floor() -> Result<()> {
        for other in [1, 16] {
            // Only one frequency-4 hit fits. Pruning the lower scores in the
            // competing partition changes which tied hit its heap emits first.
            let index = fixture_with_stats(17, &[0, 1, 2, 3], |part, doc| {
                let freqs = match part {
                    0 => [2, 5, 5, 5],
                    id if id == other => [2, 4, 4, 1],
                    _ => [1; 4],
                };
                (freqs[doc], 100)
            })
            .await?;
            let global = MemBM25Scorer::new(10_000, 100, HashMap::from([("spruce".into(), 68)]));
            let rows = SingleTermRows::try_new(&index, "spruce", &NoOpMetricsCollector, 4096)
                .await?
                .unwrap();
            let expected = hits(native(&index, &global, 4).await?);
            assert_eq!(expected.len(), 4);
            assert_eq!(expected[3].0 / 100, other);
            assert!(matches!(expected[3].0 % 100, 1 | 2));
            let scored = rows.score("spruce", &global, &RowAddrMask::default(), 4)?;
            assert_eq!(hits(scored), expected);
        }
        Ok(())
    }

    #[tokio::test]
    async fn rescoring_keeps_native_quantization_and_tie_order() -> Result<()> {
        let addresses = [7, 1 << 63, 2, (21 << 32) + 9, 63, 33, 1 << 40, 11];
        let index = fixture(1, &addresses).await?;
        let rows = SingleTermRows::try_new(&index, "spruce", &NoOpMetricsCollector, usize::MAX)
            .await?
            .unwrap();
        let size = rows.heap_bytes();
        assert!(size > 8 * MIN_ROW_BYTES + 2);
        for (budget, fits) in [(size - 1, false), (size, true)] {
            assert_eq!(
                SingleTermRows::try_new(&index, "spruce", &NoOpMetricsCollector, budget)
                    .await?
                    .is_some(),
                fits
            );
        }
        for total in [1300, 17000] {
            let global = MemBM25Scorer::new(total, 20, HashMap::from([("spruce".into(), 9)]));
            for limit in [1, 4, 6, 8] {
                let got = rows.score("spruce", &global, &RowAddrMask::default(), limit)?;
                assert_eq!(hits(got), hits(native(&index, &global, limit).await?));
            }
            // Skipped addresses still contribute to decoding their successors.
            let mask = RowAddrMask::from_block([addresses[1], addresses[6]].into_iter().collect());
            let mut got = hits(rows.score("spruce", &global, &mask, 8)?);
            let mut expected = hits(native(&index, &global, 8).await?);
            expected.retain(|(row, _)| mask.selected(*row));
            got.sort_unstable();
            expected.sort_unstable();
            assert_eq!(got, expected);
        }
        Ok(())
    }

    #[tokio::test]
    async fn oversized_encoding_returns_native_scores_without_caching_a_prefix() -> Result<()> {
        let addresses = (0..256u64).map(|i| i << 32).collect::<Vec<_>>();
        let index = fixture(1, &addresses).await?;
        let global = MemBM25Scorer::new(30_000, 300, HashMap::from([("spruce".into(), 256)]));
        let expected = native(&index, &global, addresses.len()).await?;
        let cache = LanceCache::no_cache();
        // The minimum footprint fits, but the changing high bits exceed 1 KiB.
        let rows = LanceCache::with_capacity(64 * 1024);
        let got = InvertedIndex::search_single_term_segment(
            index.store.clone(),
            &cache,
            &cache,
            &rows,
            Arc::new(Tokens::new(vec!["spruce".into()], DocType::Text)),
            None,
            addresses.len(),
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            &global,
        )
        .await?;
        assert_eq!(expected.len(), addresses.len());
        assert_eq!(got, expected);
        assert_eq!(rows.size_bytes().await, 0);
        Ok(())
    }

    #[tokio::test]
    async fn unit_frequencies_fit_the_exact_minimum_budget() -> Result<()> {
        for (count, bytes) in [(1, 4), (3, 8)] {
            let index = fixture(1, &[0, 1, 2][..count]).await?;
            for budget in [bytes - 1, bytes] {
                let rows = SingleTermRows::try_new(&index, "spruce", &NoOpMetricsCollector, budget)
                    .await?;
                assert_eq!(
                    rows.as_ref().map(SingleTermRows::heap_bytes),
                    (budget == bytes).then_some(bytes)
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn row_limit_applies_even_to_dense_postings() -> Result<()> {
        let addresses = (0..=MAX_ROWS as u64).collect::<Vec<_>>();
        for count in [MAX_ROWS, MAX_ROWS + 1] {
            let index = fixture(1, &addresses[..count]).await?;
            let budget = (8 << 20) / 64;
            let result =
                SingleTermRows::try_new(&index, "spruce", &NoOpMetricsCollector, budget).await?;
            assert_eq!(result.is_some(), count == MAX_ROWS);
            if let Some(rows) = result {
                assert!(rows.heap_bytes() <= budget);
                assert_eq!(&*rows.ends, &[MAX_ROWS as u16]);
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn bounds_all_partitions_and_reapplies_visibility() -> Result<()> {
        let mut index = fixture(2, &[0, 1, 2, 3, 4, 5, 6, 7]).await?;
        // Per partition, only the last of eight rows needs a separate frequency.
        let size = 2 * (3 * 2 + 4 * 3 + 4 + size_of::<u16>());
        assert!(
            SingleTermRows::try_new(&index, "spruce", &NoOpMetricsCollector, size - 1)
                .await?
                .is_none()
        );
        let rows = SingleTermRows::try_new(&index, "spruce", &NoOpMetricsCollector, size)
            .await?
            .unwrap();
        assert_eq!(rows.heap_bytes(), size);
        let global = MemBM25Scorer::new(2500, 25, HashMap::from([("spruce".into(), 16)]));
        let got = rows.score("spruce", &global, &RowAddrMask::default(), 5)?;
        let scores =
            |hits: &[ScoredDoc]| hits.iter().map(|d| d.score.0.to_bits()).collect::<Vec<_>>();
        assert_eq!(scores(&got), scores(&native(&index, &global, 5).await?));
        let mask = RowAddrMask::from_block([7u64, 107].into_iter().collect());
        let filtered = rows.score("spruce", &global, &mask, 5)?;
        assert_eq!(filtered.len(), 5);
        assert!(filtered.iter().all(|d| mask.selected(d.row_id)));
        assert!(filtered[0].score < got[0].score);
        // The order of completed reads must not select the winner of a cutoff tie.
        Arc::get_mut(&mut index).unwrap().partitions.reverse();
        let reversed = SingleTermRows::try_new(&index, "spruce", &NoOpMetricsCollector, size)
            .await?
            .unwrap();
        for limit in [1, 5, 16] {
            let mask = RowAddrMask::default();
            let expected = rows.score("spruce", &global, &mask, limit)?;
            let actual = reversed.score("spruce", &global, &mask, limit)?;
            assert_eq!(actual, expected);
            if limit == 1 {
                assert_eq!(actual[0].row_id, 7);
            }
        }
        Ok(())
    }
}
