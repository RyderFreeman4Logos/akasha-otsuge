// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright The Lance Authors

use super::*;
use crate::scalar::inverted::InvertedIndexPlugin;
use crate::scalar::registry::ScalarIndexPlugin;
use lance_core::utils::testing::{ProxyObjectStore, ProxyObjectStorePolicy};
use lance_io::object_store::WrappingObjectStore;
use object_store::list::PaginatedListStore;

#[derive(Debug, Default)]
struct RequestWrapper {
    policy: Arc<std::sync::Mutex<ProxyObjectStorePolicy>>,
}

impl WrappingObjectStore for RequestWrapper {
    fn wrap(
        &self,
        _store_prefix: &str,
        original: Arc<dyn object_store::ObjectStore>,
    ) -> Arc<dyn object_store::ObjectStore> {
        Arc::new(ProxyObjectStore::new(original, self.policy.clone()))
    }

    fn wrap_paginated(
        &self,
        _store_prefix: &str,
        _original: Arc<dyn PaginatedListStore>,
    ) -> Option<Arc<dyn PaginatedListStore>> {
        None
    }
}

#[tokio::test]
async fn test_request_wrappers_preserve_prewarmed_index_state() {
    let object_store = ObjectStore::memory();
    let directory = object_store::path::Path::from("index");
    let metadata_cache = Arc::new(LanceCache::with_capacity(1024 * 1024));
    let store = Arc::new(LanceIndexStore::new(
        Arc::new(object_store.clone()),
        directory.clone(),
        metadata_cache.clone(),
    ));
    write_pair_partition(&store, 0, &[("alpha", "beta", 0)]).await;
    write_pair_partition(&store, 1 << 32, &[("alpha", "gamma", 1 << 32)]).await;
    write_test_metadata(&store, vec![0, 1 << 32], InvertedIndexParams::default()).await;
    let cache = LanceCache::with_capacity(1024 * 1024);
    let terms = vec!["alpha".to_owned(), "beta".to_owned()];
    let mut first = None;
    for request in 0..3 {
        let mut wrapped = object_store.clone();
        let wrapper = RequestWrapper::default();
        let requests = Arc::new(AtomicU32::new(0));
        let counted_requests = requests.clone();
        wrapper.policy.lock().unwrap().set_before_policy(
            "count_request_io",
            Arc::new(move |_, _| {
                counted_requests.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }),
        );
        wrapped.apply_wrapper(&wrapper);
        let request_store: Arc<dyn IndexStore> = Arc::new(LanceIndexStore::new(
            Arc::new(wrapped),
            directory.clone(),
            metadata_cache.clone(),
        ));
        let load_store = request_store.clone();
        let load_cache = cache.clone();
        let index = InvertedIndexPlugin
            .get_or_insert_in_cache(
                request_store.clone(),
                None,
                &cache,
                async move {
                    Ok(InvertedIndex::load(load_store, None, &load_cache).await?
                        as Arc<dyn ScalarIndex>)
                }
                .boxed(),
            )
            .await
            .unwrap();
        let inverted = index.as_any().downcast_ref::<InvertedIndex>().unwrap();
        assert!(request_store.is_same_storage_binding(inverted.store.as_ref()));
        if request == 0 {
            inverted.prewarm().await.unwrap();
            first = Some(index.clone());
        } else {
            assert_eq!(
                requests.load(Ordering::Relaxed),
                0,
                "a prewarmed request must not reopen partition files, even without file sizes"
            );
            assert!(!Arc::ptr_eq(first.as_ref().unwrap(), &index));
            assert!(
                first
                    .as_ref()
                    .unwrap()
                    .as_any()
                    .downcast_ref::<InvertedIndex>()
                    .unwrap()
                    .shares_prewarm_state(inverted)
            );
            assert!(
                inverted.corpus_stats.initialized(),
                "request {request} discarded immutable prewarmed corpus statistics"
            );
        }
        assert!(inverted.prewarmed_query_state_ready(false));
        assert_eq!(
            inverted
                .bm25_stats_for_terms_if_loaded(&terms)
                .unwrap()
                .map(|loaded| loaded.stats),
            Some((4, 2, vec![2, 1]))
        );
    }
    let independently_loaded = InvertedIndex::load(store, None, &cache).await.unwrap();
    assert!(
        !first
            .unwrap()
            .as_any()
            .downcast_ref::<InvertedIndex>()
            .unwrap()
            .shares_prewarm_state(&independently_loaded),
        "loading the same index into a new container must not claim shared prewarm state"
    );
}

#[tokio::test]
async fn test_deferred_posting_reader_retries_current_credentials_and_validates_metadata() {
    let object_store = ObjectStore::memory();
    let metadata_cache = Arc::new(LanceCache::with_capacity(1024 * 1024));
    let store = Arc::new(LanceIndexStore::new(
        Arc::new(object_store.clone()),
        "index".into(),
        metadata_cache.clone(),
    ));
    write_pair_partition(&store, 0, &[("alpha", "beta", 0)]).await;
    let index = load_test_index(store, vec![0]).await;
    let wrapper = RequestWrapper::default();
    let revoked = Arc::new(AtomicBool::new(true));
    let requests = Arc::new(AtomicU32::new(0));
    let policy_revoked = revoked.clone();
    let policy_requests = requests.clone();
    wrapper.policy.lock().unwrap().set_before_policy(
        "credentials",
        Arc::new(move |_, _| {
            policy_requests.fetch_add(1, Ordering::Relaxed);
            if policy_revoked.load(Ordering::Relaxed) {
                Err(Error::io("request credentials revoked"))
            } else {
                Ok(())
            }
        }),
    );
    let mut wrapped = object_store;
    wrapped.apply_wrapper(&wrapper);
    let store = Arc::new(LanceIndexStore::new(
        Arc::new(wrapped),
        "index".into(),
        metadata_cache,
    ));
    let rebound = index.with_store(store, None).unwrap().unwrap();
    assert_eq!(requests.load(Ordering::Relaxed), 0);
    let reader = &rebound.partitions[0].inverted_list.reader;
    let Err(error) = reader.get().await else {
        panic!("revoked credentials must fail when the request needs a reader");
    };
    assert!(matches!(error, Error::IO { .. }), "{error:?}");
    assert!(error.to_string().contains("request credentials revoked"));
    revoked.store(false, Ordering::Relaxed);
    let readers = futures::future::try_join_all((0..8).map(|_| reader.get()))
        .await
        .unwrap();
    assert!(readers.iter().all(|reader| Arc::ptr_eq(reader, readers[0])));
    assert!(requests.load(Ordering::Relaxed) > 0);

    let changed_store = Arc::new(LanceIndexStore::new(
        ObjectStore::memory().into(),
        "index".into(),
        Arc::new(LanceCache::no_cache()),
    ));
    let mut writer = changed_store
        .new_index_file(&posting_file_path(0), Arc::new(Schema::empty()))
        .await
        .unwrap();
    writer.finish().await.unwrap();
    let changed = rebound.with_store(changed_store, None).unwrap().unwrap();
    let Err(error) = changed.partitions[0].inverted_list.reader.get().await else {
        panic!("changed posting metadata must be rejected before reading data");
    };
    assert!(matches!(error, Error::Index { .. }), "{error:?}");
    assert!(
        error
            .to_string()
            .contains("changed while reopening an immutable index")
    );
}

// Enough distinct tokens that `write_posting_lists` emits several posting-list
// batches (the default batch size is 256 rows), exercising the restructured
// producer and async send path.
const MANY_BATCH_TOKENS: u64 = 1000;
const MANY_BATCH_ROW_ID_BASE: u64 = 1000;

// Writes a single partition whose posting lists span many output batches. Each
// token `tok{i:05}` maps to row id `MANY_BATCH_ROW_ID_BASE + i`.
async fn write_partition_spanning_many_batches(store: &dyn IndexStore) {
    let mut builder = InnerBuilder::new(0, false, TokenSetFormat::default());
    for i in 0..MANY_BATCH_TOKENS {
        // Zero-padded so tokens are inserted in sorted order, as the set expects.
        builder.tokens.get_or_add(&format!("tok{i:05}"));
        let doc_id = builder.docs.append(MANY_BATCH_ROW_ID_BASE + i, 1);
        let mut posting_list = PostingListBuilder::new(false);
        posting_list.add(doc_id, PositionRecorder::Count(1));
        builder.posting_lists.push(posting_list);
    }
    builder
        .write(store)
        .await
        .expect("writing posting lists should succeed");
}

// Correctness guard for the restructured posting-list writer. The producer now
// builds each batch in its own `spawn_cpu` call, handing the builder and the
// remaining posting lists back out so state (the cross-batch cache-group
// accumulator) is preserved, and dispatches with an async `send().await`. This
// verifies that path over many batches by checking representative tokens after
// they cross the producer/consumer boundary.
//
// Note: this does not reproduce the single-thread-pool deadlock the async send
// fixes -- that requires a 1-thread CPU pool (a process-global singleton) plus
// ~8MB of buffered posting data to trigger a consumer-side encoder flush, which
// is impractical as a lightweight unit test.
#[tokio::test]
async fn test_write_many_posting_list_batches_preserves_all_batches() {
    let tmpdir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        tmpdir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));

    write_partition_spanning_many_batches(store.as_ref()).await;

    write_test_metadata(&store, vec![0], InvertedIndexParams::default()).await;
    let cache = Arc::new(LanceCache::with_capacity(4096));
    let index = InvertedIndex::load(store.clone(), None, cache.as_ref())
        .await
        .unwrap();

    // Probe tokens from the first, a middle, and the last batch to confirm they
    // remain queryable after crossing the producer/consumer boundary.
    for token_idx in [0u64, MANY_BATCH_TOKENS / 2, MANY_BATCH_TOKENS - 1] {
        let tokens = Arc::new(Tokens::new(
            vec![format!("tok{token_idx:05}")],
            DocType::Text,
        ));
        let params = Arc::new(FtsSearchParams::new().with_limit(Some(10)));
        let (row_ids, _) = index
            .bm25_search(
                tokens,
                params,
                Operator::Or,
                Arc::new(NoFilter),
                Arc::new(NoOpMetricsCollector),
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            row_ids,
            vec![MANY_BATCH_ROW_ID_BASE + token_idx],
            "token tok{token_idx:05} should map to its single document"
        );
    }
}

#[tokio::test]
async fn test_and_query_skips_partition_missing_required_term() {
    let tmpdir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        tmpdir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));

    let mut builder0 = InnerBuilder::new(0, false, TokenSetFormat::default());
    builder0.tokens.get_or_add("alpha");
    builder0.posting_lists.push(PostingListBuilder::new(false));
    builder0.posting_lists[0].add(0, PositionRecorder::Count(1));
    builder0.docs.append(100, 1);
    builder0.write(store.as_ref()).await.unwrap();

    let mut builder1 = InnerBuilder::new(1, false, TokenSetFormat::default());
    builder1.tokens.get_or_add("alpha");
    builder1.tokens.get_or_add("beta");
    builder1.posting_lists.push(PostingListBuilder::new(false));
    builder1.posting_lists.push(PostingListBuilder::new(false));
    builder1.posting_lists[0].add(0, PositionRecorder::Count(1));
    builder1.posting_lists[1].add(0, PositionRecorder::Count(1));
    builder1.docs.append(200, 2);
    builder1.write(store.as_ref()).await.unwrap();

    write_test_metadata(&store, vec![0, 1], InvertedIndexParams::default()).await;
    let cache = Arc::new(LanceCache::with_capacity(4096));
    let index = InvertedIndex::load(store.clone(), None, cache.as_ref())
        .await
        .unwrap();

    let tokens = Arc::new(Tokens::new(
        vec!["alpha".to_owned(), "beta".to_owned()],
        DocType::Text,
    ));
    let params = Arc::new(FtsSearchParams::new().with_limit(Some(10)));
    let (mut row_ids, _) = index
        .bm25_search(
            tokens,
            params,
            Operator::And,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            None,
        )
        .await
        .unwrap();
    row_ids.sort_unstable();
    assert_eq!(
        row_ids,
        vec![200],
        "partition missing beta must not contribute alpha-only hits"
    );
}

#[tokio::test]
async fn test_fuzzy_and_groups_expansions_by_original_position() {
    let tmpdir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        tmpdir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));

    let mut builder = InnerBuilder::new(0, false, TokenSetFormat::default());
    builder.tokens.get_or_add("alpha");
    builder.tokens.get_or_add("alphi");
    builder.tokens.get_or_add("beta");
    builder.posting_lists.push(PostingListBuilder::new(false));
    builder.posting_lists.push(PostingListBuilder::new(false));
    builder.posting_lists.push(PostingListBuilder::new(false));
    builder.posting_lists[0].add(0, PositionRecorder::Count(1));
    builder.posting_lists[1].add(1, PositionRecorder::Count(1));
    builder.posting_lists[2].add(0, PositionRecorder::Count(1));
    builder.posting_lists[2].add(1, PositionRecorder::Count(1));
    builder.docs.append(100, 2);
    builder.docs.append(101, 2);
    builder.write(store.as_ref()).await.unwrap();

    write_test_metadata(&store, vec![0], InvertedIndexParams::default()).await;
    let cache = Arc::new(LanceCache::with_capacity(4096));
    let index = InvertedIndex::load(store.clone(), None, cache.as_ref())
        .await
        .unwrap();
    let params = Arc::new(
        FtsSearchParams::new()
            .with_limit(Some(10))
            .with_fuzziness(Some(1)),
    );

    let missing_position_tokens = Arc::new(Tokens::new(
        vec!["betx".to_owned(), "zzzzz".to_owned()],
        DocType::Text,
    ));
    let (missing_and_row_ids, _) = index
        .bm25_search(
            missing_position_tokens.clone(),
            params.clone(),
            Operator::And,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            None,
        )
        .await
        .unwrap();
    assert!(
        missing_and_row_ids.is_empty(),
        "fuzzy AND must require at least one expansion for every original position"
    );

    let (mut or_row_ids, _) = index
        .bm25_search(
            missing_position_tokens,
            params.clone(),
            Operator::Or,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            None,
        )
        .await
        .unwrap();
    or_row_ids.sort_unstable();
    assert_eq!(
        or_row_ids,
        vec![100, 101],
        "OR should still match present fuzzy expansions"
    );

    let grouped_tokens = Arc::new(Tokens::new(
        vec!["alphx".to_owned(), "betx".to_owned()],
        DocType::Text,
    ));
    let (mut grouped_row_ids, _) = index
        .bm25_search(
            grouped_tokens,
            params,
            Operator::And,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            None,
        )
        .await
        .unwrap();
    grouped_row_ids.sort_unstable();
    assert_eq!(
        grouped_row_ids,
        vec![100, 101],
        "each original fuzzy position should match any one of its expansions"
    );
}

#[tokio::test]
async fn test_fuzzy_expansion_cap_applies_to_whole_query() {
    let tmpdir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        tmpdir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));

    let mut builder = InnerBuilder::new(0, false, TokenSetFormat::default());
    for token in ["alpha", "alphi", "beta", "beti"] {
        builder.tokens.get_or_add(token);
        builder.posting_lists.push(PostingListBuilder::new(false));
    }
    for token_id in 0..4 {
        builder.posting_lists[token_id].add(token_id as u32, PositionRecorder::Count(1));
        builder.docs.append(100 + token_id as u64, 1);
    }
    builder.write(store.as_ref()).await.unwrap();

    write_test_metadata(&store, vec![0], InvertedIndexParams::default()).await;
    let cache = Arc::new(LanceCache::with_capacity(4096));
    let index = InvertedIndex::load(store.clone(), None, cache.as_ref())
        .await
        .unwrap();
    let partition = index.partitions[0].clone();
    let params = FtsSearchParams::new()
        .with_fuzziness(Some(1))
        .with_max_expansions(3);
    let tokens = Tokens::new(vec!["alphx".to_owned(), "betx".to_owned()], DocType::Text);

    let expanded = partition.expand_fuzzy(&tokens, &params).unwrap();
    let expanded_terms = (0..expanded.len())
        .map(|idx| (expanded.get_token(idx).to_owned(), expanded.position(idx)))
        .collect::<Vec<_>>();

    assert_eq!(
        expanded_terms,
        vec![
            ("alpha".to_owned(), 0),
            ("alphi".to_owned(), 0),
            ("beta".to_owned(), 1),
        ],
        "max_expansions should cap the whole fuzzy query, not each token"
    );
}

/// Write one partition holding `variants` in order, with one
/// single-token doc per variant taken from `row_ids`.
async fn write_variant_partition(
    store: &Arc<LanceIndexStore>,
    partition_id: u64,
    variants: &[&str],
    row_ids: &[u64],
) {
    let mut builder = InnerBuilder::new(partition_id, false, TokenSetFormat::default());
    for token in variants {
        builder.tokens.get_or_add(token);
        builder.posting_lists.push(PostingListBuilder::new(false));
    }
    for (local_idx, row_id) in row_ids.iter().enumerate() {
        builder.posting_lists[local_idx].add(local_idx as u32, PositionRecorder::Count(1));
        builder.docs.append(*row_id, 1);
    }
    builder.write(store.as_ref()).await.unwrap();
}

async fn write_pair_partition(
    store: &Arc<LanceIndexStore>,
    partition_id: u64,
    documents: &[(&str, &str, u64)],
) {
    write_pair_partition_with_position(store, partition_id, documents, false).await;
}

/// [`write_pair_partition`] that, with `with_position`, records each
/// document's left token at position 0 and its right token at position 1.
async fn write_pair_partition_with_position(
    store: &Arc<LanceIndexStore>,
    partition_id: u64,
    documents: &[(&str, &str, u64)],
    with_position: bool,
) {
    let mut builder = InnerBuilder::new(partition_id, with_position, TokenSetFormat::default());
    let mut postings = BTreeMap::<String, PostingListBuilder>::new();
    for (left, right, row_id) in documents {
        let doc_id = builder.docs.append(*row_id, 2);
        for (position, token) in [left, right].into_iter().enumerate() {
            let recorder = if with_position {
                PositionRecorder::Position(vec![position as u32].into())
            } else {
                PositionRecorder::Count(1)
            };
            postings
                .entry((*token).to_owned())
                .or_insert_with(|| PostingListBuilder::new(with_position))
                .add(doc_id, recorder);
        }
    }
    for (token, posting) in postings {
        builder.tokens.get_or_add(&token);
        builder.posting_lists.push(posting);
    }
    builder.write(store.as_ref()).await.unwrap();
}

async fn load_test_index(
    store: Arc<LanceIndexStore>,
    partition_ids: Vec<u64>,
) -> Arc<InvertedIndex> {
    write_test_metadata(&store, partition_ids, InvertedIndexParams::default()).await;
    InvertedIndex::load(store, None, &LanceCache::with_capacity(4096))
        .await
        .unwrap()
}

fn token_positions(tokens: &Tokens) -> Vec<(String, u32)> {
    (0..tokens.len())
        .map(|index| (tokens.get_token(index).to_owned(), tokens.position(index)))
        .collect()
}

async fn prepared_results(
    indices: &[Arc<InvertedIndex>],
    prepared: Arc<crate::scalar::inverted::PreparedBm25Query>,
    params: Arc<FtsSearchParams>,
) -> Vec<(u64, u32)> {
    let mut results = Vec::new();
    for index in indices {
        let documents = index
            .bm25_search_prepared_documents(
                prepared.clone(),
                params.clone(),
                Operator::And,
                Arc::new(NoFilter),
                Arc::new(NoOpMetricsCollector),
            )
            .await
            .unwrap();
        results.extend(
            documents
                .into_iter()
                .map(|document| (document.row_id, document.score.0.to_bits())),
        );
    }
    results.sort_unstable();
    results
}

#[tokio::test]
async fn test_sync_df_requires_all_segments_and_preserves_scorer_bits() {
    let first_dir = TempObjDir::default();
    let first_store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        first_dir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    write_pair_partition(
        &first_store,
        0,
        &[("alpha", "beta", 100), ("alpha", "gamma", 101)],
    )
    .await;
    write_test_metadata(&first_store, vec![0], InvertedIndexParams::default()).await;
    let first_cache = Arc::new(LanceCache::with_capacity(4096));
    let first = InvertedIndex::load(first_store, None, first_cache.as_ref())
        .await
        .unwrap();

    let second_dir = TempObjDir::default();
    let second_store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        second_dir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    write_pair_partition(&second_store, 0, &[("alpha", "beta", 200)]).await;
    write_test_metadata(&second_store, vec![0], InvertedIndexParams::default()).await;
    let second_cache = Arc::new(LanceCache::with_capacity(4096));
    let second = InvertedIndex::load(second_store, None, second_cache.as_ref())
        .await
        .unwrap();

    let indices = vec![first.clone(), second.clone()];
    let terms = vec!["alpha".to_string(), "beta".to_string()];
    assert!(
        crate::scalar::inverted::bm25_scorer_from_loaded_stats_with_enabled(
            &indices, &terms, false
        )
        .unwrap()
        .is_none(),
        "the kill switch must return before any readiness-dependent work"
    );
    assert!(first.corpus_stats.get().is_none());
    assert!(second.corpus_stats.get().is_none());
    assert!(
        crate::scalar::inverted::bm25_scorer_from_loaded_stats_with_enabled(&indices, &terms, true)
            .unwrap()
            .is_none(),
        "non-prewarmed segments must use the asynchronous path"
    );

    first
        .prewarm_with_options(&FtsPrewarmOptions::default())
        .await
        .unwrap();
    assert!(
        crate::scalar::inverted::bm25_scorer_from_loaded_stats_with_enabled(&indices, &terms, true)
            .unwrap()
            .is_none(),
        "one ready and one cold segment must fall back as one query"
    );

    second.aggregate_corpus_stats().await.unwrap();
    assert!(second.corpus_stats.get().is_some());
    assert!(!second.partitions[0].inverted_list.posting_lengths_loaded());
    assert!(
        crate::scalar::inverted::bm25_scorer_from_loaded_stats_with_enabled(&indices, &terms, true)
            .unwrap()
            .is_none(),
        "loaded corpus stats with stale posting metadata must still fall back atomically"
    );

    second
        .prewarm_with_options(&FtsPrewarmOptions::default())
        .await
        .unwrap();
    let (fast, token_ids) =
        crate::scalar::inverted::bm25_scorer_from_loaded_stats_with_enabled(&indices, &terms, true)
            .unwrap()
            .unwrap();
    for (index, token_ids) in indices.iter().zip(&token_ids) {
        let expected = index
            .partitions
            .iter()
            .flat_map(|partition| terms.iter().map(|term| partition.tokens.get(term)))
            .collect::<Vec<_>>();
        assert_eq!(token_ids.as_ref(), expected, "ids must be partition-major");
    }
    let mut async_stats = Vec::with_capacity(indices.len());
    for index in &indices {
        async_stats.push(index.bm25_stats_for_terms(&terms, None).await.unwrap());
    }
    let slow = crate::scalar::inverted::merge_loaded_bm25_stats(&terms, async_stats)
        .unwrap()
        .unwrap();
    assert_eq!(fast.total_tokens, slow.total_tokens);
    assert_eq!(fast.num_docs, slow.num_docs);
    assert_eq!(fast.token_docs, slow.token_docs);
    assert_eq!(fast.total_tokens, 6);
    assert_eq!(fast.num_docs, 3);
    assert_eq!(
        fast.token_docs,
        HashMap::from([("alpha".to_string(), 3), ("beta".to_string(), 2)])
    );
    for term in &terms {
        assert_eq!(
            fast.query_weight(term).to_bits(),
            slow.query_weight(term).to_bits(),
            "query weight changed for {term}"
        );
    }
    for (frequency, doc_tokens) in [(1, 1), (1, 2), (3, 7)] {
        assert_eq!(
            fast.doc_weight(frequency, doc_tokens).to_bits(),
            slow.doc_weight(frequency, doc_tokens).to_bits()
        );
    }

    let tokens = Arc::new(Tokens::new(
        vec!["alpha".to_string(), "beta".to_string()],
        DocType::Text,
    ));
    let params = Arc::new(FtsSearchParams::new().with_limit(Some(10)));
    let fast_prepared = Arc::new(
        crate::scalar::inverted::prepare_bm25_query(
            &indices,
            tokens.as_ref().clone(),
            params.as_ref(),
            None,
            None,
        )
        .await
        .unwrap(),
    );
    assert_eq!(fast_prepared.scorer().token_docs, fast.token_docs);
    assert!(fast_prepared.term_ids().is_some());
    let slow_prepared = Arc::new(
        crate::scalar::inverted::prepare_bm25_query(
            &indices,
            tokens.as_ref().clone(),
            params.as_ref(),
            None,
            Some(slow),
        )
        .await
        .unwrap(),
    );
    assert!(
        slow_prepared.term_ids().is_none(),
        "an injected scorer resolves no dictionary ids"
    );
    assert_eq!(
        prepared_results(&indices, fast_prepared, params.clone()).await,
        prepared_results(&indices, slow_prepared, params).await,
        "the synchronous scorer must preserve final score bits"
    );
}

async fn prepared_documents(
    index: &InvertedIndex,
    prepared: Arc<crate::scalar::inverted::PreparedBm25Query>,
    params: FtsSearchParams,
    operator: Operator,
) -> Vec<(u64, u32)> {
    let mut results = index
        .bm25_search_prepared_documents(
            prepared,
            Arc::new(params),
            operator,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
        )
        .await
        .unwrap()
        .into_iter()
        .map(|document| (document.row_id, document.score.0.to_bits()))
        .collect::<Vec<_>>();
    results.sort_unstable();
    results
}

/// Load and fully prewarm an index. The index only holds a weak cache
/// reference, so the caller keeps the returned cache alive.
async fn load_prewarmed_index(
    store: Arc<LanceIndexStore>,
    partition_ids: Vec<u64>,
    params: InvertedIndexParams,
) -> (Arc<InvertedIndex>, LanceCache) {
    write_test_metadata(&store, partition_ids, params).await;
    let cache = LanceCache::with_capacity(1 << 20);
    let index = InvertedIndex::load(store, None, &cache).await.unwrap();
    index
        .prewarm_with_options(&FtsPrewarmOptions::default())
        .await
        .unwrap();
    (index, cache)
}

/// The same prepared statistics without recorded dictionary ids, so every
/// partition looks its tokens up again.
fn without_term_ids(
    prepared: &crate::scalar::inverted::PreparedBm25Query,
) -> Arc<crate::scalar::inverted::PreparedBm25Query> {
    Arc::new(crate::scalar::inverted::PreparedBm25Query::from_parts(
        prepared.tokens().clone(),
        prepared.scorer().clone(),
        true,
    ))
}

#[rstest::rstest]
// The repeated "alpha" maps two query positions to one unique term.
#[case::and(&["alpha", "beta", "alpha"], Operator::And, 0, None, vec![0, 8])]
#[case::or(&["alpha", "beta", "alpha"], Operator::Or, 0, None, vec![0, 1, 2, 3, 4, 5, 6, 8])]
#[case::phrase(&["alpha", "beta"], Operator::And, 0, Some(0), vec![0])]
// "alphx" expands to "alpha" and "alphb" at one query position.
#[case::fuzzy_and(&["alphx", "beta"], Operator::And, 1, None, vec![0, 2, 6, 8])]
#[case::fuzzy_or(&["alphx", "beta"], Operator::Or, 1, None, vec![0, 1, 2, 3, 4, 5, 6, 7, 8])]
#[case::fuzzy_phrase(&["alphx", "beta"], Operator::And, 1, Some(0), vec![0, 2, 6])]
#[tokio::test]
async fn test_prepared_term_ids_search_like_dictionary_lookups(
    #[case] query: &[&str],
    #[case] operator: Operator,
    #[case] edit_distance: u32,
    #[case] phrase_slop: Option<u32>,
    #[case] expected_rows: Vec<u64>,
) {
    let dir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        dir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    // Partition 0 holds both expansions of "alphx", so fuzzy leaves union two
    // postings at one position; row 8 has both terms but not as a phrase.
    // AND and phrase leaves must skip partition 1 (no "beta") and partition 2
    // (neither expansion). Partition 3 holds only "alphb": exact leaves skip
    // it, fuzzy leaves must not.
    let partitions: [&[(&str, &str, u64)]; 4] = [
        &[
            ("alpha", "beta", 0),
            ("alpha", "gamma", 1),
            ("alphb", "beta", 2),
            ("beta", "alpha", 8),
        ],
        &[("alpha", "gamma", 3)],
        &[("beta", "delta", 4), ("beta", "gamma", 5)],
        &[("alphb", "beta", 6), ("alphb", "gamma", 7)],
    ];
    for (partition_id, documents) in partitions.into_iter().enumerate() {
        write_pair_partition_with_position(&store, partition_id as u64, documents, true).await;
    }
    let (index, _cache) = load_prewarmed_index(
        store,
        vec![0, 1, 2, 3],
        InvertedIndexParams::default().with_position(true),
    )
    .await;
    let params = FtsSearchParams::new()
        .with_limit(Some(10))
        .with_fuzziness(Some(edit_distance))
        .with_phrase_slop(phrase_slop);
    let tokens = Tokens::new(
        query.iter().map(|token| (*token).to_owned()).collect(),
        DocType::Text,
    );
    let prepared = crate::scalar::inverted::prepare_bm25_query(
        std::slice::from_ref(&index),
        tokens,
        &params,
        None,
        None,
    )
    .await
    .unwrap();
    assert!(prepared.term_ids().is_some());

    let resolved =
        prepared_documents(&index, Arc::new(prepared.clone()), params.clone(), operator).await;
    let looked_up = prepared_documents(&index, without_term_ids(&prepared), params, operator).await;
    assert_eq!(resolved, looked_up);
    assert_eq!(
        resolved
            .iter()
            .map(|(row_id, _)| *row_id)
            .collect::<Vec<_>>(),
        expected_rows
    );
}

#[tokio::test]
async fn test_prepared_term_ids_apply_only_to_their_segment() {
    let prepared_dir = TempObjDir::default();
    let prepared_store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        prepared_dir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    write_pair_partition(&prepared_store, 0, &[("alpha", "beta", 0)]).await;
    let (prepared_index, _prepared_cache) =
        load_prewarmed_index(prepared_store, vec![0], InvertedIndexParams::default()).await;

    // "aaa" shifts every id, so reusing the prepared segment's id for "alpha"
    // here would match the "aaa beta" document instead.
    let other_dir = TempObjDir::default();
    let other_store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        other_dir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    write_pair_partition(
        &other_store,
        0,
        &[("aaa", "beta", 10), ("alpha", "beta", 11)],
    )
    .await;
    let other_index = load_test_index(other_store, vec![0]).await;

    let prepared = crate::scalar::inverted::prepare_bm25_query(
        std::slice::from_ref(&prepared_index),
        Tokens::new(vec!["alpha".to_owned(), "beta".to_owned()], DocType::Text),
        &FtsSearchParams::new().with_limit(Some(10)),
        None,
        None,
    )
    .await
    .unwrap();
    assert!(prepared.term_ids().is_some());

    let params = FtsSearchParams::new().with_limit(Some(10));
    let resolved = prepared_documents(
        &other_index,
        Arc::new(prepared.clone()),
        params.clone(),
        Operator::And,
    )
    .await;
    let looked_up = prepared_documents(
        &other_index,
        without_term_ids(&prepared),
        params,
        Operator::And,
    )
    .await;
    assert_eq!(resolved, looked_up);
    assert_eq!(
        resolved
            .iter()
            .map(|(row_id, _)| *row_id)
            .collect::<Vec<_>>(),
        vec![11]
    );
}

#[tokio::test]
async fn test_canonical_fuzzy_rewrite_is_independent_of_segment_and_partition_shape() {
    let documents = [
        ("alpha", "beta", 100),
        ("alpha", "betb", 101),
        ("alphb", "beta", 102),
        ("alphb", "betb", 103),
        ("alphc", "beta", 104),
        ("alphc", "betb", 105),
        ("alphd", "beta", 106),
        ("alphd", "betb", 107),
    ];

    let single_dir = TempObjDir::default();
    let single_store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        single_dir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    write_pair_partition(&single_store, 0, &documents).await;
    let single = vec![load_test_index(single_store, vec![0]).await];

    let partitioned_dir = TempObjDir::default();
    let partitioned_store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        partitioned_dir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    for (partition_id, document) in documents.iter().enumerate() {
        write_pair_partition(
            &partitioned_store,
            partition_id as u64,
            std::slice::from_ref(document),
        )
        .await;
    }
    let partitioned =
        vec![load_test_index(partitioned_store, (0_u64..documents.len() as u64).collect()).await];

    let mut segmented = Vec::with_capacity(documents.len());
    let mut segmented_dirs = Vec::with_capacity(documents.len());
    for document in &documents {
        let segment_dir = TempObjDir::default();
        let store = Arc::new(LanceIndexStore::new(
            ObjectStore::local().into(),
            segment_dir.clone(),
            Arc::new(LanceCache::no_cache()),
        ));
        write_pair_partition(&store, 0, std::slice::from_ref(document)).await;
        segmented.push(load_test_index(store, vec![0]).await);
        segmented_dirs.push(segment_dir);
    }

    let params = Arc::new(
        FtsSearchParams::new()
            .with_limit(Some(10))
            .with_fuzziness(Some(1))
            .with_max_expansions(5),
    );
    let query_tokens = Tokens::new(vec!["alphx".to_owned(), "betx".to_owned()], DocType::Text);
    let expected_tokens = vec![
        ("alpha".to_owned(), 0),
        ("alphb".to_owned(), 0),
        ("alphc".to_owned(), 0),
        ("alphd".to_owned(), 0),
        ("beta".to_owned(), 1),
    ];

    let mut layouts = vec![single, partitioned, segmented.clone()];
    let mut reversed_segments = segmented;
    reversed_segments.reverse();
    layouts.push(reversed_segments);

    let mut all_results = Vec::new();
    for indices in layouts {
        let prepared = Arc::new(
            crate::scalar::inverted::prepare_bm25_query(
                &indices,
                query_tokens.clone(),
                params.as_ref(),
                None,
                None,
            )
            .await
            .unwrap(),
        );
        assert_eq!(token_positions(prepared.tokens()), expected_tokens);
        assert_eq!(prepared.scorer().total_tokens, 16);
        assert_eq!(prepared.scorer().num_docs, 8);
        assert_eq!(
            prepared.scorer().token_docs,
            HashMap::from([
                ("alpha".to_owned(), 2),
                ("alphb".to_owned(), 2),
                ("alphc".to_owned(), 2),
                ("alphd".to_owned(), 2),
                ("beta".to_owned(), 4),
            ])
        );
        all_results.push(prepared_results(&indices, prepared, params.clone()).await);
    }

    assert_eq!(
        all_results[0]
            .iter()
            .map(|(row_id, _)| *row_id)
            .collect::<Vec<_>>(),
        vec![100, 102, 104, 106]
    );
    assert!(all_results.windows(2).all(|pair| pair[0] == pair[1]));
}

#[tokio::test]
async fn test_fuzzy_injected_scorer_requires_prepared_vocabulary() {
    let subset_dir = TempObjDir::default();
    let subset_store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        subset_dir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    write_variant_partition(&subset_store, 0, &["lance"], &[100]).await;
    let subset = load_test_index(subset_store, vec![0]).await;

    let other_dir = TempObjDir::default();
    let other_store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        other_dir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    write_variant_partition(&other_store, 0, &["lancd"], &[200]).await;
    let other = load_test_index(other_store, vec![0]).await;

    let params = Arc::new(
        FtsSearchParams::new()
            .with_limit(Some(10))
            .with_fuzziness(Some(1))
            .with_max_expansions(1),
    );
    let query_tokens = Tokens::new(vec!["lancx".to_owned()], DocType::Text);
    let prepared = Arc::new(
        crate::scalar::inverted::prepare_bm25_query(
            &[subset.clone(), other],
            query_tokens.clone(),
            params.as_ref(),
            None,
            None,
        )
        .await
        .unwrap(),
    );
    assert_eq!(
        token_positions(prepared.tokens()),
        vec![("lancd".to_owned(), 0)]
    );

    let error = subset
        .bm25_search(
            Arc::new(query_tokens),
            params.clone(),
            Operator::Or,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            Some(prepared.scorer().as_ref()),
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains(
            "fuzzy BM25 search cannot use an injected scorer without its prepared vocabulary"
        ),
        "unexpected scorer-only fuzzy error: {error}"
    );

    let (row_ids, _) = subset
        .bm25_search_prepared(
            prepared,
            params,
            Operator::Or,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
        )
        .await
        .unwrap();
    assert!(row_ids.is_empty());

    let exact_tokens = Arc::new(Tokens::new(vec!["lance".to_owned()], DocType::Text));
    let exact_params = Arc::new(FtsSearchParams::new().with_limit(Some(10)));
    let exact_scorer = subset
        .bm25_base_scorer(exact_tokens.as_ref(), exact_params.as_ref(), None)
        .await
        .unwrap();
    let (row_ids, _) = subset
        .bm25_search(
            exact_tokens,
            exact_params,
            Operator::Or,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            Some(&exact_scorer),
        )
        .await
        .unwrap();
    assert_eq!(row_ids, vec![100]);
}

#[tokio::test]
async fn test_unicode_fuzzy_prefix_uses_character_boundaries() {
    let tmpdir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        tmpdir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    write_variant_partition(&store, 0, &["éclair"], &[100]).await;
    let index = load_test_index(store, vec![0]).await;
    let params = Arc::new(
        FtsSearchParams::new()
            .with_limit(Some(10))
            .with_fuzziness(Some(1))
            .with_prefix_length(1),
    );

    let (row_ids, _) = index
        .bm25_search(
            Arc::new(Tokens::new(vec!["éclait".to_owned()], DocType::Text)),
            params.clone(),
            Operator::Or,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            None,
        )
        .await
        .unwrap();
    assert_eq!(row_ids, vec![100]);

    let (row_ids, _) = index
        .bm25_search(
            Arc::new(Tokens::new(vec!["àclait".to_owned()], DocType::Text)),
            params,
            Operator::Or,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            None,
        )
        .await
        .unwrap();
    assert!(row_ids.is_empty());
}

#[tokio::test]
async fn test_fuzzy_expansion_uses_unicode_scalar_edit_distance() {
    let tmpdir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        tmpdir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    write_variant_partition(
        &store,
        0,
        &["بسرعة", "café", "éclair", "êclair"],
        &[100, 101, 102, 103],
    )
    .await;
    let index = load_test_index(store, vec![0]).await;
    let params = FtsSearchParams::new()
        .with_fuzziness(Some(1))
        .with_max_expansions(10);

    for (query, expected) in [
        // The inserted Arabic letter is two UTF-8 bytes but one scalar value.
        ("بسرع", vec!["بسرعة"]),
        // An ASCII query must still match a non-ASCII scalar substitution.
        ("cafe", vec!["café"]),
        // Replacing one accented scalar must cost one edit, not two bytes.
        ("èclair", vec!["éclair", "êclair"]),
    ] {
        let tokens = Tokens::new(vec![query.to_owned()], DocType::Text);
        let expanded = index.expand_fuzzy_tokens(&tokens, &params).unwrap();
        assert_eq!(
            token_positions(&expanded)
                .into_iter()
                .map(|(token, _)| token)
                .collect::<Vec<_>>(),
            expected,
            "fuzzy expansion must count Unicode scalar edits for {query:?}"
        );
    }
}

#[tokio::test]
async fn test_unicode_fuzzy_cap_order_is_independent_of_partition_shape() {
    let single_dir = TempObjDir::default();
    let single_store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        single_dir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    write_variant_partition(
        &single_store,
        0,
        &["cafe", "cafè", "café", "cafê"],
        &[100, 101, 102, 103],
    )
    .await;
    let single = load_test_index(single_store, vec![0]).await;

    let split_dir = TempObjDir::default();
    let split_store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        split_dir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    write_variant_partition(&split_store, 0, &["cafè", "cafê"], &[101, 103]).await;
    write_variant_partition(&split_store, 1, &["cafe", "café"], &[100, 102]).await;
    let split = load_test_index(split_store, vec![0, 1]).await;

    let params = FtsSearchParams::new()
        .with_fuzziness(Some(1))
        .with_max_expansions(3);
    let query = Tokens::new(vec!["café".to_owned()], DocType::Text);
    let expected = vec![
        ("cafe".to_owned(), 0),
        ("cafè".to_owned(), 0),
        ("café".to_owned(), 0),
    ];

    for index in [single, split] {
        let expanded = index.expand_fuzzy_tokens(&query, &params).unwrap();
        assert_eq!(
            token_positions(&expanded),
            expected,
            "the Unicode fuzzy cap must select the same lexicographic prefix across layouts"
        );
    }
}

#[tokio::test]
async fn test_json_fuzzy_prefix_keeps_path_and_type_exact() {
    let tmpdir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        tmpdir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    write_variant_partition(
        &store,
        0,
        &["other,str,éclair", "payload,str,éclair"],
        &[101, 100],
    )
    .await;
    let index = load_test_index(store, vec![0]).await;
    let params = Arc::new(
        FtsSearchParams::new()
            .with_limit(Some(10))
            .with_fuzziness(None)
            .with_prefix_length(1),
    );
    let (row_ids, _) = index
        .bm25_search(
            Arc::new(Tokens::new(
                vec!["payload,str,éclait".to_owned()],
                DocType::Json,
            )),
            params,
            Operator::Or,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            None,
        )
        .await
        .unwrap();
    assert_eq!(row_ids, vec![100]);
}

#[tokio::test]
async fn test_fuzzy_expansion_cap_is_global_across_partitions() {
    let tmpdir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        tmpdir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));

    write_variant_partition(&store, 0, &["alpha", "alphb"], &[100, 101]).await;
    write_variant_partition(&store, 1, &["alphc", "alphd"], &[102, 103]).await;
    write_test_metadata(&store, vec![0, 1], InvertedIndexParams::default()).await;
    let cache = Arc::new(LanceCache::with_capacity(4096));
    let index = InvertedIndex::load(store.clone(), None, cache.as_ref())
        .await
        .unwrap();

    let params = FtsSearchParams::new()
        .with_fuzziness(Some(1))
        .with_max_expansions(3);
    let tokens = Tokens::new(vec!["alphx".to_owned()], DocType::Text);

    let expanded = index.expand_fuzzy_tokens(&tokens, &params).unwrap();
    let expanded_terms = (0..expanded.len())
        .map(|idx| expanded.get_token(idx).to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        expanded_terms,
        vec!["alpha".to_owned(), "alphb".to_owned(), "alphc".to_owned()],
        "max_expansions must cap the whole query across partitions, \
             in lexicographic order"
    );
}

#[tokio::test]
async fn test_fuzzy_candidate_merge_stays_bounded_across_partitions() {
    let tmpdir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        tmpdir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));

    write_variant_partition(&store, 0, &["alphd", "alphe"], &[100, 101]).await;
    write_variant_partition(&store, 1, &["alpha", "alphf"], &[102, 103]).await;
    write_variant_partition(&store, 2, &["alphb", "alphc"], &[104, 105]).await;
    let index = load_test_index(store, vec![0, 1, 2]).await;
    let params = FtsSearchParams::new().with_fuzziness(Some(1));
    let limit = 2;
    let mut candidates = BTreeSet::new();
    let automaton = FuzzyAutomaton::new("alphx", &DocType::Text, &params).unwrap();

    index
        .collect_fuzzy_candidates_with_automaton(&automaton, limit, &mut candidates)
        .unwrap();

    assert!(candidates.len() <= limit);
    assert_eq!(
        candidates,
        BTreeSet::from(["alpha".to_owned(), "alphb".to_owned()])
    );
}

#[tokio::test]
async fn test_fuzzy_expansion_merges_same_position_alternatives_canonically() {
    let tmpdir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        tmpdir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));

    write_variant_partition(&store, 0, &["alpha", "betaa"], &[100, 101]).await;
    let index = load_test_index(store, vec![0]).await;
    let params = FtsSearchParams::new()
        .with_fuzziness(Some(1))
        .with_max_expansions(1);

    let forward = Tokens::with_positions(
        vec!["alphx".to_owned(), "betax".to_owned()],
        vec![0, 0],
        DocType::Text,
    );
    let reversed = Tokens::with_positions(
        vec!["betax".to_owned(), "alphx".to_owned()],
        vec![0, 0],
        DocType::Text,
    );

    let forward = index.expand_fuzzy_tokens(&forward, &params).unwrap();
    let reversed = index.expand_fuzzy_tokens(&reversed, &params).unwrap();
    let expected = vec![("alpha".to_owned(), 0)];
    assert_eq!(token_positions(&forward), expected);
    assert_eq!(token_positions(&reversed), expected);
}

#[tokio::test]
async fn test_fuzzy_results_independent_of_partition_shape() {
    // The same four single-variant docs, laid out as one partition and
    // as two. With a binding max_expansions the two shapes must still
    // match the same documents with the same scores.
    let single_dir = TempObjDir::default();
    let single_store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        single_dir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    write_variant_partition(
        &single_store,
        0,
        &["alpha", "alphb", "alphc", "alphd"],
        &[100, 101, 102, 103],
    )
    .await;
    write_test_metadata(&single_store, vec![0], InvertedIndexParams::default()).await;

    let split_dir = TempObjDir::default();
    let split_store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        split_dir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));
    write_variant_partition(&split_store, 0, &["alpha", "alphb"], &[100, 101]).await;
    write_variant_partition(&split_store, 1, &["alphc", "alphd"], &[102, 103]).await;
    write_test_metadata(&split_store, vec![0, 1], InvertedIndexParams::default()).await;

    let params = Arc::new(
        FtsSearchParams::new()
            .with_limit(Some(10))
            .with_fuzziness(Some(1))
            .with_max_expansions(3),
    );

    let mut results = Vec::new();
    for store in [single_store, split_store] {
        let cache = LanceCache::with_capacity(4096);
        let index = InvertedIndex::load(store, None, &cache).await.unwrap();
        let tokens = Arc::new(Tokens::new(vec!["alphx".to_owned()], DocType::Text));
        let (row_ids, scores) = index
            .bm25_search(
                tokens,
                params.clone(),
                Operator::Or,
                Arc::new(NoFilter),
                Arc::new(NoOpMetricsCollector),
                None,
            )
            .await
            .unwrap();
        let mut scored = row_ids.into_iter().zip(scores).collect::<Vec<_>>();
        scored.sort_unstable_by_key(|(row_id, _)| *row_id);
        results.push(scored);
    }

    assert_eq!(
        results[0]
            .iter()
            .map(|(row_id, _)| *row_id)
            .collect::<Vec<_>>(),
        vec![100, 101, 102],
        "a binding cap keeps the three lexicographically smallest variants"
    );
    assert_eq!(
        results[0], results[1],
        "fuzzy results must not depend on the partition shape"
    );
}

#[tokio::test]
async fn test_fuzzy_and_scores_grouped_expansions_by_matched_token() {
    let tmpdir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        tmpdir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));

    let mut builder = InnerBuilder::new(0, false, TokenSetFormat::default());
    builder.tokens.get_or_add("alpha");
    builder.tokens.get_or_add("alphi");
    builder.tokens.get_or_add("beta");
    builder.posting_lists.push(PostingListBuilder::new(false));
    builder.posting_lists.push(PostingListBuilder::new(false));
    builder.posting_lists.push(PostingListBuilder::new(false));
    builder.posting_lists[0].add(0, PositionRecorder::Count(1));
    builder.posting_lists[0].add(2, PositionRecorder::Count(1));
    builder.posting_lists[0].add(3, PositionRecorder::Count(1));
    builder.posting_lists[0].add(4, PositionRecorder::Count(1));
    builder.posting_lists[0].add(5, PositionRecorder::Count(1));
    builder.posting_lists[1].add(1, PositionRecorder::Count(1));
    builder.posting_lists[2].add(0, PositionRecorder::Count(1));
    builder.posting_lists[2].add(1, PositionRecorder::Count(1));
    builder.docs.append(100, 2);
    builder.docs.append(101, 2);
    builder.docs.append(102, 1);
    builder.docs.append(103, 1);
    builder.docs.append(104, 1);
    builder.docs.append(105, 1);
    builder.write(store.as_ref()).await.unwrap();

    write_test_metadata(&store, vec![0], InvertedIndexParams::default()).await;
    let cache = Arc::new(LanceCache::with_capacity(4096));
    let index = InvertedIndex::load(store.clone(), None, cache.as_ref())
        .await
        .unwrap();

    let tokens = Arc::new(Tokens::new(
        vec!["alphx".to_owned(), "betx".to_owned()],
        DocType::Text,
    ));
    let params = Arc::new(
        FtsSearchParams::new()
            .with_limit(Some(1))
            .with_fuzziness(Some(1)),
    );
    let (row_ids, _scores) = index
        .bm25_search(
            tokens,
            params,
            Operator::And,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        row_ids,
        vec![101],
        "the rare matched expansion should outrank the common expansion"
    );
}

#[rstest::rstest]
#[case::and(Operator::And)]
#[case::or(Operator::Or)]
#[tokio::test]
async fn test_grouped_scoring_keeps_exact_winner_outside_proxy_window(#[case] operator: Operator) {
    let tmpdir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        tmpdir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));

    let mut builder = InnerBuilder::new(0, false, TokenSetFormat::default());
    builder.tokens.get_or_add("common");
    builder.tokens.get_or_add("rare");
    builder.posting_lists.push(PostingListBuilder::new(false));
    builder.posting_lists.push(PostingListBuilder::new(false));
    for doc_id in 0..3 {
        builder.posting_lists[0].add(doc_id, PositionRecorder::Count(1));
        builder.docs.append(100 + doc_id as u64, 1);
    }
    builder.posting_lists[1].add(3, PositionRecorder::Count(1));
    builder.docs.append(103, 2);
    builder.write(store.as_ref()).await.unwrap();

    write_test_metadata(&store, vec![0], InvertedIndexParams::default()).await;
    let cache = Arc::new(LanceCache::with_capacity(4096));
    let index = InvertedIndex::load(store.clone(), None, cache.as_ref())
        .await
        .unwrap();

    let tokens = Arc::new(Tokens::with_positions(
        vec!["common".to_owned(), "rare".to_owned()],
        vec![0, 0],
        DocType::Text,
    ));
    let params = Arc::new(FtsSearchParams::new().with_limit(Some(1)));
    let (row_ids, _scores) = index
        .bm25_search(
            tokens,
            params,
            operator,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        row_ids,
        vec![103],
        "the rare term's exact IDF must win even when proxy scoring ranks it outside the old candidate cushion"
    );
}

#[tokio::test]
async fn test_fuzzy_and_grouped_rescore_keeps_wand_limit_bounded() {
    let tmpdir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        tmpdir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));

    let num_docs = BLOCK_SIZE * 2 + 4;
    let mut builder = InnerBuilder::new(0, false, TokenSetFormat::default());
    builder.tokens.get_or_add("alpha");
    builder.tokens.get_or_add("alphi");
    builder.tokens.get_or_add("beta");
    builder.posting_lists.push(PostingListBuilder::new(false));
    builder.posting_lists.push(PostingListBuilder::new(false));
    builder.posting_lists.push(PostingListBuilder::new(false));

    builder.posting_lists[0].add(0, PositionRecorder::Count(1));
    builder.posting_lists[1].add(1, PositionRecorder::Count(1));
    for doc_id in 0..num_docs {
        builder.posting_lists[2].add(doc_id as u32, PositionRecorder::Count(1));
        if doc_id >= 2 {
            builder.posting_lists[0].add(doc_id as u32, PositionRecorder::Count(1));
        }
        let num_tokens = if doc_id < 2 { 2 } else { 100 };
        builder.docs.append(100 + doc_id as u64, num_tokens);
    }
    builder.write(store.as_ref()).await.unwrap();

    write_test_metadata(&store, vec![0], InvertedIndexParams::default()).await;
    let cache = Arc::new(LanceCache::with_capacity(4096));
    let index = InvertedIndex::load(store.clone(), None, cache.as_ref())
        .await
        .unwrap();

    let tokens = Arc::new(Tokens::new(
        vec!["alphx".to_owned(), "betx".to_owned()],
        DocType::Text,
    ));
    let params = Arc::new(
        FtsSearchParams::new()
            .with_limit(Some(1))
            .with_fuzziness(Some(1)),
    );
    let metrics = Arc::new(LocalMetricsCollector::default());
    let (row_ids, _scores) = index
        .bm25_search(
            tokens,
            params,
            Operator::And,
            Arc::new(NoFilter),
            metrics.clone(),
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        row_ids,
        vec![101],
        "final rescoring should still rank by the matched expansion"
    );
    let comparisons = metrics.comparisons.load(Ordering::Relaxed);
    assert!(
        comparisons < num_docs,
        "grouped fuzzy AND should not clear the WAND top-k bound and scan every candidate; comparisons={comparisons}, num_docs={num_docs}"
    );
}

#[tokio::test]
async fn test_phrase_query_reads_legacy_per_doc_positions() {
    let tmpdir = TempObjDir::default();
    let store = Arc::new(LanceIndexStore::new(
        ObjectStore::local().into(),
        tmpdir.clone(),
        Arc::new(LanceCache::no_cache()),
    ));

    let mut builder = InnerBuilder::new_with_format_version(
        0,
        true,
        TokenSetFormat::default(),
        InvertedListFormatVersion::V1,
    );
    builder.tokens.get_or_add("hello");
    builder.tokens.get_or_add("world");
    builder
        .posting_lists
        .push(PostingListBuilder::new_with_posting_tail_codec(
            true,
            PostingTailCodec::Fixed32,
        ));
    builder
        .posting_lists
        .push(PostingListBuilder::new_with_posting_tail_codec(
            true,
            PostingTailCodec::Fixed32,
        ));
    builder.posting_lists[0].add(0, PositionRecorder::Position(vec![0].into()));
    builder.posting_lists[1].add(0, PositionRecorder::Position(vec![1].into()));
    builder.posting_lists[0].add(1, PositionRecorder::Position(vec![0].into()));
    builder.posting_lists[1].add(1, PositionRecorder::Position(vec![2].into()));
    builder.docs.append(100, 2);
    builder.docs.append(101, 2);
    builder.write(store.as_ref()).await.unwrap();

    let metadata = std::collections::HashMap::from_iter(vec![
        (
            "partitions".to_owned(),
            serde_json::to_string(&vec![0_u64]).unwrap(),
        ),
        (
            "params".to_owned(),
            serde_json::to_string(&InvertedIndexParams::default().with_position(true)).unwrap(),
        ),
        (
            TOKEN_SET_FORMAT_KEY.to_owned(),
            TokenSetFormat::default().to_string(),
        ),
    ]);
    let mut writer = store
        .new_index_file(METADATA_FILE, Arc::new(arrow_schema::Schema::empty()))
        .await
        .unwrap();
    writer.finish_with_metadata(metadata).await.unwrap();

    let cache = Arc::new(LanceCache::with_capacity(4096));
    let index = InvertedIndex::load(store.clone(), None, cache.as_ref())
        .await
        .unwrap();

    let tokens = Arc::new(Tokens::new(
        vec!["hello".to_owned(), "world".to_owned()],
        DocType::Text,
    ));
    let params = Arc::new(
        FtsSearchParams::new()
            .with_limit(Some(10))
            .with_phrase_slop(Some(0)),
    );
    let prefilter = Arc::new(NoFilter);
    let metrics = Arc::new(NoOpMetricsCollector);

    let (row_ids, _scores) = index
        .bm25_search(tokens, params, Operator::And, prefilter, metrics, None)
        .await
        .unwrap();

    assert_eq!(row_ids, vec![100]);
}

fn synthetic_dictionary_term(n: u64) -> String {
    format!(
        "{:016x}",
        n.wrapping_mul(0x9e3779b97f4a7c15).rotate_left(27)
    )
}

async fn write_large_dictionary_fixture(store: &Arc<LanceIndexStore>) {
    let words: Vec<_> = (0..131072).map(synthetic_dictionary_term).collect();
    let docs: Vec<_> = words
        .iter()
        .enumerate()
        .map(|(i, word)| ("common", word.as_str(), i as u64))
        .collect();
    write_pair_partition(store, 0, &docs).await;
    write_test_metadata(store, vec![0], InvertedIndexParams::default()).await;
}

struct BlockedRow(u64);

#[async_trait]
impl PreFilter for BlockedRow {
    async fn wait_for_ready(&self) -> Result<()> {
        Ok(())
    }

    fn is_empty(&self) -> bool {
        false
    }

    fn mask(&self) -> Arc<RowAddrMask> {
        Arc::new(RowAddrMask::from_block([self.0].into_iter().collect()))
    }

    fn filter_row_ids<'a>(&self, row_ids: Box<dyn Iterator<Item = &'a u64> + 'a>) -> Vec<u64> {
        self.mask().selected_indices(row_ids)
    }
}

#[tokio::test]
async fn exact_segment_statistics_preserves_new_term_df_after_evicting_native_pages() {
    let directory = tempfile::tempdir().unwrap();
    let (objects, path) = ObjectStore::from_uri(directory.path().to_str().unwrap())
        .await
        .unwrap();
    let metadata = Arc::new(LanceCache::with_capacity(4 << 20));
    let witnesses = LanceCache::with_capacity(64 << 10);
    let store = Arc::new(LanceIndexStore::with_format_version(
        objects.clone(),
        path,
        metadata.clone(),
        lance_file::version::ConcreteFileVersion::V2_2,
    ));
    let term = synthetic_dictionary_term;
    write_large_dictionary_fixture(&store).await;
    let first = Arc::new(Tokens::new(vec![term(7)], DocType::Text));
    let params = FtsSearchParams::new();
    let initial = InvertedIndex::exact_segment_statistics_with_witness_cache(
        store.clone(),
        &metadata,
        &witnesses,
        first,
        &params,
        8192,
    )
    .await
    .unwrap();
    assert_eq!(initial.scorer.token_docs[&term(7)], 1);
    metadata.clear().await;
    let terms = Arc::new(Tokens::new(
        vec![term(87), term(14137), term(222222)],
        DocType::Text,
    ));
    objects.io_stats_incremental();
    let result = InvertedIndex::exact_segment_statistics_with_witness_cache(
        store.clone(),
        &metadata,
        &witnesses,
        terms.clone(),
        &params,
        0,
    )
    .await
    .unwrap();
    let ranged = objects.io_stats_incremental().read_bytes;
    assert!(result.plan.is_none());
    assert_eq!(result.scorer.token_docs[&term(87)], 1);
    assert_eq!(result.scorer.token_docs[&term(14137)], 1);
    assert_eq!(result.scorer.token_docs[&term(222222)], 0);
    metadata.clear().await;
    objects.io_stats_incremental();
    let original = InvertedIndex::load(store.clone(), None, &metadata)
        .await
        .unwrap();
    let oracle = original
        .bm25_base_scorer(&terms, &params, None)
        .await
        .unwrap();
    assert_eq!(result.scorer.token_docs, oracle.token_docs);
    assert_eq!(result.scorer.num_docs, oracle.num_docs);
    assert_eq!(result.scorer.total_tokens, oracle.total_tokens);
    assert_eq!(&result.deleted_fragments, original.deleted_fragments());
    let full = objects.io_stats_incremental().read_bytes;
    assert!(ranged < full, "ranged={ranged} full={full}");

    // Another segment changes the surviving term's document frequency.
    let mut global = oracle;
    global.update(&HashMap::from([(term(14137), 1)]), 2);
    let params = Arc::new(params);
    let expected = original
        .bm25_search_documents(
            terms.clone(),
            params.clone(),
            Operator::Or,
            Arc::new(BlockedRow(87)),
            Arc::new(NoOpMetricsCollector),
            Some(&global),
        )
        .await
        .unwrap();
    assert_eq!(expected.len(), 1);
    assert_eq!(expected[0].row_id, 14137);
    let full_search = full + objects.io_stats_incremental().read_bytes;
    drop(original);
    metadata.clear().await;
    let found = InvertedIndex::search_segment_with_witness_cache(
        store,
        &metadata,
        &witnesses,
        terms,
        params,
        Operator::Or,
        Arc::new(BlockedRow(87)),
        Arc::new(NoOpMetricsCollector),
        &global,
    )
    .await
    .unwrap();
    let sparse_search = objects.io_stats_incremental().read_bytes;
    assert_eq!(found, expected);
    assert!(
        sparse_search < full_search,
        "sparse={sparse_search} full={full_search}"
    );
}

#[tokio::test]
async fn search_segment_with_witness_cache_rejects_list_elements_and_deleted_fragments() {
    let cache = Arc::new(LanceCache::no_cache());
    let store = |name: &str| {
        Arc::new(LanceIndexStore::new(
            Arc::new(ObjectStore::memory()),
            name.into(),
            cache.clone(),
        ))
    };
    let elements = store("elements");
    let mut part = InnerBuilder::new(0, false, TokenSetFormat::default());
    part.tokens.get_or_add("alpha");
    part.posting_lists.push(PostingListBuilder::new(false));
    part.posting_lists[0].add(0, PositionRecorder::Count(1));
    part.docs.append_with_doc_index(0, 1, &[0]).unwrap();
    part.write(elements.as_ref()).await.unwrap();
    write_test_metadata(&elements, vec![0], InvertedIndexParams::default()).await;

    let deleted = store("deleted");
    InvertedIndexBuilder::from_existing_index(
        InvertedIndexParams::default(),
        None,
        vec![],
        TokenSetFormat::default(),
        None,
        RoaringBitmap::from_iter([5]),
    )
    .update(empty_doc_stream(), deleted.as_ref(), None)
    .await
    .unwrap();

    for store in [elements, deleted] {
        let err = InvertedIndex::search_segment_with_witness_cache(
            store,
            &cache,
            &cache,
            Arc::new(Tokens::new(vec!["alpha".into()], DocType::Text)),
            Arc::new(FtsSearchParams::new()),
            Operator::Or,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            &MemBM25Scorer::new(1, 1, HashMap::from([("alpha".into(), 1)])),
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("row documents and no deleted fragments")
        );
    }
}

#[tokio::test]
async fn exact_statistics_qualifies_with_file_metadata_cache_disabled() {
    let metadata = Arc::new(LanceCache::no_cache());
    let witnesses = LanceCache::with_capacity(64 << 10);
    let store = Arc::new(LanceIndexStore::with_format_version(
        Arc::new(ObjectStore::memory()),
        "uncached-fst".into(),
        metadata.clone(),
        lance_file::version::ConcreteFileVersion::V2_2,
    ));
    write_large_dictionary_fixture(&store).await;
    let word = synthetic_dictionary_term(7);
    let tokens = Arc::new(Tokens::new(vec![word.clone()], DocType::Text));
    let result = InvertedIndex::exact_segment_statistics_with_witness_cache(
        store,
        &metadata,
        &witnesses,
        tokens,
        &FtsSearchParams::new(),
        0,
    )
    .await
    .unwrap();
    assert_eq!(result.scorer.token_docs[&word], 1);
    assert_eq!(witnesses.size().await, 1);
}

#[tokio::test]
async fn exact_statistics_reject_known_dictionary_corruption() {
    use std::io::{Seek, SeekFrom, Write};
    let directory = tempfile::tempdir().unwrap();
    let (objects, path) = ObjectStore::from_uri(directory.path().to_str().unwrap())
        .await
        .unwrap();
    let metadata = Arc::new(LanceCache::with_capacity(32 << 20));
    let cache = LanceCache::with_capacity(1 << 20);
    let store = Arc::new(LanceIndexStore::with_format_version(
        objects,
        path,
        metadata.clone(),
        lance_file::version::ConcreteFileVersion::V2_2,
    ));
    write_large_dictionary_fixture(&store).await;
    let term = synthetic_dictionary_term(7);
    let terms = Arc::new(Tokens::new(vec![term.clone()], DocType::Text));
    let params = FtsSearchParams::new();
    let stats = |cache: LanceCache| {
        let (store, terms, params) = (store.clone(), terms.clone(), params.clone());
        async move { InvertedIndex::exact_segment_statistics(store, &cache, terms, &params, 8192).await }
    };
    assert_eq!(
        stats(cache.clone()).await.unwrap().scorer.token_docs[&term],
        1
    );

    // Change one checksum byte in the actual singleton scalar. The term graph
    // remains intact, so an unverified Map::new can still answer the query.
    let name = "part_0_tokens.lance";
    let file = directory.path().join(name);
    let reader = store.open_index_file(name).await.unwrap();
    let batch = reader
        .read_range(0..1, Some(&["_token_fst_bytes"]))
        .await
        .unwrap();
    let bytes = batch["_token_fst_bytes"]
        .as_any()
        .downcast_ref::<arrow_array::LargeBinaryArray>()
        .unwrap()
        .value(0);
    let contents = std::fs::read(&file).unwrap();
    assert_eq!(&contents[28..28 + bytes.len()], bytes);
    // The root page read by this query includes the stored checksum.
    assert_eq!((bytes.len() - 21) / 8192, (bytes.len() - 1) / 8192);
    let mut writer = std::fs::OpenOptions::new().write(true).open(file).unwrap();
    writer
        .seek(SeekFrom::Start((28 + bytes.len() - 1) as u64))
        .unwrap();
    writer.write_all(&[bytes[bytes.len() - 1] ^ 1]).unwrap();
    drop(writer);

    // An already cached unmodified native scalar is still the valid snapshot.
    assert_eq!(
        stats(cache.clone()).await.unwrap().scorer.token_docs[&term],
        1
    );
    metadata.clear().await;
    let ranged = stats(cache.clone()).await.err().map(|e| e.to_string());
    metadata.clear().await;
    let cold = stats(LanceCache::with_capacity(1 << 20))
        .await
        .err()
        .map(|e| e.to_string());
    // Populate the native constant-page cache from the damaged file. The
    // residency probe alone cannot prove these bytes match our saved snapshot.
    metadata.clear().await;
    let original = InvertedIndex::load(store.clone(), None, &cache)
        .await
        .unwrap();
    assert_eq!(
        original
            .bm25_base_scorer(&terms, &params, None)
            .await
            .unwrap()
            .token_docs[&term],
        1
    );
    let resident = stats(cache).await.err().map(|e| e.to_string());
    assert!(
        matches!(ranged.as_deref(), Some(e) if e.contains("page differs from its verified contents")),
        "ranged={ranged:?}, cold={cold:?}, resident={resident:?}"
    );
    assert!(
        matches!(cold.as_deref(), Some(e) if e.contains("invalid FST token dictionary checksum")),
        "{cold:?}"
    );
    assert!(
        matches!(resident.as_deref(), Some(e) if e.contains("resident FST token dictionary differs")),
        "{resident:?}"
    );
}

#[tokio::test]
async fn exact_statistics_accepts_valid_older_lance_dictionary_layout() {
    let store = Arc::new(LanceIndexStore::with_format_version(
        Arc::new(ObjectStore::memory()),
        "older".into(),
        Arc::new(LanceCache::with_capacity(8 << 20)),
        lance_file::version::ConcreteFileVersion::V2_0,
    ));
    write_large_dictionary_fixture(&store).await;
    let cache = LanceCache::with_capacity(1 << 20);
    let params = FtsSearchParams::new();
    for word in [synthetic_dictionary_term(7), synthetic_dictionary_term(13)] {
        let terms = Arc::new(Tokens::new(vec![word.clone()], DocType::Text));
        let result =
            InvertedIndex::exact_segment_statistics(store.clone(), &cache, terms, &params, 0)
                .await
                .unwrap();
        assert_eq!(result.scorer.token_docs[&word], 1);
        assert_eq!(result.scorer.num_docs, 131072);
    }
}

#[tokio::test]
async fn detached_exact_search_bounds_document_readers_to_one_request() {
    let cache = Arc::new(LanceCache::no_cache());
    let store = Arc::new(LanceIndexStore::new(
        Arc::new(ObjectStore::memory()),
        "docs".into(),
        cache.clone(),
    ));
    write_pair_partition(&store, 0, &[("alpha", "beta", 2), ("beta", "gamma", 9)]).await;
    write_test_metadata(&store, vec![0], InvertedIndexParams::default()).await;
    let index = InvertedIndex::load(store.clone(), None, &cache)
        .await
        .unwrap();
    let PartitionDocumentStore::Modern(docs) = &index.partitions[0].docs else {
        panic!()
    };
    assert!(docs.query_reader.is_none());
    let tokens = Arc::new(Tokens::new(
        vec!["alpha".into(), "beta".into()],
        DocType::Text,
    ));
    let plan = index.detach_exact_search(tokens, 8192).unwrap();
    let search = InvertedIndex::load_for_search(store.clone(), None, &cache, Some(&plan), None)
        .await
        .unwrap();
    let PartitionDocumentStore::Modern(docs) = &search.partitions[0].docs else {
        panic!()
    };
    let reader = Arc::downgrade(docs.query_reader.as_ref().unwrap());
    docs.lengths().await.unwrap();
    docs.address_projection().await.unwrap();
    let rebound = docs.with_store(store, None);
    assert!(rebound.query_reader.is_none());
    drop(search);
    assert!(reader.upgrade().is_none());
}

#[tokio::test]
async fn detached_exact_search_caps_long_text_readers_in_metadata_order() {
    let cache = Arc::new(LanceCache::no_cache());
    let store = Arc::new(LanceIndexStore::new(
        Arc::new(ObjectStore::memory()),
        "long-text".into(),
        cache.clone(),
    ));
    // The lowest ID is last, regardless of concurrent partition load order.
    let ids: Vec<u64> = (0..17).rev().collect();
    for &id in &ids {
        write_pair_partition(&store, id, &[("alpha", "beta", 100 + id)]).await;
    }
    let index = load_test_index(store.clone(), ids).await;
    for (count, kind) in [(16, DocType::Text), (17, DocType::Json)] {
        let tokens = Arc::new(Tokens::new(vec!["alpha".into(); count], kind));
        let plan = index.detach_exact_search(tokens, 1 << 20).unwrap();
        assert!(!plan.reuse_docs_reader(false, 0));
        assert!(!plan.sparse_postings());
    }
    let tokens = Arc::new(Tokens::new(vec!["alpha".into()], DocType::Text));
    assert!(
        index
            .detach_exact_search(tokens, 1 << 20)
            .unwrap()
            .sparse_postings()
    );
    let tokens = Arc::new(Tokens::new(vec!["alpha".into(); 17], DocType::Text));
    let plan = index.detach_exact_search(tokens, 1 << 20).unwrap();
    assert!(plan.sparse_postings());
    let search = InvertedIndex::load_for_search(store.clone(), None, &cache, Some(&plan), None)
        .await
        .unwrap();
    assert_eq!(search.partitions.len(), 17);
    let mut readers = Vec::new();
    for part in &search.partitions {
        let PartitionDocumentStore::Modern(docs) = &part.docs else {
            panic!()
        };
        assert_eq!(docs.query_reader.is_some(), part.id() != 0);
        if let Some(reader) = &docs.query_reader {
            readers.push(Arc::downgrade(reader));
        }
        let first = DocId::new(0);
        assert_eq!(docs.lengths().await.unwrap().exact(first), 2);
        let projection = docs.address_projection().await.unwrap();
        assert_eq!(projection.address(first), Some(100 + part.id()));
        assert!(docs.with_store(store.clone(), None).query_reader.is_none());
    }
    assert_eq!(readers.len(), 16);
    drop(search);
    assert!(readers.iter().all(|reader| reader.upgrade().is_none()));
}

#[tokio::test]
async fn detached_exact_search_reopens_only_the_captured_immutable_segment() {
    let objects = Arc::new(ObjectStore::memory());
    let cache = Arc::new(LanceCache::no_cache());
    let store = Arc::new(LanceIndexStore::new(
        objects.clone(),
        "exact".into(),
        cache.clone(),
    ));
    let foreign = Arc::new(LanceIndexStore::new(
        objects,
        "foreign".into(),
        cache.clone(),
    ));
    write_pair_partition(&store, 0, &[("alpha", "beta", 2), ("beta", "gamma", 9)]).await;
    write_pair_partition(
        &store,
        7,
        &[("gamma", "alpha", 21), ("delta", "epsilon", 33)],
    )
    .await;
    write_test_metadata(&store, vec![7, 0], InvertedIndexParams::default()).await;
    let tokens = Arc::new(Tokens::new(
        vec!["alpha".into(), "alpha".into(), "missing".into()],
        DocType::Text,
    ));
    let params = Arc::new(FtsSearchParams::new().with_limit(Some(10)));
    let index = InvertedIndex::load(store.clone(), None, &cache)
        .await
        .unwrap();
    let global = index
        .bm25_base_scorer(&tokens, &params, None)
        .await
        .unwrap();
    let plan = index.detach_exact_search(tokens.clone(), 8192).unwrap();
    let multi = InvertedIndex::load_for_search(store.clone(), None, &cache, Some(&plan), None)
        .await
        .unwrap();
    assert!(multi.partitions.iter().all(
        |part| matches!(&part.docs, PartitionDocumentStore::Modern(d) if d.query_reader.is_none())
    ));
    drop(multi);
    // Both partitions retain a slot for each occurrence, including missing IDs.
    assert_eq!(
        plan.retained_bytes(),
        std::mem::size_of_val(&plan)
            + store.binding_bytes()
            + 2 * (std::mem::size_of::<(u64, Box<[Option<u32>]>)>()
                + tokens.len() * std::mem::size_of::<Option<u32>>())
    );
    assert!(plan.retained_bytes() < plan.size_bytes());
    let ids = LanceCache::with_capacity(1 << 20);
    plan.cache_ids(&ids).await;
    assert_eq!(ids.stats().await.num_entries, 0, "short plans stay inline");
    for count in [57, 113] {
        let words = Arc::new(Tokens::new(
            (0..count).map(|i| format!("word{i}")).collect(),
            DocType::Text,
        ));
        let exact = TokenSet::exact_terms(&words, &vec![Some(0); count]);
        let TokenMap::HashMap(map) = exact.tokens else {
            panic!()
        };
        let buckets = map.capacity().next_power_of_two();
        let table = buckets * (std::mem::size_of::<(String, u32)>() + 1) + 16;
        let text = map.keys().map(String::len).sum::<usize>();
        let wide = index.detach_exact_search(words, usize::MAX).unwrap();
        assert!(wide.size_bytes() - wide.retained_bytes() >= 2 * (table + text));
    }
    assert!(
        index
            .detach_exact_search(tokens.clone(), plan.size_bytes() - 1)
            .is_none()
    );
    assert!(
        index
            .detach_exact_search(tokens.clone(), plan.size_bytes())
            .is_some()
    );
    let oracle = index
        .bm25_search_documents(
            tokens,
            params.clone(),
            Operator::Or,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            Some(&global),
        )
        .await
        .unwrap();
    drop(index);
    let search = |store: Arc<LanceIndexStore>, params| {
        plan.search_documents(
            store,
            &cache,
            params,
            Operator::Or,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            &global,
        )
    };
    assert!(search(foreign, params.clone()).await.is_err());
    assert!(
        search(
            store.clone(),
            Arc::new(FtsSearchParams::new().with_fuzziness(Some(1)))
        )
        .await
        .is_err()
    );
    let found = search(store.clone(), params.clone()).await.unwrap();
    let sorted = |docs: Vec<ScoredDoc>| {
        let mut result = docs
            .into_iter()
            .map(|d| (d.row_id, d.score.0.to_bits()))
            .collect::<Vec<_>>();
        result.sort();
        result
    };
    let actual = sorted(found);
    assert_eq!(actual.iter().map(|p| p.0).collect::<Vec<_>>(), [2, 21]);
    assert_eq!(actual, sorted(oracle));
    store
        .delete_index_file(&posting_file_path(7))
        .await
        .unwrap();
    assert!(search(store, params).await.is_err());
}

#[tokio::test]
async fn cached_exact_ids_rebind_only_the_same_ordered_sequence_and_segment() {
    let objects = Arc::new(ObjectStore::memory());
    let readers = Arc::new(LanceCache::no_cache());
    let directory =
        |objects, name: &str| Arc::new(LanceIndexStore::new(objects, name.into(), readers.clone()));
    let store = directory(objects.clone(), "original");
    // Alpha has a different ID in each partition.
    write_pair_partition(&store, 0, &[("alpha", "beta", 2)]).await;
    write_pair_partition(&store, 7, &[("aardvark", "alpha", 21)]).await;
    let index = load_test_index(store.clone(), vec![7, 0]).await;
    let mut words = vec!["missing".to_owned(); 17];
    words[0] = "alpha".into();
    words[2] = "alpha".into();
    let text = |words| Arc::new(Tokens::new(words, DocType::Text));
    let original = text(words.clone());
    let plan = index
        .detach_exact_search(original.clone(), usize::MAX)
        .unwrap();
    let (max, retained) = (plan.size_bytes(), plan.retained_bytes());
    assert!(index.detach_exact_search(original.clone(), max).is_some());
    assert!(
        index
            .detach_exact_search(original.clone(), max - 1)
            .is_none()
    );
    let small = LanceCache::with_capacity(128 * retained - 1);
    plan.cache_ids(&small).await;
    assert_eq!(small.stats().await.num_entries, 0);
    let cache =
        LanceCache::with_backend(Arc::new(QuickCacheBackend::with_capacity(128 * retained)));
    plan.cache_ids(&cache).await;
    assert_eq!(
        cache.stats().await.size_bytes,
        retained - size_of_val(&plan) + size_of::<lance_core::cache::InternalCacheKey>()
    );
    drop(plan);
    assert_eq!(Arc::strong_count(&original), 1);
    let lookup =
        |tokens, budget| DetachedExactSearch::cached(store.as_ref(), &cache, tokens, budget);
    assert!(lookup(original.clone(), max - 1).await.is_none());
    let mut swapped = words.clone();
    swapped.swap(0, 1);
    assert!(lookup(text(swapped), max).await.is_none());
    let mut repeated = words.clone();
    repeated.push("alpha".into());
    let repeated = text(repeated);
    // One more small ID in each partition costs exactly two retained bytes.
    let longer = index
        .detach_exact_search(repeated.clone(), usize::MAX)
        .unwrap();
    assert_eq!(longer.retained_bytes(), retained + 2);
    let entry = size_of::<(String, u32)>() + 1;
    assert_eq!(
        longer.size_bytes() - max,
        2 * (5 + 3 * entry + "alpha".len())
    );
    assert!(lookup(repeated, max).await.is_none());
    let shifted = Tokens::with_positions(words.clone(), (1..=17).collect(), DocType::Text);
    assert!(lookup(Arc::new(shifted), max).await.is_none());
    for other in [
        directory(objects, "other"),
        directory(Arc::new(ObjectStore::memory()), "original"),
    ] {
        assert!(
            DetachedExactSearch::cached(other.as_ref(), &cache, original.clone(), max)
                .await
                .is_none()
        );
    }
    let plan = lookup(text(words), max).await.unwrap();
    assert_eq!((plan.size_bytes(), plan.retained_bytes()), (max, retained));
    let check = |ids| plan.check_partitions(ids, TokenSetFormat::Fst, index.format_version());
    check(&[0, 7]).unwrap();
    assert!(check(&[0, 8]).is_err());
    assert!(plan.partition_terms(8).is_err());

    let params = Arc::new(FtsSearchParams::new().with_limit(Some(10)));
    let global = MemBM25Scorer::new(100, 30, HashMap::from([("alpha".into(), 12)]));
    let expected = index
        .bm25_search_documents(
            original,
            params.clone(),
            Operator::Or,
            Arc::new(BlockedRow(2)),
            Arc::new(NoOpMetricsCollector),
            Some(&global),
        )
        .await
        .unwrap();
    assert_eq!(expected.len(), 1);
    assert_eq!(expected[0].row_id, 21);
    drop(index);
    store.delete_index_file(&token_file_path(7)).await.unwrap();
    let actual = plan
        .search_documents(
            store,
            &readers,
            params,
            Operator::Or,
            Arc::new(BlockedRow(2)),
            Arc::new(NoOpMetricsCollector),
            &global,
        )
        .await
        .unwrap();
    assert_eq!(actual.len(), 1);
    assert_eq!(actual[0].row_id, 21);
    assert_eq!(actual[0].score.0.to_bits(), expected[0].score.0.to_bits());
}

#[tokio::test]
async fn single_term_cache_rechecks_store_mask_and_global_statistics() {
    let rows = LanceCache::with_capacity(1 << 20);
    let cache = Arc::new(LanceCache::no_cache());
    let tokens = Arc::new(Tokens::new(vec!["spruce".into()], DocType::Text));
    let first = MemBM25Scorer::new(24, 12, HashMap::from([("spruce".into(), 4)]));
    let second = MemBM25Scorer::new(100, 30, HashMap::from([("spruce".into(), 17)]));
    for base in [0, 20] {
        let objects = Arc::new(ObjectStore::memory());
        let store = Arc::new(LanceIndexStore::new(
            objects.clone(),
            "shared-path".into(),
            cache.clone(),
        ));
        write_pair_partition(
            &store,
            0,
            &[("ash", "spruce", base), ("spruce", "yew", base + 7)],
        )
        .await;
        let original = load_test_index(store.clone(), vec![0]).await;
        let plan_ref = original.detach_exact_search(tokens.clone(), 8192).unwrap();
        let search = |plan: bool, blocked, scorer: MemBM25Scorer| {
            let plan = plan.then_some(&plan_ref);
            let tokens = tokens.clone();
            let store = store.clone();
            let cache = &cache;
            let rows = &rows;
            async move {
                InvertedIndex::search_single_term_segment(
                    store,
                    cache,
                    cache,
                    rows,
                    tokens,
                    plan,
                    10,
                    Arc::new(BlockedRow(blocked)),
                    Arc::new(NoOpMetricsCollector),
                    &scorer,
                )
                .await
                .unwrap()
            }
        };
        let addresses = |term: &'static str| {
            InvertedIndex::cached_single_term_addresses(store.as_ref(), &rows, term)
        };
        assert_eq!(addresses("spruce").await.unwrap(), None);
        let initial = search(true, base, first.clone()).await;
        assert_eq!(addresses("ash").await.unwrap(), None);
        assert_eq!(
            addresses("spruce").await.unwrap(),
            Some(vec![base, base + 7])
        );
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].row_id, base + 7);
        let expected = original
            .bm25_search_documents(
                tokens.clone(),
                Arc::new(FtsSearchParams::new().with_limit(Some(10))),
                Operator::Or,
                Arc::new(BlockedRow(base + 7)),
                Arc::new(NoOpMetricsCollector),
                Some(&second),
            )
            .await
            .unwrap();
        objects.io_stats_incremental();
        let hit = search(false, base + 7, second.clone()).await;
        assert_eq!(objects.io_stats_incremental().read_bytes, 0);
        assert_eq!(hit, expected);
        assert_ne!(initial[0].score, hit[0].score);
    }
}

#[tokio::test]
async fn sparse_match_checks_total_tokens_before_caching_rows() -> Result<()> {
    let cache = Arc::new(LanceCache::no_cache());
    let rows = LanceCache::with_capacity(1 << 20);
    let store = Arc::new(LanceIndexStore::new(
        Arc::new(ObjectStore::memory()),
        "wrong-total".into(),
        cache.clone(),
    ));
    // A single match in twenty documents would normally permit a sparse length read.
    let docs: Vec<_> = (0..20)
        .map(|i| (if i == 0 { "spruce" } else { "ash" }, "yew", i))
        .collect();
    write_pair_partition(&store, 0, &docs).await;
    write_test_metadata(&store, vec![0], InvertedIndexParams::default()).await;
    let schema = Arc::new(Schema::new(vec![
        Field::new(ROW_ID, DataType::UInt64, false),
        Field::new(NUM_TOKEN_COL, DataType::UInt32, false),
    ]));
    let mut writer = store
        .new_index_file(&doc_file_path(0), schema.clone())
        .await?;
    writer
        .write_record_batch(RecordBatch::try_new(
            schema,
            vec![
                Arc::new(UInt64Array::from_iter_values(0..20)),
                Arc::new(UInt32Array::from(vec![2; 20])),
            ],
        )?)
        .await?;
    writer
        .finish_with_metadata(HashMap::from([("total_tokens".into(), "41".into())]))
        .await?;
    let tokens = Arc::new(Tokens::new(vec!["spruce".into()], DocType::Text));
    let global = MemBM25Scorer::new(41, 20, HashMap::from([("spruce".into(), 1)]));
    for _ in 0..2 {
        let error = InvertedIndex::search_single_term_segment(
            store.clone(),
            &cache,
            &cache,
            &rows,
            tokens.clone(),
            None,
            5,
            Arc::new(NoFilter),
            Arc::new(NoOpMetricsCollector),
            &global,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("sums to 40"), "{error}");
        assert_eq!(rows.size_bytes().await, 0);
    }
    Ok(())
}
