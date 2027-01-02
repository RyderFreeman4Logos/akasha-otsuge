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

pub(super) struct Projection {
    pub(super) store: std::sync::Weak<lance_io::object_store::ObjectStore>,
    pub(super) version: u64,
    pub(super) fragments: [u8; 32],
}

pub(super) struct Ranking {
    pub(super) projection: Option<Projection>,
    pub(super) snapshot: std::sync::Weak<Dataset>,
    pub(super) ids: Box<[u64]>,
    // Physical ID and revision columns, before any authority checks.
    pub(super) prefix: Box<[(String, u64)]>,
}

fn prefix_bytes(rows: &[(String, u64)]) -> usize {
    size_of_val(rows) + rows.iter().map(|(id, _)| id.capacity()).sum::<usize>()
}

pub(super) fn bounded_prefix(
    rows: &[(String, u64)],
    first: usize,
    budget: usize,
) -> Box<[(String, u64)]> {
    let prefix = &rows[..first.min(rows.len())];
    if prefix_bytes(prefix) > budget.min(64 * 1024) {
        return Box::default();
    }
    prefix.into()
}

impl DeepSizeOf for Ranking {
    fn deep_size_of_children(&self, _: &mut Context) -> usize {
        // A weak reference retains the Arc allocation after the dataset is dropped.
        size_of::<Dataset>()
            + 2 * size_of::<usize>()
            + self.projection.as_ref().map_or(0, |_| {
                size_of::<lance_io::object_store::ObjectStore>() + 2 * size_of::<usize>()
            })
            + size_of_val(&*self.ids)
            + prefix_bytes(&self.prefix)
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

#[test]
fn oversized_prefix_keeps_only_the_row_addresses() {
    let rows = [
        ("one".to_owned(), 1),
        ("two".to_owned(), 2),
        ("tail".to_owned(), 3),
    ];
    let bytes = size_of_val(&rows[..2]) + rows[0].0.capacity() + rows[1].0.capacity();
    let mut ranking = Ranking {
        projection: None,
        snapshot: std::sync::Weak::new(),
        ids: Box::new([10, 20, 30]),
        prefix: bounded_prefix(&rows, 2, bytes - 1),
    };
    assert!(ranking.prefix.is_empty());
    let large = [("x".repeat(64 * 1024), 1)];
    assert!(bounded_prefix(&large, 1, 96 * 1024).is_empty());
    let base = ranking.deep_size_of();
    ranking.prefix = bounded_prefix(&rows, 2, bytes);
    assert_eq!(ranking.prefix.as_ref(), &rows[..2]);
    assert_eq!(ranking.deep_size_of() - base, bytes);
}
