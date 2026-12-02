//! Offline oracle for the bulk prefix benchmark's closed authority and Lance tables.
use akasha_otsuge::config::{Paths, resolve};
use akasha_otsuge::domain::Domain;
use akasha_otsuge::retrieval::{self, VectorStatus};
use akasha_otsuge::storage::{RecordKey, RecordKind, Storage};
use lancedb::index::IndexType;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{error::Error, path::Path};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn state(store: &Storage, id: String) -> Result<Option<Value>> {
    let key = RecordKey {
        kind: RecordKind::State,
        id,
    };
    Ok(store
        .current(&key)?
        .map(|r| serde_json::from_str(&r.content))
        .transpose()?)
}

fn ledger(
    store: &Storage,
    generation: &str,
    through: u64,
    vector: bool,
    expected_bulk: Option<bool>,
) -> Result<Value> {
    let mut checked_memories = 0;
    let mut indexed = 0;
    let mut ranges = 0;
    let mut singles = 0;
    let mut outcomes = Vec::new().into_iter();
    for seq in 1..=through {
        let single = state(store, format!("search/completion/{generation}/{seq:020}"))?;
        let range = state(
            store,
            format!("search/completion-range/{generation}/{seq:020}"),
        )?;
        let bulk = single.is_none();
        if let Some(expected) = expected_bulk {
            assert_eq!(bulk, expected, "unexpected ledger format at sequence {seq}");
        }
        if outcomes.len() != 0 {
            assert!(
                range.is_none() && bulk,
                "overlapping completion at sequence {seq}"
            );
        }
        let entries = if bulk {
            if outcomes.len() == 0 {
                let range = range.ok_or("missing bulk range")?;
                let rows = range["outcomes_by_outbox_memory_order"]
                    .as_array()
                    .ok_or("range outcomes missing")?;
                assert_eq!(range["generation"], generation);
                assert_eq!(range["first"], seq);
                assert_eq!(range["empty"], "not_required");
                assert!((1..=2048).contains(&rows.len()));
                assert_eq!(range["last"], seq + (rows.len() as u64 - 1));
                assert!(range["last"].as_u64().ok_or("invalid range end")? <= through);
                outcomes = rows.clone().into_iter();
                ranges += 1;
            }
            outcomes.next().ok_or("empty range")?
        } else {
            assert!(
                range.is_none(),
                "duplicate single and range at sequence {seq}"
            );
            singles += 1;
            let row = single.ok_or("missing incremental completion")?;
            assert_eq!(row["generation"], generation);
            assert_eq!(row["seq"], seq);
            assert_eq!(
                row["reason"],
                if row["records"]
                    .as_array()
                    .ok_or("invalid records")?
                    .is_empty()
                {
                    "not_required"
                } else {
                    "processed"
                }
            );
            row["records"].clone()
        };
        let entries = entries.as_array().ok_or("invalid sequence outcomes")?;
        let original = store.outbox(seq)?.ok_or("outbox gap")?;
        let references = original
            .revisions
            .iter()
            .filter(|r| r.key.kind == RecordKind::Memory);
        assert_eq!(
            entries.len(),
            references.clone().count(),
            "lost completion at sequence {seq}"
        );
        for (value, reference) in entries.iter().zip(references) {
            let active = Domain::new(store)
                .active(&reference.key.id)?
                .ok_or("missing adopted benchmark memory")?;
            assert_eq!(active.revision, *reference);
            let included = !vector
                || active.record.draft.scope.branch_or_version.as_deref() == Some("vectors");
            let reason = if included {
                "indexed"
            } else {
                "scope_excluded"
            };
            if bulk {
                assert_eq!(value, reason);
            } else {
                assert_eq!(
                    value["key_hash"],
                    Sha256::digest(reference.key.id.as_bytes())
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
                );
                assert_eq!(value["revision"], reference.commit_seq);
                assert_eq!(value["outcome"], reason);
            }
            checked_memories += 1;
            indexed += usize::from(included);
        }
    }
    assert_eq!(outcomes.len(), 0);
    Ok(
        json!({"sequences": through, "memories": checked_memories, "indexed": indexed, "range_records": ranges,"individual_completions":singles}),
    )
}

// Read only live native metadata. Pruning can retire an observed version before
// its transaction is read; report only transactions we actually obtained.
async fn appends(path: &Path) -> Result<Value> {
    let root = path.join("search");
    let mut observed = serde_json::Map::new();
    if root.is_dir() {
        let db = lancedb::connect(root.to_str().ok_or("invalid search path")?)
            .execute()
            .await?;
        for name in db.table_names().execute().await? {
            let label = if name == "memory_lexical_v1" {
                "lexical"
            } else if name.starts_with("memory_vector_") {
                "vector"
            } else {
                continue;
            };
            let table = db.open_table(name).execute().await?;
            let dataset = table.dataset().ok_or("local table missing")?.get().await?;
            let current = dataset.version().version;
            let mut versions = Vec::new();
            for version in current.saturating_sub(15).max(1)..=current {
                if let Ok(Some(tx)) = dataset.read_transaction_by_version(version).await
                    && tx.operation.name() == "Append"
                {
                    versions.push(version);
                }
            }
            let mut sample = json!({"version":current,"appends":versions});
            if label == "vector" {
                sample["rows"] = dataset.count_rows(None).await?.into();
                if let Some(stats) = table.index_stats("vector_idx").await? {
                    sample["ivf_rows"] = stats.num_indexed_rows.into();
                    sample["ivf_tail"] = stats.num_unindexed_rows.into();
                }
            }
            observed.insert(label.into(), sample);
        }
    }
    Ok(observed.into())
}

async fn run(path: &Path, mode: &str) -> Result<Value> {
    let expected_bulk = match mode {
        "bulk" => Some(true),
        "incremental" => Some(false),
        "mixed" => None,
        _ => return Err("unknown ledger mode".into()),
    };
    if !path.join("authority/kv").is_dir() {
        return Err("authority store missing".into());
    }
    let cfg = resolve(
        "",
        None,
        "",
        &Paths {
            data_dir: path.into(),
            socket_path: path.join("unused-audit.sock"),
        },
    )?;
    let store = Storage::open(&cfg).await?;
    let lexical = retrieval::status(&store)?;
    assert_eq!(lexical.generation, "lexical-icu-v1");
    let pointer = state(&store, "search/vector-active".into())?.ok_or("missing active vector")?;
    let vector_generation = pointer["generation"]
        .as_str()
        .ok_or("missing vector generation")?;
    let vector: VectorStatus = serde_json::from_value(
        state(&store, format!("search/vector/{vector_generation}"))?
            .ok_or("missing vector status")?,
    )?;
    assert_eq!(vector.watermark, lexical.lexical_watermark);
    let db = lancedb::connect(path.join("search").to_str().ok_or("invalid search path")?)
        .execute()
        .await?;
    let mut reports = Vec::new();
    for (name, generation, count, is_vector) in [
        (
            String::from("memory_lexical_v1"),
            lexical.generation.as_str(),
            lexical.indexed_rows,
            false,
        ),
        (
            format!("memory_vector_{vector_generation}"),
            vector_generation,
            vector.indexed_rows,
            true,
        ),
    ] {
        let mut report = ledger(
            &store,
            generation,
            vector.watermark,
            is_vector,
            expected_bulk,
        )?;
        let table = db.open_table(name).execute().await?;
        assert_eq!(table.count_rows(None).await?, count);
        assert_eq!(report["indexed"], count);
        let indices = table.list_indices().await?;
        let (column, kind) = if is_vector {
            ("vector", IndexType::IvfFlat)
        } else {
            ("body", IndexType::FTS)
        };
        assert!(
            indices
                .iter()
                .any(|index| index.columns == [column] && index.index_type == kind)
        );
        for column in ["key", "scope"] {
            assert!(
                indices
                    .iter()
                    .any(|index| index.columns == [column] && index.index_type == IndexType::BTree)
            );
        }
        let mut coverage = serde_json::Map::new();
        for index in indices {
            let stats = table
                .index_stats(&index.name)
                .await?
                .ok_or("index stats missing")?;
            assert_eq!(
                (stats.num_indexed_rows, stats.num_unindexed_rows),
                (count, 0),
                "incomplete native index {}",
                index.name
            );
            coverage.insert(index.name, json!({"indexed_rows":stats.num_indexed_rows,"unindexed_rows":stats.num_unindexed_rows}));
        }
        report["coverage"] = coverage.into();
        report["native_version"] = table.version().await?.into();
        report["generation"] = generation.into();
        report["native_index"] = kind.to_string().into();
        reports.push(report);
    }
    store.close().await?;
    Ok(json!({"mode":mode,"tables":reports}))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [data, mode] = args.as_slice() else {
        return Err("usage: corpus_index_audit DATA bulk|incremental|mixed|appends".into());
    };
    if mode == "appends" {
        println!("{}", appends(Path::new(data)).await?);
        return Ok(());
    }
    println!(
        "{}",
        run(Path::new(data), mode.to_str().ok_or("unknown ledger mode")?).await?
    );
    Ok(())
}
