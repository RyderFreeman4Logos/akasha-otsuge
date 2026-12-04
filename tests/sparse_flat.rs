// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright The Lance Authors

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use arrow_array::{
    Array, FixedSizeListArray, Float32Array, RecordBatch, RecordBatchIterator, UInt32Array,
};
use arrow_schema::{DataType, Field, Schema};
use futures::TryStreamExt;
use lance::Dataset;
use lance::index::{
    DatasetIndexExt, DatasetIndexInternalExt, PreFilter, vector::VectorIndexParams,
};
use lance_index::{
    IndexType,
    metrics::{LocalMetricsCollector, MetricsCollector},
    vector::{Query, VectorIndex, ivf::IvfBuildParams},
};
use lance_io::scheduler::IoStats;
use lance_select::{RowAddrMask, RowAddrTreeMap};
use tokio::sync::Notify;

const DIM: i32 = 1024;

async fn wide_flat_fixture() -> Dataset {
    wide_flat_fixture_with_rows(128).await
}

async fn wide_flat_fixture_with_rows(rows: u32) -> Dataset {
    wide_flat_fixture_with_centers(rows, &[64.0]).await
}

async fn wide_flat_fixture_with_centers(rows: u32, centers: &[f32]) -> Dataset {
    let item = Arc::new(Field::new("item", DataType::Float32, true));
    let schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::UInt32, false),
        Field::new("vector", DataType::FixedSizeList(item.clone(), DIM), false),
    ]));
    let ids = UInt32Array::from_iter_values(0..rows);
    let values = Float32Array::from_iter_values(
        (0..rows).flat_map(|id| std::iter::repeat_n(id as f32, DIM as usize)),
    );
    let vectors = FixedSizeListArray::try_new(item.clone(), DIM, Arc::new(values), None).unwrap();
    let batch =
        RecordBatch::try_new(schema.clone(), vec![Arc::new(ids), Arc::new(vectors)]).unwrap();
    let mut dataset = Dataset::write(
        RecordBatchIterator::new([Ok(batch)].into_iter(), schema),
        "memory://",
        None,
    )
    .await
    .unwrap();
    let mut ivf = IvfBuildParams::new(centers.len());
    let center = FixedSizeListArray::try_new(
        item,
        DIM,
        Arc::new(Float32Array::from_iter_values(
            centers
                .iter()
                .flat_map(|&center| std::iter::repeat_n(center, DIM as usize)),
        )),
        None,
    )
    .unwrap();
    ivf.centroids = Some(Arc::new(center));
    let params = VectorIndexParams::with_ivf_flat_params("l2".try_into().unwrap(), ivf);
    dataset
        .create_index(
            &["vector"],
            IndexType::Vector,
            Some("flat".into()),
            &params,
            true,
        )
        .await
        .unwrap();

    dataset
}

#[tokio::test]
async fn sparse_flat_gather_preserves_other_scopes_and_deletions() {
    let mut dataset = wide_flat_fixture().await;
    async fn query(dataset: &Dataset, predicate: &str) -> Vec<u32> {
        let mut scan = dataset.scan();
        scan.nearest("vector", &Float32Array::from(vec![0.0; DIM as usize]), 3)
            .unwrap()
            .nprobes(1)
            .prefilter(true)
            .filter(predicate)
            .unwrap()
            .project(&["id"])
            .unwrap();
        let batches: Vec<_> = scan
            .try_into_stream()
            .await
            .unwrap()
            .try_collect()
            .await
            .unwrap();
        batches
            .iter()
            .flat_map(|batch| {
                batch
                    .column_by_name("id")
                    .unwrap()
                    .as_any()
                    .downcast_ref::<UInt32Array>()
                    .unwrap()
                    .values()
                    .iter()
                    .copied()
            })
            .collect()
    }
    let mut scoped_plan = dataset.scan();
    scoped_plan
        .nearest("vector", &Float32Array::from(vec![0.0; DIM as usize]), 3)
        .unwrap()
        .nprobes(1)
        .prefilter(true)
        .filter("id % 8 = 3")
        .unwrap()
        .project(&["id"])
        .unwrap();
    let plan = scoped_plan.analyze_plan().await.unwrap();
    assert!(plan.contains("index_comparisons=16"), "{plan}");
    let snapshot = dataset.clone();
    assert_eq!(query(&dataset, "id % 8 = 3").await, [3, 11, 19]);
    assert!(query(&dataset, "id = 150").await.is_empty());
    assert_eq!(query(&dataset, "id % 8 = 2").await, [2, 10, 18]);
    dataset.delete("id = 3").await.unwrap();
    assert_eq!(query(&dataset, "id % 8 = 3").await, [11, 19, 27]);
    assert_eq!(query(&snapshot, "id % 8 = 3").await, [3, 11, 19]);
    assert_eq!(query(&dataset, "true").await, [0, 1, 2]);
    assert_eq!(query(&dataset, "id % 8 = 3").await, [11, 19, 27]);
    assert_eq!(query(&snapshot, "id % 8 = 3").await, [3, 11, 19]);
}

fn wide_query() -> Query {
    Query {
        column: "vector".into(),
        key: Arc::new(Float32Array::from(vec![0.0; DIM as usize])),
        k: 3,
        lower_bound: None,
        upper_bound: None,
        minimum_nprobes: 1,
        maximum_nprobes: Some(1),
        ef: None,
        refine_factor: None,
        metric_type: None,
        use_index: true,
        query_parallelism: 1,
        dist_q_c: 0.0,
        approx_mode: Default::default(),
    }
}

async fn check_full_partition_load_overlaps_readiness(needs_coverage: bool) {
    struct WaitForPartition {
        metrics: Arc<LocalMetricsCollector>,
        needs_coverage: bool,
    }

    #[async_trait::async_trait]
    impl PreFilter for WaitForPartition {
        async fn wait_for_ready(&self) -> lance::Result<()> {
            // Readiness is released by this query's actual native cold partition load.
            tokio::time::timeout(Duration::from_secs(3), async {
                while self.metrics.parts_loaded.load(Ordering::Relaxed) == 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await
            .expect("wide full partition must start loading before filter readiness");
            Ok(())
        }

        fn is_empty(&self) -> bool {
            !self.needs_coverage
        }
        fn needs_partition_row_ids(&self) -> bool {
            self.needs_coverage
        }
        fn is_empty_for(&self, _: &RowAddrTreeMap) -> bool {
            true
        }
        fn mask(&self) -> Arc<RowAddrMask> {
            panic!("this filter does not supply an allow-list")
        }
        fn filter_row_ids<'a>(&self, _: Box<dyn Iterator<Item = &'a u64> + 'a>) -> Vec<u64> {
            panic!("all rows in the partition are eligible")
        }
    }

    let dataset = wide_flat_fixture().await;
    let indices = dataset.load_indices_by_name("flat").await.unwrap();
    let metrics = Arc::new(LocalMetricsCollector::default());
    let index = dataset
        .open_vector_index("vector", &indices[0].uuid, metrics.as_ref())
        .await
        .unwrap();
    let query = wide_query();
    let filter = Arc::new(WaitForPartition {
        metrics: metrics.clone(),
        needs_coverage,
    });
    let result = index
        .search_in_partition(0, &query, filter, metrics.as_ref())
        .await
        .unwrap();
    assert_eq!(result.num_rows(), 3);
}

#[tokio::test]
async fn full_flat_partition_load_overlaps_empty_filter_readiness() {
    check_full_partition_load_overlaps_readiness(false).await;
}

#[tokio::test]
async fn full_flat_partition_load_overlaps_ownership_filter_readiness() {
    check_full_partition_load_overlaps_readiness(true).await;
}

#[derive(Default)]
struct SearchReads {
    io: IoStats,
    loads: AtomicUsize,
}

impl MetricsCollector for SearchReads {
    fn record_index_loads(&self, _: usize) {}
    fn record_comparisons(&self, _: usize) {}
    fn record_parts_loaded(&self, count: usize) {
        self.loads.fetch_add(count, Ordering::Relaxed);
    }
    fn io_stats(&self) -> Option<IoStats> {
        Some(self.io.clone())
    }
}

struct GatedFilter {
    gate: Option<Arc<Notify>>,
    fail: bool,
    ready: AtomicBool,
    mask: Arc<RowAddrMask>,
}

impl GatedFilter {
    fn new(mask: RowAddrMask, gate: Option<Arc<Notify>>, fail: bool) -> Arc<Self> {
        Arc::new(Self {
            gate,
            fail,
            ready: AtomicBool::new(false),
            mask: Arc::new(mask),
        })
    }
}

#[async_trait::async_trait]
impl PreFilter for GatedFilter {
    async fn wait_for_ready(&self) -> lance::Result<()> {
        if !self.ready.load(Ordering::Acquire) {
            if let Some(gate) = &self.gate {
                gate.notified().await;
            }
            if self.fail {
                return Err(lance::Error::invalid_input("filter readiness failed"));
            }
            self.ready.store(true, Ordering::Release);
        }
        Ok(())
    }
    fn is_empty(&self) -> bool {
        false
    }
    fn mask(&self) -> Arc<RowAddrMask> {
        assert!(
            self.ready.load(Ordering::Acquire),
            "mask accessed before readiness"
        );
        self.mask.clone()
    }
    fn filter_row_ids<'a>(&self, rows: Box<dyn Iterator<Item = &'a u64> + 'a>) -> Vec<u64> {
        self.mask().selected_indices(rows)
    }
}

async fn open_wide_index(dataset: &Dataset) -> Arc<dyn VectorIndex> {
    let indices = dataset.load_indices_by_name("flat").await.unwrap();
    dataset
        .open_vector_index(
            "vector",
            &indices[0].uuid,
            &LocalMetricsCollector::default(),
        )
        .await
        .unwrap()
}

enum ProbePlan {
    Direct,
    Heap(&'static [u32]),
}
use ProbePlan::{Direct, Heap};

async fn flat_hits(
    index: Arc<dyn VectorIndex>,
    plan: ProbePlan,
    filter: Arc<GatedFilter>,
    metrics: Arc<SearchReads>,
) -> lance::Result<Vec<u64>> {
    let query = wide_query();
    let batches = if let Heap(probes) = plan {
        index
            .search_partitions(
                query,
                Arc::new(UInt32Array::from(probes.to_vec())),
                Arc::new(Float32Array::from(vec![0.0; probes.len()])),
                0,
                probes.len(),
                filter,
                None,
                metrics,
            )
            .await?
            .try_collect::<Vec<_>>()
            .await?
    } else {
        vec![
            index
                .search_in_partition(0, &query, filter, metrics.as_ref())
                .await?,
        ]
    };
    // Individual index batches are unordered. The dataset's final TopK orders by distance.
    let mut hits = Vec::new();
    for batch in &batches {
        let ids = batch
            .column_by_name("_rowid")
            .unwrap()
            .as_any()
            .downcast_ref::<arrow_array::UInt64Array>()
            .unwrap();
        let distance = batch
            .column_by_name("_distance")
            .unwrap()
            .as_any()
            .downcast_ref::<Float32Array>()
            .unwrap();
        hits.extend(
            ids.values()
                .iter()
                .copied()
                .zip(distance.values().iter().copied()),
        );
    }
    hits.sort_by(|(a_id, a), (b_id, b)| a.total_cmp(b).then(a_id.cmp(b_id)));
    Ok(hits.into_iter().map(|(id, _)| id).collect())
}

async fn wait_for_projected_io(metrics: &SearchReads) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while metrics.io.snapshot().requests == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("a native projected row-ID read must begin before filter readiness");
    let before = metrics.io.snapshot();
    assert!(before.bytes_read > 0 && before.bytes_read < (128 * DIM * 4) as u64);
    assert_eq!(metrics.loads.load(Ordering::Relaxed), 0);
}

fn allowed(rows: impl IntoIterator<Item = u64>) -> RowAddrMask {
    RowAddrMask::from_allowed(rows.into_iter().collect())
}

async fn pending_hits(
    index: Arc<dyn VectorIndex>,
    plan: ProbePlan,
    mask: RowAddrMask,
    fail: bool,
) -> lance::Result<Vec<u64>> {
    let gate = Arc::new(Notify::new());
    let metrics = Arc::new(SearchReads::default());
    let query = flat_hits(
        index,
        plan,
        GatedFilter::new(mask, Some(gate.clone()), fail),
        metrics.clone(),
    );
    let grant = async {
        wait_for_projected_io(&metrics).await;
        gate.notify_one();
    };
    tokio::join!(query, grant).0
}

#[tokio::test]
async fn pending_nonempty_filter_overlaps_a_cold_direct_read() {
    let data = wide_flat_fixture().await;
    assert_eq!(
        pending_hits(
            open_wide_index(&data).await,
            Direct,
            allowed([3, 11, 19]),
            false
        )
        .await
        .unwrap(),
        [3, 11, 19]
    );
}

#[tokio::test]
async fn pending_nonempty_filter_overlaps_a_cold_global_heap_read() {
    let data = wide_flat_fixture_with_rows(4100).await;
    assert_eq!(
        pending_hits(
            open_wide_index(&data).await,
            Heap(&[0]),
            allowed([3, 4096, 4098]),
            false
        )
        .await
        .unwrap(),
        [3, 4096, 4098]
    );
}

#[tokio::test]
async fn pending_empty_block_only_and_dense_masks_keep_their_scope() {
    for (mask, expected) in [
        (allowed([]), vec![]),
        (
            RowAddrMask::from_block([0, 1].into_iter().collect()),
            vec![2, 3, 4],
        ),
        (allowed(8..128), vec![8, 9, 10]),
    ] {
        let data = wide_flat_fixture().await;
        assert_eq!(
            pending_hits(open_wide_index(&data).await, Heap(&[0]), mask, false)
                .await
                .unwrap(),
            expected
        );
    }
}

#[tokio::test]
async fn ready_empty_and_cached_pending_searches_skip_row_id_io() {
    let data = wide_flat_fixture().await;
    let index = open_wide_index(&data).await;
    let metrics = Arc::new(SearchReads::default());
    assert!(
        flat_hits(
            index.clone(),
            Heap(&[0]),
            GatedFilter::new(allowed([]), None, false),
            metrics.clone()
        )
        .await
        .unwrap()
        .is_empty()
    );
    assert_eq!(metrics.io.snapshot().bytes_read, 0);

    // Dense fallback populates the full-partition cache. Another scope can use that
    // partition even if its own allow-list is unavailable on the first poll.
    assert_eq!(
        flat_hits(
            index.clone(),
            Heap(&[0]),
            GatedFilter::new(allowed(8..128), None, false),
            metrics.clone()
        )
        .await
        .unwrap(),
        [8, 9, 10]
    );
    let gate = Arc::new(Notify::new());
    let reads = Arc::new(SearchReads::default());
    let mut query = Box::pin(flat_hits(
        index,
        Heap(&[0]),
        GatedFilter::new(allowed([3, 11, 19]), Some(gate.clone()), false),
        reads.clone(),
    ));
    assert!(futures::poll!(query.as_mut()).is_pending());
    gate.notify_one();
    assert_eq!(query.await.unwrap(), [3, 11, 19]);
    assert_eq!(reads.io.snapshot().bytes_read, 0);
    assert_eq!(reads.loads.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn filter_errors_and_cancellation_never_use_the_pending_mask() {
    let data = wide_flat_fixture().await;
    let index = open_wide_index(&data).await;
    let metrics = Arc::new(SearchReads::default());
    let failed = flat_hits(
        index.clone(),
        Direct,
        GatedFilter::new(allowed([3]), None, true),
        metrics.clone(),
    )
    .await
    .unwrap_err();
    assert!(failed.to_string().contains("filter readiness failed"));
    assert_eq!(metrics.io.snapshot().bytes_read, 0);
    let failed = pending_hits(index.clone(), Heap(&[0]), allowed([3]), true)
        .await
        .unwrap_err();
    assert!(failed.to_string().contains("filter readiness failed"));

    let filter = GatedFilter::new(allowed([3]), Some(Arc::new(Notify::new())), false);
    let mut query = Box::pin(flat_hits(
        index.clone(),
        Direct,
        filter.clone(),
        metrics.clone(),
    ));
    tokio::select! {
        _ = &mut query => panic!("query completed before readiness"),
        _ = wait_for_projected_io(&metrics) => (),
    }
    drop(query);
    assert_eq!(Arc::strong_count(&filter), 1);
    assert!(!filter.ready.load(Ordering::Acquire));
    assert_eq!(metrics.loads.load(Ordering::Relaxed), 0);
    assert_eq!(
        pending_hits(index, Direct, allowed([4]), false)
            .await
            .unwrap(),
        [4]
    );
}

#[tokio::test]
async fn cached_probe_does_not_serialize_the_next_cold_probe() {
    let data = wide_flat_fixture_with_centers(128, &[32.0, 96.0]).await;
    let index = open_wide_index(&data).await;
    let dense = GatedFilter::new(allowed(0..128), None, false);
    let first = flat_hits(
        index.clone(),
        Direct,
        dense,
        Arc::new(SearchReads::default()),
    )
    .await
    .unwrap();
    assert_eq!(first, [0, 1, 2]);
    let scope = allowed([3, 66, 77]);
    let hits = if lance_core::utils::tokio::get_num_compute_intensive_cpus() > 1 {
        pending_hits(index, Heap(&[0, 1]), scope, false)
            .await
            .unwrap()
    } else {
        // With a single prepare slot, the second probe is outside the window.
        let gate = Arc::new(Notify::new());
        let metrics = Arc::new(SearchReads::default());
        let filter = GatedFilter::new(scope, Some(gate.clone()), false);
        let mut query = Box::pin(flat_hits(index, Heap(&[0, 1]), filter, metrics.clone()));
        assert!(futures::poll!(query.as_mut()).is_pending());
        assert_eq!(metrics.io.snapshot().requests, 0);
        gate.notify_one();
        query.await.unwrap()
    };
    assert_eq!(hits, [3, 66, 77]);
}
