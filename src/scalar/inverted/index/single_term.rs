// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright The Lance Authors

use super::*;

/// Complete, unfiltered postings in partition-local DocId order.
pub(super) struct SingleTermRows {
    rows: Box<[(u64, u32, u32)]>,
    ends: Box<[u16]>,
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
        max_rows: usize,
    ) -> Result<Option<Self>> {
        if max_rows == 0
            || !index.supports_wand_exactness_certificate()
            || index.params().get_document_granularity() != DocumentGranularity::Row
            || !index.deleted_fragments().is_empty()
        {
            return Ok(None);
        }

        // Bound the whole segment before fetching any postings or document columns.
        let max_rows = max_rows.min(8192);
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
                parts.push((reader, docs, id, df));
            }
        }
        if total == 0 {
            return Ok(None);
        }

        let mut rows = Vec::with_capacity(total);
        let mut ends = Vec::with_capacity(parts.len());
        for (reader, docs, id, df) in parts {
            let posting = reader
                .posting_list_with_policy(id, false, metrics, PostingReadPolicy::CacheAwareExact)
                .await?;
            if !posting.has_impacts() {
                return Ok(None);
            }
            let (ids, freqs) = decode_rows(&posting, df)?;
            // Match native search's full token-count validation, even for a sparse term.
            let lengths = docs.lengths().await?;
            let addresses = docs.resolve_addresses(&ids).await?;
            for ((id, row), freq) in ids.into_iter().zip(addresses).zip(freqs) {
                rows.push((row, freq, lengths.scoring(id)));
            }
            ends.push(rows.len() as u16);
        }
        if rows.len() != total {
            return Err(Error::index(
                "incomplete single-term FTS document projection",
            ));
        }
        Ok(Some(Self {
            rows: rows.into_boxed_slice(),
            ends: ends.into_boxed_slice(),
        }))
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
        let mut floor = 0.0;
        let mut start = 0;
        for &end in &self.ends {
            let part = &self.rows[start..end as usize];
            start = end as usize;
            let mut local = TopKCollector::new(limit, part.len());
            for (ordinal, &(row, freq, length)) in part.iter().enumerate() {
                if row == RowAddress::TOMBSTONE_ROW || !mask.selected(row) {
                    continue;
                }
                let score = idf * global.doc_weight(freq, length);
                if !score.is_finite() {
                    return Err(Error::index("non-finite single-term FTS score"));
                }
                if score > floor {
                    local.insert(
                        ScoredDoc::new(row, score),
                        length,
                        ordinal as u64,
                        std::iter::empty(),
                    )?;
                }
            }
            if let Some(kth) = local.kth_score_if_full() {
                floor = kth;
            }
            // The segment heap receives the partition heap's iteration order, including ties.
            for doc in local.into_scored_docs() {
                push_scored_key(&mut ranked, limit, doc.row_id, doc.score.0);
            }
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

    async fn fixture(count: u64) -> Result<Arc<InvertedIndex>> {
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
            for (doc, freq) in [1, 1, 1, 3, 2, 2, 2, 4].into_iter().enumerate() {
                posting.add(doc as u32, PositionRecorder::Count(freq));
                builder
                    .docs
                    .append(part * 100 + doc as u64, 103 + doc as u32 % 2);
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

    #[tokio::test]
    async fn rescoring_keeps_native_quantization_and_tie_order() -> Result<()> {
        let index = fixture(1).await?;
        let rows = SingleTermRows::try_new(&index, "spruce", &NoOpMetricsCollector, 8)
            .await?
            .unwrap();
        assert_eq!(rows.heap_bytes(), 8 * 16 + 2);
        let hits = |docs: Vec<ScoredDoc>| {
            docs.into_iter()
                .map(|d| (d.row_id, d.score.0.to_bits()))
                .collect::<Vec<_>>()
        };
        for total in [1300, 17000] {
            let global = MemBM25Scorer::new(total, 20, HashMap::from([("spruce".into(), 9)]));
            for limit in [1, 4, 6, 8] {
                let got = rows.score("spruce", &global, &RowAddrMask::default(), limit)?;
                assert_eq!(hits(got), hits(native(&index, &global, limit).await?));
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn bounds_all_partitions_and_reapplies_visibility() -> Result<()> {
        let index = fixture(2).await?;
        assert!(
            SingleTermRows::try_new(&index, "spruce", &NoOpMetricsCollector, 15)
                .await?
                .is_none()
        );
        let rows = SingleTermRows::try_new(&index, "spruce", &NoOpMetricsCollector, 16)
            .await?
            .unwrap();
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
        Ok(())
    }
}
