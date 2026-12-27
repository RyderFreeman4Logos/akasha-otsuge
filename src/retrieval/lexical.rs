use super::*;
use lance::{
    Dataset,
    index::{DatasetIndexExt, IndexParams},
    table::format::IndexMetadata,
};
use lance_index::{
    IndexType,
    scalar::{BuiltinIndexType, ScalarIndexParams},
};
use std::collections::BTreeMap;

fn group_limits(budget_mib: u32) -> (usize, usize) {
    (
        (budget_mib as usize * 2).clamp(1, 1024),
        (budget_mib as usize * 512).clamp(1, 262_144),
    )
}

async fn build_segment(
    dataset: &mut Dataset,
    column: &str,
    kind: IndexType,
    params: &dyn IndexParams,
    name: &str,
    ids: Vec<u32>,
) -> Result<IndexMetadata> {
    dataset
        .create_index_builder(&[column], kind, params)
        .name(name.to_owned())
        .replace(true)
        .fragments(ids)
        .execute_uncommitted()
        .await
        .map_err(index_error)
}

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

    let (fragment_limit, row_limit) = group_limits(budget_mib);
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
            let segment = build_segment(&mut dataset, column, kind, params, &name, ids).await?;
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

// Rewriting even one fragment can remap its entire inverted segment. Apply the same
// input limits to that work; leave oversized segments in place with their deletion masks.
pub(super) async fn compaction_exclusions(
    table: &Table,
    max_fragments: usize,
    max_rows: usize,
) -> Result<Vec<u32>> {
    let wrapper = table.dataset().ok_or_else(|| error("INDEX_MISSING"))?;
    let dataset = wrapper.get().await.map_err(index_error)?;
    if dataset.manifest().uses_stable_row_ids() {
        return Ok(Vec::new());
    }
    let indices = dataset.load_indices().await.map_err(index_error)?;
    let live = dataset
        .iter_fragments()
        .map(|f| Ok((u32::try_from(f.id).map_err(index_error)?, f.physical_rows)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let mut protected = None;
    for segment in indices.iter().filter(|s| s.name == "body_idx") {
        let Some(ids) = &segment.fragment_bitmap else {
            return Ok(live.into_keys().collect());
        };
        if ids.len() > max_fragments as u64
            || ids
                .iter()
                .try_fold(0usize, |n, id| n.checked_add((*live.get(&id)?)?))
                .is_none_or(|rows| rows > max_rows)
        {
            match &mut protected {
                Some(bitmap) => *bitmap |= ids,
                None => protected = Some(ids.clone()),
            }
        }
    }
    Ok(live
        .into_keys()
        .filter(|id| protected.as_ref().is_some_and(|ids| ids.contains(*id)))
        .collect())
}

// On a heavily segmented table Lance opens every old scalar index before choosing
// a merge. A complete, known fragment map lets us train just the affected rows.
pub(super) async fn extend_segmented_tail(
    table: &Table,
    budget_mib: u32,
    authorize: &(impl Fn() -> Result<()> + Sync),
) -> Result<()> {
    let wrapper = table.dataset().ok_or_else(|| error("INDEX_MISSING"))?;
    let mut dataset = (*wrapper.get().await.map_err(index_error)?).clone();
    let indices = dataset.load_indices().await.map_err(index_error)?;
    if indices.len() <= 3 * super::MAX_LEXICAL_SEGMENTS
        || indices.iter().any(lance_index::is_system_index)
        || (dataset.manifest().uses_stable_row_ids()
            && dataset.iter_fragments().any(|f| f.deletion_file.is_some()))
    {
        return Ok(());
    }
    let Some(live) = dataset
        .iter_fragments()
        .map(|f| Some((u32::try_from(f.id).ok()?, f.physical_rows?)))
        .collect::<Option<BTreeMap<_, _>>>()
    else {
        return Ok(());
    };
    if live.len() != dataset.count_fragments() {
        return Ok(());
    }
    let btree = ScalarIndexParams::for_builtin(BuiltinIndexType::BTree);
    let mut groups = Vec::new();
    for (column, kind) in [
        ("key", IndexType::BTree),
        ("scope", IndexType::BTree),
        ("body", IndexType::Inverted),
    ] {
        let name = format!("{column}_idx");
        let segments: Vec<_> = indices.iter().filter(|s| s.name == name).collect();
        let Some(first) = segments.first() else {
            continue;
        };
        let Some(details) = &first.index_details else {
            continue;
        };
        let id = dataset.schema().field_id(column).map_err(index_error)?;
        let known_type = if kind == IndexType::Inverted {
            details
                .to_msg::<lance_index::pbold::InvertedIndexDetails>()
                .is_ok()
        } else {
            details
                .to_msg::<lance_index::pbold::BTreeIndexDetails>()
                .is_ok()
        };
        let max_version = lance::index::scalar::IndexDetails(details.clone()).index_version();
        if !known_type
            || !max_version.is_ok_and(|v| u32::try_from(first.index_version).is_ok_and(|f| f <= v))
            || segments.iter().any(|s| {
                s.fields != [id]
                    || !s.covering_fields.is_empty()
                    || s.index_details != first.index_details
                    || s.index_version != first.index_version
            })
        {
            continue;
        }
        let Some(ids) = tail_group(&segments, &live, group_limits(budget_mib)) else {
            continue;
        };
        authorize()?;
        let body;
        let params: &dyn IndexParams = if kind == IndexType::Inverted {
            // Use the declared tokenizer and native posting format, including older formats.
            let details = lance::index::scalar::fetch_index_details(&dataset, column, first)
                .await
                .map_err(index_error)?;
            let details = details
                .to_msg::<lance_index::pbold::InvertedIndexDetails>()
                .map_err(index_error)?;
            body = FtsIndexBuilder::try_from(&details)
                .map_err(index_error)?
                .memory_limit_mb((budget_mib as u64 / 16).clamp(1, 32))
                .num_workers(1);
            &body
        } else {
            &btree
        };
        let segment = build_segment(&mut dataset, column, kind, params, &name, ids).await?;
        groups.push((name, column.to_owned(), vec![segment]));
    }
    // Publish the affected columns together so one tail writes one manifest.
    if !groups.is_empty() {
        authorize()?;
        dataset
            .commit_index_segment_groups(groups)
            .await
            .map_err(index_error)?;
        wrapper.update(dataset.clone());
    }
    Ok(())
}

fn tail_group(
    segments: &[&IndexMetadata],
    live: &BTreeMap<u32, usize>,
    (fragment_limit, row_limit): (usize, usize),
) -> Option<Vec<u32>> {
    let mut bitmaps = segments.iter().map(|s| s.fragment_bitmap.as_ref());
    let mut covered = bitmaps.next()??.clone();
    for bitmap in bitmaps {
        let bitmap = bitmap?;
        if !covered.is_disjoint(bitmap) {
            return None;
        }
        covered |= bitmap;
    }
    let mut ids: Vec<_> = live
        .keys()
        .copied()
        .filter(|id| !covered.contains(*id))
        .take(fragment_limit + 1)
        .collect();
    if ids.is_empty()
        || ids.len() > fragment_limit
        || covered.len() != (live.len() - ids.len()) as u64
    {
        return None;
    }
    let mut rows = ids
        .iter()
        .try_fold(0usize, |n, id| n.checked_add(live[id]))?;
    if rows > row_limit {
        return None;
    }
    // Merge equal or smaller tiers. A large clean segment stays untouched; repeated
    // single-row updates share progressively larger segments within the build budget.
    let mut siblings = Vec::new();
    for segment in segments {
        let bitmap = segment.fragment_bitmap.as_ref()?;
        if bitmap.len() + ids.len() as u64 <= fragment_limit as u64 {
            let rows = bitmap
                .iter()
                .try_fold(0usize, |n, id| n.checked_add(*live.get(&id)?))?;
            siblings.push((rows, bitmap));
        }
    }
    siblings.sort_unstable_by_key(|(rows, _)| *rows);
    for (size, bitmap) in siblings {
        if size > rows || size > row_limit - rows {
            break;
        }
        if bitmap.len() as usize <= fragment_limit - ids.len() {
            ids.extend(bitmap.iter());
            rows += size;
        }
    }
    Some(ids)
}
