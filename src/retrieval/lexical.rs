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
    let wrapper = table.dataset().ok_or_else(|| error("INDEX_MISSING"))?;
    let mut dataset = (*wrapper.get().await.map_err(index_error)?).clone();
    let existing = dataset.load_indices().await.map_err(index_error)?;
    let field_id = |name: &str| dataset.schema().field_id(name).map_err(index_error);
    let mut columns = [
        ("key", field_id("key")?),
        ("scope", field_id("scope")?),
        ("body", field_id("body")?),
    ];
    let unknown = |id| {
        existing
            .iter()
            .any(|i| i.fields == [id] && i.fragment_bitmap.is_none())
    };
    let unknown_columns = columns.iter().filter(|(_, id)| unknown(*id)).count();
    if unknown_columns > 0 {
        // Native BTree migration decodes stored row addresses. With stable row IDs,
        // multiple unknown columns cannot be repaired one at a time on this manifest.
        let stable = dataset.manifest().uses_stable_row_ids();
        if stable && unknown_columns > 1 {
            return Err(error("INDEX_CORRUPT"));
        }
        if let Some(first) = columns
            .iter()
            .position(|(name, id)| unknown(*id) && (*name == "body" || stable))
        {
            // Native migration cannot infer physical fragments from inverted
            // postings or stable IDs. Replace this column before any other write.
            columns.swap(0, first);
        } else {
            authorize()?;
            // Lance's metadata migration recomputes physical row counts and BTree
            // coverage from the existing files without changing their contents.
            dataset.delete("false").await.map_err(index_error)?;
            wrapper.update(dataset.clone());
        }
    } else if !(pending && at_target)
        && columns
            .iter()
            .all(|(_, id)| existing.iter().any(|i| i.fields == [*id]))
    {
        return Ok(());
    }

    let fragment_limit = (budget_mib as usize * 2).clamp(1, 1024);
    let row_limit = (budget_mib as usize * 512).clamp(1, 262_144);
    let mut fragments = Vec::new();
    let mut total_rows = 0usize;
    if pending || unknown_columns > 0 {
        let source = dataset.clone();
        for (position, fragment) in source.fragments().iter().enumerate() {
            let id = u32::try_from(fragment.id).map_err(|_| error("INDEX_CORRUPT"))?;
            let missing_deletions = fragment
                .deletion_file
                .as_ref()
                .is_some_and(|d| d.num_deleted_rows.is_none());
            let rows = match fragment.physical_rows {
                Some(rows) if source.manifest().writer_version.is_some() && !missing_deletions => {
                    rows
                }
                _ => {
                    authorize()?;
                    let file = source
                        .get_fragment(id as usize)
                        .ok_or_else(|| error("INDEX_CORRUPT"))?;
                    let rows = file.physical_rows().await.map_err(index_error)?;
                    // The native training scanner also needs the physical stats.
                    // Supply the measured values on the private writer's snapshot.
                    let manifest = Arc::make_mut(&mut dataset.manifest);
                    let measured = &mut Arc::make_mut(&mut manifest.fragments)[position];
                    measured.physical_rows = Some(rows);
                    if missing_deletions && let Some(deletion) = &mut measured.deletion_file {
                        deletion.num_deleted_rows =
                            Some(file.count_deletions().await.map_err(index_error)?);
                    }
                    rows
                }
            };
            total_rows = total_rows.saturating_add(rows);
            fragments.push((id, rows));
        }
        if !Arc::ptr_eq(&source.manifest, &dataset.manifest) {
            // Rebuild the manifest's derived row-offset lookup after measuring
            // old fragments, as on a fresh native open of those same stats.
            let encoded = lance::table::format::pb::Manifest::from(dataset.manifest());
            dataset.manifest = Arc::new(encoded.try_into().map_err(index_error)?);
        }
    }
    let large = fragments.len() > fragment_limit || total_rows > row_limit;
    let btree = ScalarIndexParams::for_builtin(BuiltinIndexType::BTree);
    let body = FtsIndexBuilder::default()
        .base_tokenizer("icu".into())
        .stem(false)
        .remove_stop_words(false)
        .memory_limit_mb((budget_mib as u64 / 16).clamp(1, 32))
        .num_workers(1)
        .with_position(false);
    for (column, id) in columns {
        let (kind, params): (IndexType, &dyn IndexParams) = if column == "body" {
            (IndexType::Inverted, &body)
        } else {
            (IndexType::BTree, &btree)
        };
        let index = existing.iter().find(|i| i.fields == [id]);
        let name = index.map_or_else(|| format!("{column}_idx"), |i| i.name.clone());
        let segments = dataset
            .load_indices_by_name(&name)
            .await
            .map_err(index_error)?;
        let unmeasured = segments.iter().any(|s| s.fragment_bitmap.is_none());
        if !large {
            if index.is_none() || unmeasured {
                authorize()?;
                dataset
                    .create_index_builder(&[column], kind, params)
                    .name(name)
                    .replace(true)
                    .await
                    .map_err(index_error)?;
                wrapper.update(dataset.clone());
            }
            continue;
        }

        let covered = |id| {
            segments.iter().any(|s| {
                s.fragment_bitmap
                    .as_ref()
                    .is_some_and(|bitmap| bitmap.contains(id))
            })
        };
        if !unmeasured && fragments.iter().all(|(id, _)| covered(*id)) {
            continue;
        }
        // A segment without coverage or type metadata cannot be extended safely.
        // Train bounded groups, then replace the entire declaration in one commit.
        let replace = unmeasured || segments.iter().any(|s| s.index_details.is_none());
        let mut staged = Vec::new();
        let mut missing = fragments
            .iter()
            .copied()
            .filter(|(id, _)| replace || !covered(*id))
            .peekable();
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
            staged.push(segment);
            if replace && missing.peek().is_some() {
                continue;
            }
            dataset
                .commit_existing_index_segments(&name, column, std::mem::take(&mut staged))
                .await
                .map_err(index_error)?;
            wrapper.update(dataset.clone());
        }
    }
    Ok(())
}
