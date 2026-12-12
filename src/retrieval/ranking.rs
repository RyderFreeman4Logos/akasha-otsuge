use super::*;
use lance::{
    Dataset,
    cache::{CacheKey, Context, DeepSizeOf},
};

pub(super) struct RankingKey(pub(super) String);

impl CacheKey for RankingKey {
    type ValueType = Ranking;

    fn key(&self) -> std::borrow::Cow<'_, str> {
        self.0.as_str().into()
    }

    fn type_name() -> &'static str {
        "AkashaSnapshotRowsV1"
    }
}

pub(super) struct Ranking {
    pub(super) snapshot: std::sync::Weak<Dataset>,
    pub(super) ids: Box<[u64]>,
}

impl DeepSizeOf for Ranking {
    fn deep_size_of_children(&self, _: &mut Context) -> usize {
        // A weak reference retains the Arc allocation after the dataset is dropped.
        size_of::<Dataset>() + 2 * size_of::<usize>() + size_of_val(&*self.ids)
    }
}

pub(super) async fn project(
    dataset: &Dataset,
    ids: &[u64],
    limit: usize,
) -> Result<Vec<(String, u64)>> {
    let projection = dataset
        .schema()
        .project(&["id", "revision"])
        .map_err(index_error)?;
    let rows = dataset
        .take_rows(ids, projection)
        .await
        .map_err(index_error)?;
    if rows.num_rows() != ids.len() {
        return Err(error("INDEX_CORRUPT"));
    }
    let mut result = Vec::new();
    collect_candidates(&rows, limit, &mut result)?;
    Ok(result)
}
