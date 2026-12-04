use super::*;
use arrow_array::Float32Array;
use lance::{
    Dataset,
    dataset::scanner::Scanner,
    index::{DatasetIndexExt, DatasetIndexInternalExt},
};

const MAX_SEGMENTS: usize = 4;
const MAX_FILE_BYTES: u64 = 8 << 20;
// Largest native fanout measured under the 512 MiB profile; the older 259-segment case stalled.
const MAX_SPARSE_NATIVE_SEGMENTS: usize = 184;
// The measured snapshot held 1M live rows and 5.81 GiB of flat index files.
const MAX_SPARSE_NATIVE_INDEX_BYTES: u64 = 6 << 30;

pub(in crate::retrieval) async fn search(
    dataset: &Dataset,
    query: &[f32],
    filter: &str,
    limit: usize,
    authorize: &impl Fn() -> Result<()>,
) -> Result<Option<Vec<(String, u64)>>> {
    let column = dataset.schema().field_id("vector").map_err(index_error)? as u32;
    // Legacy manifests may lack the coverage metadata required for index descriptions.
    // The ordinary native scanner can still read these tables.
    let Ok(indices) = dataset.describe_indices(None).await else {
        return Ok(None);
    };
    let mut matching = indices.iter().filter(|index| index.field_ids() == [column]);
    let Some(index) = matching.next() else {
        return Ok(None);
    };
    if matching.next().is_some() || !index.index_type().eq_ignore_ascii_case("IVF_FLAT") {
        return Ok(None);
    }
    let segments = index.segments();
    if segments.len() < 2 || segments.iter().any(|s| s.fragment_bitmap.is_none()) {
        return Ok(None);
    }
    // The native wide FLAT reader can gather sparse matches before decoding vector values.
    // A configured scope list alone says nothing about how many physical rows a scope owns.
    if (1024..=1536).contains(&query.len())
        && (MAX_SEGMENTS + 1..=MAX_SPARSE_NATIVE_SEGMENTS).contains(&segments.len())
        && index
            .total_size_bytes()
            .is_some_and(|bytes| bytes <= MAX_SPARSE_NATIVE_INDEX_BYTES)
        && !dataset.manifest().uses_stable_row_ids()
        && !indices
            .iter()
            .any(|i| i.name() == lance_index::frag_reuse::FRAG_REUSE_INDEX_NAME)
        && segments.iter().all(|s| {
            s.index_details == segments[0].index_details
                && s.files.as_ref().is_some_and(|files| {
                    files
                        .iter()
                        .any(|f| f.path == "auxiliary.idx" && f.size_bytes > 0)
                })
        })
        && let Ok(scope_id) = dataset.schema().field_id("scope")
        && let Some(scope_index) = indices.iter().find(|i| {
            i.field_ids() == [scope_id as u32] && i.index_type().eq_ignore_ascii_case("BTree")
        })
        && let Some(rows) = dataset
            .iter_fragments()
            .try_fold(0u64, |total, f| total.checked_add(f.num_rows()? as u64))
        && rows > 0
        && rows == index.rows_indexed()
        && rows == scope_index.rows_indexed()
    {
        authorize()?;
        if dataset
            .unindexed_fragments(index.name())
            .await
            .is_ok_and(|tail| tail.is_empty())
            && dataset
                .unindexed_fragments(scope_index.name())
                .await
                .is_ok_and(|tail| tail.is_empty())
            && dataset
                .count_rows(Some(filter.to_owned()))
                .await
                .is_ok_and(|matches| (matches as u64) <= rows / 4)
        {
            return Ok(None);
        }
    }
    // An oversized or unmeasured segment runs alone. The byte limit describes stored index
    // files; vector decoding, the query engine and its result buffers have separate costs.
    let query = Float32Array::from(query.to_vec());
    let scanner = || -> Result<Scanner> {
        let mut scan = dataset.scan();
        scan.nearest("vector", &query, limit)
            .map_err(index_error)?
            .distance_metric(DistanceType::Cosine.into())
            .nprobes(16)
            .prefilter(true)
            .with_row_id();
        scan.filter(filter).map_err(index_error)?;
        scan.project(&["_distance", "_rowid"])
            .map_err(index_error)?;
        Ok(scan)
    };
    let mut best = Vec::new();
    let mut rest = segments;
    while !rest.is_empty() {
        let count = batch_len(rest.iter().map(|segment| {
            segment.files.as_ref().and_then(|files| {
                (!files.is_empty()).then(|| {
                    files
                        .iter()
                        .fold(0u64, |n, file| n.saturating_add(file.size_bytes))
                })
            })
        }));
        // The ordinary query already runs one bounded native group and covers its unindexed tail.
        if count == segments.len() {
            return Ok(None);
        }
        let (group, next) = rest.split_at(count);
        authorize()?;
        let mut scanner = scanner()?;
        scanner
            .with_index_segments(group.iter().map(|s| s.uuid).collect())
            .map_err(index_error)?;
        collect(&mut scanner, limit, &mut best).await?;
        rest = next;
    }
    authorize()?;
    let unindexed = dataset
        .unindexed_fragments(index.name())
        .await
        .map_err(index_error)?;
    let mut rest = unindexed.as_slice();
    while !rest.is_empty() {
        let count = batch_len(rest.iter().map(|fragment| {
            fragment
                .physical_rows
                .map(|rows| (rows as u64).saturating_mul(query.len() as u64 * 4 + 32))
        }));
        let (group, next) = rest.split_at(count);
        authorize()?;
        let mut scanner = scanner()?;
        scanner.with_fragments(group.to_vec()).use_index(false);
        collect(&mut scanner, limit, &mut best).await?;
        rest = next;
    }
    if best.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let row_ids: Vec<_> = best.into_iter().map(|(_, id)| id).collect();
    let projection =
        lance::dataset::ProjectionRequest::from_columns(["id", "revision"], dataset.schema());
    authorize()?;
    let projected = dataset
        .take_rows(&row_ids, projection)
        .await
        .map_err(index_error)?;
    let ids = projected
        .column_by_name("id")
        .and_then(|a| a.as_any().downcast_ref::<StringArray>())
        .ok_or_else(|| error("INDEX_CORRUPT"))?;
    let revisions = projected
        .column_by_name("revision")
        .and_then(|a| a.as_any().downcast_ref::<UInt64Array>())
        .ok_or_else(|| error("INDEX_CORRUPT"))?;
    if projected.num_rows() != row_ids.len() || ids.null_count() != 0 || revisions.null_count() != 0
    {
        return Err(error("INDEX_CORRUPT"));
    }
    Ok(Some(
        (0..ids.len())
            .map(|i| (ids.value(i).to_owned(), revisions.value(i)))
            .collect(),
    ))
}

fn batch_len(sizes: impl Iterator<Item = Option<u64>>) -> usize {
    let mut bytes = 0u64;
    let mut count = 0;
    for size in sizes.take(MAX_SEGMENTS) {
        let size = size.filter(|&s| s != 0).unwrap_or(u64::MAX);
        if count > 0 && bytes.saturating_add(size) > MAX_FILE_BYTES {
            break;
        }
        bytes = bytes.saturating_add(size);
        count += 1;
    }
    count
}

async fn collect(scan: &mut Scanner, limit: usize, best: &mut Vec<(f32, u64)>) -> Result<()> {
    let mut stream = scan.try_into_stream().await.map_err(index_error)?;
    while let Some(batch) = stream.try_next().await.map_err(index_error)? {
        let dist = batch
            .column_by_name("_distance")
            .and_then(|a| a.as_any().downcast_ref::<Float32Array>())
            .ok_or_else(|| error("INDEX_CORRUPT"))?;
        let rowids = batch
            .column_by_name("_rowid")
            .and_then(|a| a.as_any().downcast_ref::<UInt64Array>())
            .ok_or_else(|| error("INDEX_CORRUPT"))?;
        if dist.null_count() != 0 || rowids.null_count() != 0 {
            return Err(error("INDEX_CORRUPT"));
        }
        for i in 0..batch.num_rows() {
            let d = dist.value(i);
            if !d.is_finite() {
                return Err(error("INDEX_CORRUPT"));
            }
            best.push((d, rowids.value(i)));
        }
    }
    // This is the same global distance/row-id tiebreak as the native ANN TopK.
    best.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut seen = std::collections::HashSet::with_capacity(best.len());
    best.retain(|row| seen.insert(row.1));
    best.truncate(limit);
    Ok(())
}

// Reuse one centroid model across disjoint native fragment groups. Lance commits each
// group separately, so a crash can resume from its actual fragment coverage.
pub(in crate::retrieval) async fn cover_fragments(
    table: &Table,
    limit: usize,
    authorize: &(impl Fn() -> Result<()> + Sync),
) -> Result<()> {
    use lance::index::vector::VectorIndexParams;
    use lance_index::{
        IndexType, metrics::NoOpMetricsCollector, vector::ivf::builder::IvfBuildParams,
    };
    let wrapper = table.dataset().ok_or_else(|| error("INDEX_MISSING"))?;
    let mut dataset = (*wrapper.get().await.map_err(index_error)?).clone();
    let missing = dataset
        .unindexed_fragments("vector_idx")
        .await
        .map_err(index_error)?;
    let mut fragments = missing.iter().peekable();
    while fragments.peek().is_some() {
        authorize()?;
        let mut ids = Vec::new();
        let mut rows = 0usize;
        while let Some(fragment) = fragments.peek() {
            let count = match fragment.physical_rows {
                Some(rows) => rows,
                None => dataset
                    .get_fragment(fragment.id as usize)
                    .ok_or_else(|| error("INDEX_CORRUPT"))?
                    .physical_rows()
                    .await
                    .map_err(index_error)?,
            };
            // A physical fragment is indivisible. A larger historical fragment runs alone.
            if rows != 0 && rows.saturating_add(count) > limit {
                break;
            }
            ids.push(u32::try_from(fragment.id).map_err(|_| error("INDEX_CORRUPT"))?);
            rows = rows.saturating_add(count);
            fragments.next();
        }
        let existing = dataset
            .load_indices_by_name("vector_idx")
            .await
            .map_err(index_error)?;
        let mut ivf = if let Some(index) = existing.first() {
            let native = dataset
                .open_vector_index("vector", &index.uuid, &NoOpMetricsCollector)
                .await
                .map_err(index_error)?;
            let centroids = native
                .ivf_model()
                .centroids
                .clone()
                .ok_or_else(|| error("INDEX_CORRUPT"))?;
            IvfBuildParams::try_with_centroids(centroids.len(), Arc::new(centroids))
                .map_err(index_error)?
        } else {
            let partitions = ((rows as f64).sqrt() as usize)
                .clamp(1, 1024)
                .min((limit / 16).max(1));
            IvfBuildParams::new(partitions)
        };
        ivf.max_iters = 20;
        ivf.sample_rate = 16;
        ivf.streaming_sample_rate = Some(2);
        ivf.shuffle_partition_batches = 1;
        ivf.shuffle_partition_concurrency = 1;
        let params = VectorIndexParams::with_ivf_flat_params(DistanceType::Cosine.into(), ivf);
        let segment = dataset
            .create_index_builder(&["vector"], IndexType::Vector, &params)
            .name("vector_idx".into())
            .replace(true)
            .fragments(ids)
            .execute_uncommitted()
            .await
            .map_err(index_error)?;
        authorize()?;
        dataset
            .commit_existing_index_segments("vector_idx", "vector", vec![segment])
            .await
            .map_err(index_error)?;
        wrapper.update(dataset.clone());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_bound_count_and_known_bytes_and_isolate_unknown_large_files() {
        assert_eq!(batch_len([Some(1); 9].into_iter()), MAX_SEGMENTS);
        assert_eq!(batch_len([Some(MAX_FILE_BYTES / 2); 4].into_iter()), 2);
        assert_eq!(
            batch_len([Some(MAX_FILE_BYTES + 1), Some(1)].into_iter()),
            1
        );
        assert_eq!(batch_len([Some(1), None, Some(1)].into_iter()), 1);
        assert_eq!(batch_len([None, Some(1)].into_iter()), 1);
    }
}
