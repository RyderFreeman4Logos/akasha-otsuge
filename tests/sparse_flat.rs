// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright The Lance Authors

use std::sync::Arc;

use arrow_array::{
    Array, FixedSizeListArray, Float32Array, RecordBatch, RecordBatchIterator, UInt32Array,
};
use arrow_schema::{DataType, Field, Schema};
use futures::TryStreamExt;
use lance::Dataset;
use lance::index::{DatasetIndexExt, vector::VectorIndexParams};
use lance_index::{IndexType, vector::ivf::IvfBuildParams};

const DIM: i32 = 1024;

async fn wide_flat_fixture() -> Dataset {
    let item = Arc::new(Field::new("item", DataType::Float32, true));
    let schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::UInt32, false),
        Field::new("vector", DataType::FixedSizeList(item.clone(), DIM), false),
    ]));
    let ids = UInt32Array::from_iter_values(0..128);
    let values = Float32Array::from_iter_values(
        (0..128).flat_map(|id| std::iter::repeat_n(id as f32, DIM as usize)),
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
    let mut ivf = IvfBuildParams::new(1);
    let center = FixedSizeListArray::try_new(
        item,
        DIM,
        Arc::new(Float32Array::from(vec![64.0; DIM as usize])),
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

async fn check_full_partition_load_overlaps_readiness(needs_coverage: bool) {
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use lance::index::{DatasetIndexInternalExt, PreFilter};
    use lance_index::{metrics::LocalMetricsCollector, vector::Query};
    use lance_select::{RowAddrMask, RowAddrTreeMap};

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
    let query = Query {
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
    };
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
