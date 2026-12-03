use super::*;
use lance::index::{DatasetIndexExt, IndexParams};
use lance_index::{
    IndexType,
    scalar::{BuiltinIndexType, ScalarIndexParams},
};

pub(super) async fn ensure_indexes(
    table: &Table,
    budget_mib: u32,
    pending: bool,
    at_target: bool,
    authorize: &(impl Fn() -> Result<()> + Sync),
) -> Result<()> {
    let existing = table.list_indices().await.map_err(index_error)?;
    if !(pending && at_target)
        && ["key", "scope", "body"]
            .into_iter()
            .all(|col| existing.iter().any(|i| i.columns == [col]))
    {
        return Ok(());
    }
    let wrapper = table.dataset().ok_or_else(|| error("INDEX_MISSING"))?;
    let source = wrapper.get().await.map_err(index_error)?;
    let fragment_limit = (budget_mib as usize * 2).clamp(1, 1024);
    let row_limit = (budget_mib as usize * 512).clamp(1, 262_144);
    let large = pending
        && (source.count_fragments() > fragment_limit
            || source
                .iter_fragments()
                .map(|f| f.physical_rows.unwrap_or(row_limit))
                .fold(0usize, usize::saturating_add)
                > row_limit);
    let mut dataset = (*source).clone();
    let btree = ScalarIndexParams::for_builtin(BuiltinIndexType::BTree);
    let body = FtsIndexBuilder::default()
        .base_tokenizer("icu".into())
        .stem(false)
        .remove_stop_words(false)
        .memory_limit_mb((budget_mib as u64 / 16).clamp(1, 32))
        .num_workers(1)
        .with_position(false);
    for column in ["key", "scope", "body"] {
        let (kind, params): (IndexType, &dyn IndexParams) = if column == "body" {
            (IndexType::Inverted, &body)
        } else {
            (IndexType::BTree, &btree)
        };
        let index = existing.iter().find(|i| i.columns == [column]);
        if !large {
            if index.is_none() {
                authorize()?;
                dataset
                    .create_index_builder(&[column], kind, params)
                    .replace(true)
                    .await
                    .map_err(index_error)?;
                wrapper.update(dataset.clone());
            }
            continue;
        }

        let name = index.map_or_else(|| format!("{column}_idx"), |i| i.name.clone());
        let segments = dataset
            .load_indices_by_name(&name)
            .await
            .map_err(index_error)?;
        let Some(coverage) = segments
            .iter()
            .map(|s| s.fragment_bitmap.as_ref())
            .collect::<Option<Vec<_>>>()
        else {
            // Older native indexes can be readable without recorded fragment coverage.
            // Leave their existing declaration and native maintenance path intact.
            continue;
        };
        let mut missing = Vec::new();
        for fragment in source.iter_fragments() {
            let id = u32::try_from(fragment.id).map_err(|_| error("INDEX_CORRUPT"))?;
            if !coverage.iter().any(|s| s.contains(id)) {
                missing.push((id, fragment.physical_rows.unwrap_or(row_limit)));
            }
        }
        let mut missing = missing.into_iter().peekable();
        // Commit disjoint native segments. A cancelled writer resumes from the manifest;
        // the candidate stays private until all three columns have been covered.
        while missing.peek().is_some() {
            authorize()?;
            let mut ids = Vec::new();
            let mut rows = 0usize;
            while let Some(&(id, count)) = missing.peek() {
                if !ids.is_empty()
                    && (ids.len() == fragment_limit || rows.saturating_add(count) > row_limit)
                {
                    break;
                }
                ids.push(id);
                rows = rows.saturating_add(count);
                missing.next();
            }
            let segment = dataset
                .create_index_builder(&[column], kind, params)
                .name(name.clone())
                .replace(true)
                .fragments(ids)
                .execute_uncommitted()
                .await
                .map_err(index_error)?;
            authorize()?;
            dataset
                .commit_existing_index_segments(&name, column, vec![segment])
                .await
                .map_err(index_error)?;
            wrapper.update(dataset.clone());
        }
    }
    Ok(())
}
