use super::*;
use crate::domain::{Coverage, RecallDraft, RecallStatus, RetrievalMode, Truncation};

fn lexical_page_size(
    retrieval: &crate::config::Retrieval,
    pinned: &crate::config::Retrieval,
    scope: &Scope,
) -> usize {
    if retrieval.reranker.is_none() && (pinned.embedding.is_none() || !pinned.embeds_scope(scope)) {
        retrieval.top_k
    } else {
        retrieval.max_candidates
    }
}

impl Service {
    async fn search_read<T: Send + 'static>(
        &self,
        id: &str,
        workflow: &Deadline,
        read: impl Future<Output = crate::storage::Result<T>> + Send + 'static,
    ) -> Result<T> {
        let native = async {
            let permit = self.native_index_slot(id, workflow).await?;
            // Dropping the waiter detaches the owned read. Lance must finish with its
            // original generation before its slot and native files can be reclaimed.
            let task = tokio::spawn(async move {
                let _permit = permit;
                read.await
            });
            Ok(task.await.map_err(|_| Error("JOB_ERROR"))??)
        };
        tokio::select! {
            biased;
            code = self.model_cancelled(id) => Err(Error(code)),
            _ = tokio::time::sleep(workflow.remaining()) => Err(Error("WORKFLOW_TIMEOUT")),
            result = native => result,
        }
    }

    pub(in crate::daemon::jobs) async fn search(
        self: &Arc<Self>,
        id: &str,
        workflow: &Deadline,
        index: Arc<Index>,
        config: Arc<crate::config::Snapshot<()>>,
        vector_generation: Option<u64>,
        plan: RetrievalRequest,
    ) -> Result<Value> {
        let RetrievalRequest::Search { query, scope } = plan else {
            return Err(Error("JOB_CORRUPT"));
        };
        let domain = Domain::new(&self.storage);
        let (context, consult) = {
            let _guard = self.admission.lock().await;
            let (_, job) = self.job(id)?;
            self.authorize_job(&job)?;
            (self.job_read_context(&job)?, job.consult_plan.is_some())
        };
        domain.permission(&context, Some(&scope))?;
        let index_epoch = self.index_epoch.load(Ordering::Acquire);
        let read_seq = self.storage.sequence()?;
        let mut progress = Index::status(&self.storage, config.resolved())?;
        if progress.lexical_watermark == 0 {
            return Err(Error("INDEX_NOT_READY"));
        }
        let retrieval = &config.resolved().config().retrieval;
        let limit = retrieval.max_candidates;
        let top_k = retrieval.top_k;
        let vector_config = match vector_generation {
            Some(generation) if generation != config.generation() => {
                self.retrieval_snapshot(generation)?
            }
            _ => config.clone(),
        };
        let pinned = &vector_config.resolved().config().retrieval;
        let first = lexical_page_size(retrieval, pinned, &scope);
        let keyword = {
            let index = index.clone();
            let query = query.clone();
            let scope = scope.clone();
            async move { index.keyword_page(&query, &scope, limit, first).await }
        };
        let lexical = self.search_read(id, workflow, keyword).await?;
        let mut model_calls = Vec::new();
        let mut gaps = Vec::new();
        let mut mode = "keyword";
        let mut ranked = std::collections::BTreeMap::new();
        for (rank, key) in lexical.rows.into_iter().enumerate() {
            ranked.insert(key, 1.0 / (60.0 + rank as f64));
        }
        let pinned_vector = Index::status(&self.storage, vector_config.resolved())?.vector;
        if progress.vector.as_ref().map(|v| &v.generation)
            != pinned_vector.as_ref().map(|v| &v.generation)
        {
            gaps.push("generation_pending".into());
        }
        progress.vector = pinned_vector;
        if let Some(vector) = &progress.vector {
            if !pinned.embeds_scope(&scope) {
                gaps.push("vector_scope_excluded".to_owned());
            } else if vector.watermark == 0 {
                gaps.push("vector_generation_pending".to_owned());
            } else {
                let outcome = self
                    .providers
                    .call_guarded(
                        vector_config.resolved(),
                        &crate::provider::Call {
                            profile: pinned.embedding.clone().unwrap(),
                            input: crate::provider::Input::Embedding {
                                texts: vec![query.clone()],
                            },
                        },
                        workflow,
                        self.model_cancelled(id),
                        self.authorize_model(id),
                    )
                    .await;
                model_calls.push(json!({"profile":outcome.profile,"identity":outcome.identity,"error":outcome.error,"trace":outcome.trace}));
                if let Some(code) = outcome.error {
                    if matches!(
                        code.as_str(),
                        "CANCELLED" | "WORKFLOW_TIMEOUT" | "PROVIDER_INTERRUPTED"
                    ) {
                        return Err(Error(crate::retrieval::model_error(&code)));
                    }
                    gaps.push("embedding_unavailable".to_owned());
                } else {
                    let output = outcome.output.ok_or(Error("PROVIDER_OUTPUT_INVALID"))?;
                    let query_vector: Vec<f32> = output["vectors"][0]
                        .as_array()
                        .ok_or(Error("PROVIDER_OUTPUT_INVALID"))?
                        .iter()
                        .map(|v| {
                            v.as_f64()
                                .map(|v| v as f32)
                                .ok_or(Error("PROVIDER_OUTPUT_INVALID"))
                        })
                        .collect::<Result<_>>()?;
                    if query_vector.len() != vector.dimension as usize
                        || query_vector.iter().any(|v| !v.is_finite())
                        || !query_vector.iter().any(|v| *v != 0.0)
                    {
                        return Err(Error("PROVIDER_OUTPUT_INVALID"));
                    }
                    let index = index.clone();
                    let service = self.clone();
                    let native_id = id.to_owned();
                    let native_clock = workflow.clone();
                    let native_scope = scope.clone();
                    let search = async move {
                        index
                            .vector_index(&service.storage, vector_config.resolved())
                            .await?
                            .search(&query_vector, &native_scope, limit, || {
                                service.authorize_index_work(&native_id, &native_clock)
                            })
                            .await
                    };
                    let semantic = self.search_read(id, workflow, search).await?;
                    for (rank, key) in semantic.into_iter().enumerate() {
                        *ranked.entry(key).or_default() += 1.0 / (60.0 + rank as f64);
                    }
                    mode = "hybrid";
                }
            }
        }
        let mut ranked: Vec<_> = ranked.into_iter().collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut items = Vec::new();
        let now = i64::try_from(ipc::now_ms()?).map_err(|_| Error("CLOCK_INVALID"))?;
        let (mut rules, rules_complete) = domain
            .applicable_rules(&context, &scope, read_seq, now, limit)
            .await?;
        let mut selected: Vec<_> = rules.iter().map(|r| r.memory.revision.clone()).collect();
        // Only a reranker can promote a later hit above an already valid prefix.
        let full = |count| retrieval.reranker.is_none() && count >= top_k;
        let mut candidates: Vec<_> = ranked.into_iter().take(limit).map(|(key, _)| key).collect();
        let mut tail = lexical.tail;
        while !full(selected.len()) {
            domain
                .visit_ranked(&context, candidates.into_iter(), |timed| {
                    if timed.memory.revision.commit_seq <= read_seq
                        && scope.contains(&timed.memory.record.draft.scope)
                        && timed.memory.record.draft.valid_at(now)
                        && !selected.contains(&timed.memory.revision)
                    {
                        selected.push(timed.memory.revision.clone());
                        items.push(timed);
                    }
                    full(selected.len())
                })
                .await?;
            // Only an unfused, unique lexical ranking has a deferred suffix.
            let Some(remaining) = tail.take().filter(|_| !full(selected.len())) else {
                break;
            };
            let index = index.clone();
            let storage = self.storage.clone();
            let context = context.clone();
            let scope = scope.clone();
            candidates = self
                .search_read(id, workflow, async move {
                    // Keep retirement and pruning behind even a detached native read.
                    let _index = index;
                    Domain::new(&storage).permission(&context, Some(&scope))?;
                    remaining.project().await
                })
                .await?;
        }
        drop(tail);
        // Reranking and receipt creation use owned records and the captured progress.
        drop(index);
        if let Some(profile) = &retrieval.reranker {
            let mut scores = Vec::new();
            let mut offset = 0;
            while offset < items.len() {
                let documents: Vec<_> = items[offset..items.len().min(offset + 8)]
                    .iter()
                    .map(|v| {
                        let claim = &v.memory.record.draft.claim;
                        let mut end = claim.len().min(4096);
                        while !claim.is_char_boundary(end) {
                            end -= 1;
                        }
                        if end < claim.len()
                            && !gaps.iter().any(|g| g == "reranker_input_truncated")
                        {
                            gaps.push("reranker_input_truncated".into());
                        }
                        claim[..end].to_owned()
                    })
                    .collect();
                let mut call = crate::provider::Call {
                    profile: profile.clone(),
                    input: crate::provider::Input::Reranker {
                        query: query.clone(),
                        documents,
                    },
                };
                while call.request(config.resolved()).is_err() {
                    let crate::provider::Input::Reranker { documents, .. } = &mut call.input else {
                        unreachable!()
                    };
                    if documents.len() > 1 {
                        documents.pop();
                        continue;
                    }
                    let doc = &mut documents[0];
                    if doc.len() <= 1 {
                        break;
                    }
                    let mut end = doc.len() / 2;
                    while !doc.is_char_boundary(end) {
                        end -= 1;
                    }
                    if end == 0 {
                        break;
                    }
                    doc.truncate(end);
                    if !gaps.iter().any(|g| g == "reranker_input_truncated") {
                        gaps.push("reranker_input_truncated".into());
                    }
                }
                let crate::provider::Input::Reranker { documents, .. } = &call.input else {
                    unreachable!()
                };
                let batch_size = documents.len();
                let outcome = self
                    .providers
                    .call_guarded(
                        config.resolved(),
                        &call,
                        workflow,
                        self.model_cancelled(id),
                        self.authorize_model(id),
                    )
                    .await;
                model_calls.push(json!({"profile":outcome.profile,"identity":outcome.identity,"error":outcome.error,"trace":outcome.trace}));
                if let Some(code) = outcome.error {
                    if matches!(
                        code.as_str(),
                        "CANCELLED" | "WORKFLOW_TIMEOUT" | "PROVIDER_INTERRUPTED"
                    ) {
                        return Err(Error(crate::retrieval::model_error(&code)));
                    }
                    gaps.push("reranker_unavailable".to_owned());
                    scores.clear();
                    break;
                }
                let output = outcome.output.ok_or(Error("PROVIDER_OUTPUT_INVALID"))?;
                for score in output["results"]
                    .as_array()
                    .ok_or(Error("PROVIDER_OUTPUT_INVALID"))?
                {
                    scores.push((
                        score["relevance_score"]
                            .as_f64()
                            .ok_or(Error("PROVIDER_OUTPUT_INVALID"))?,
                        offset
                            + score["index"]
                                .as_u64()
                                .ok_or(Error("PROVIDER_OUTPUT_INVALID"))?
                                as usize,
                    ));
                }
                offset += batch_size;
            }
            if !scores.is_empty() {
                scores.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
                items = scores.into_iter().map(|(_, i)| items[i].clone()).collect();
                mode = if mode == "hybrid" {
                    "hybrid_reranked"
                } else {
                    "keyword_reranked"
                };
            }
        }
        items.truncate(top_k.saturating_sub(rules.len()));
        if !rules_complete {
            gaps.push("rule_scan_budget".to_owned());
        }
        // A bounded tail check can prove that later job/receipt metadata did not change memories.
        let watermark = progress
            .vector
            .as_ref()
            .map_or(progress.lexical_watermark, |v| {
                v.watermark.min(progress.lexical_watermark)
            });
        if read_seq.saturating_sub(watermark) > 256 {
            gaps.push("index_lag".to_owned());
        } else {
            let mut memory_outbox = self.storage.memory_outbox();
            for seq in watermark + 1..=read_seq {
                if !memory_outbox(seq)?.is_empty() {
                    gaps.push("index_lag".to_owned());
                    break;
                }
            }
        }
        if index_epoch % 2 == 1 || self.index_epoch.load(Ordering::Acquire) != index_epoch {
            gaps.push("index_building".into());
        }
        let index_metadata = match domain.permission(&context, Some(&owner_scope())) {
            Ok(_) => Some(&progress),
            Err(e) if e.code == "READ_DENIED" => None,
            Err(e) => return Err(e.into()),
        };
        let render = |items: &Vec<crate::domain::TimedMemory>,
                      rules: &Vec<crate::domain::TimedMemory>,
                      gaps: &Vec<String>|
         -> Result<_> {
            let coverage = Coverage {
                complete: gaps.is_empty(),
                gaps: gaps.clone(),
            };
            let status = if !coverage.complete {
                RecallStatus::Incomplete
            } else if items.is_empty() && rules.is_empty() {
                RecallStatus::NoHit
            } else {
                RecallStatus::Found
            };
            Ok((
                serde_json::to_string(
                    &json!({"query":query,"scope":scope,"items":items,"rules":rules,"index":index_metadata,"searched_content":"active_memories","mode":mode,"model_calls":model_calls,"status":status,"coverage":coverage}),
                )?,
                status,
                coverage,
            ))
        };
        let original = render(&items, &rules, &gaps)?;
        let original_bytes = original.0.len();
        let mut truncated = false;
        if rules.len() > top_k {
            rules.truncate(top_k);
            gaps.push("rule_budget".into());
            truncated = true;
        }
        let mut remaining = config.resolved().config().retrieval.max_original_chars;
        let mut source_spans = Vec::new();
        let mut source_truncated = false;
        let mut chars_truncated = false;
        let mut accept = |item: &crate::domain::TimedMemory| {
            let draft = &item.memory.record.draft;
            let chars = draft.claim.chars().count()
                + draft.rationale.chars().count()
                + draft
                    .conditions
                    .iter()
                    .chain(&draft.assumptions)
                    .map(|s| s.chars().count())
                    .sum::<usize>();
            let checkpoint = source_spans.len();
            for span in draft
                .source_spans
                .iter()
                .chain(item.memory.record.approval.iter().map(|a| &a.source))
            {
                if !source_spans.contains(span) {
                    source_spans.push(span.clone());
                }
            }
            if source_spans.len() > 64 {
                source_truncated = true;
            } else if chars > remaining {
                chars_truncated = true;
            } else {
                remaining -= chars;
                return true;
            }
            source_spans.truncate(checkpoint);
            truncated = true;
            false
        };
        rules.retain(&mut accept);
        items.retain(&mut accept);
        if chars_truncated {
            gaps.push("character_budget".into());
        }
        if source_truncated {
            gaps.push("source_budget".into());
        }
        let mut first_render = (!truncated).then_some(original);
        let (output, status, coverage) = loop {
            let value = match first_render.take() {
                Some(value) => value,
                None => render(&items, &rules, &gaps)?,
            };
            if value.0.len() <= 128 * 1024 {
                break value;
            }
            if items.pop().or_else(|| rules.pop()).is_none() {
                return Err(Error("RESULT_TOO_LARGE"));
            }
            truncated = true;
            if !gaps.iter().any(|g| g == "output_bytes") {
                gaps.push("output_bytes".into());
            }
        };
        selected = rules
            .iter()
            .chain(&items)
            .map(|r| r.memory.revision.clone())
            .collect();
        let truncation = truncated.then(|| Truncation {
            original_bytes: original_bytes as u64,
            reason: "retrieval_budget".into(),
        });
        let receipt_id = if consult {
            format!(
                "consult-search/{}",
                hash(&serde_json::to_vec(&(id, &query, read_seq))?)
            )
        } else {
            format!("search/{}", hash(id.as_bytes()))
        };
        let _guard = self.admission.lock().await;
        let (_, job) = self.job(id)?;
        self.authorize_job(&job)?;
        if index_metadata.is_some() {
            domain.permission(&context, Some(&owner_scope()))?;
        }
        if job.cancel_requested {
            return Err(Error("CANCELLED"));
        }
        if workflow.expired().is_some() {
            return Err(Error("WORKFLOW_TIMEOUT"));
        }
        domain
            .prepare_recall(
                &context,
                &RecallDraft {
                    request_id: receipt_id.clone(),
                    output,
                    scope: if index_metadata.is_some() {
                        owner_scope()
                    } else {
                        scope
                    },
                    read_seq,
                    retrieval_mode: RetrievalMode::CurrentState,
                    selected,
                    sources: vec![],
                    status,
                    coverage,
                    truncation,
                    config_generation: config.generation(),
                    index_generation: Some(format!(
                        "{}+{}",
                        progress.generation,
                        progress
                            .vector
                            .as_ref()
                            .map(|v| v.generation.as_str())
                            .unwrap_or("none")
                    )),
                },
            )
            .await?;
        Ok(json!({"receipt_id":receipt_id}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::deadline::Layer;
    use crate::daemon::jobs::tests::fixture;
    use std::time::Duration;
    use tokio::sync::oneshot;

    async fn claim_read(service: &Arc<Service>, id: &str, plan: RetrievalRequest) {
        service.submit_retrieval(id.into(), plan).await.unwrap();
        assert!(service.claim(id, 0).await.unwrap());
    }

    #[test]
    fn lexical_prefix_requires_no_reranker_and_no_pinned_vector_search() {
        let scope = owner_scope();
        let mut requested = crate::config::Retrieval {
            top_k: 1,
            max_candidates: 3,
            max_original_chars: 1024,
            embedding: None,
            embedding_scopes: None,
            reranker: None,
            extraction: None,
        };
        let mut pinned = requested.clone();
        assert_eq!(lexical_page_size(&requested, &pinned, &scope), 1);
        pinned.embedding = Some("e".into());
        assert_eq!(lexical_page_size(&requested, &pinned, &scope), 3);
        pinned.embedding_scopes = Some(vec![Scope {
            project: Some("other".into()),
            ..scope.clone()
        }]);
        assert_eq!(lexical_page_size(&requested, &pinned, &scope), 1);
        requested.reranker = Some("r".into());
        assert_eq!(lexical_page_size(&requested, &pinned, &scope), 3);
    }

    #[tokio::test]
    async fn stale_keyword_prefix_is_refilled_before_publication() -> Result<()> {
        let (_root, service, binding) =
            fixture("keyword-refill", "[retrieval]\ntop_k=1\nmax_candidates=3\n").await;
        let id = "refill";
        let scope = binding.scope;
        claim_read(
            &service,
            id,
            RetrievalRequest::Search {
                query: "pine".into(),
                scope: scope.clone(),
            },
        )
        .await;
        let clock = Deadline::start(Layer::Workflow, Duration::from_secs(30), None).unwrap();
        let index = service.retrieval_index(id, &clock).await?;
        index
            .seed_stale_keyword_prefix(&service.storage, &scope)
            .await;
        let rows = index.keyword("pine", &scope, 3).await?;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2].0, "live");
        assert!(
            index
                .keyword_page("pine", &scope, 3, 1)
                .await?
                .tail
                .is_some()
        );
        drop(index);
        let result = service.retrieval_result(id, &clock).await?;
        let context = service.job_read_context(&service.job(id)?.1)?;
        let receipt = Domain::new(&service.storage)
            .read_recall_receipt(&context, result["receipt_id"].as_str().unwrap(), true)
            .await?;
        let selected = receipt.data.record.selected;
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].key.id, "live");
        service.close(Ok(())).await
    }

    #[tokio::test]
    async fn cancelled_read_keeps_its_generation_and_slot_until_native_completion() {
        let (_root, service, binding) =
            fixture("native-read-owner", "[runtime]\nmax_concurrent_jobs=2\n").await;
        let first = "first-read";
        let next = "next-read";
        let plan = RetrievalRequest::Search {
            query: "needle".into(),
            scope: binding.scope,
        };
        claim_read(&service, first, plan.clone()).await;
        let clock = Deadline::start(Layer::Workflow, Duration::from_secs(30), None).unwrap();
        let index = service.retrieval_index(first, &clock).await.unwrap();
        let (started, reading) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let native = async move {
            started.send(()).unwrap();
            held.await.unwrap();
            drop(index);
            Ok(())
        };
        let cancel = async {
            reading.await.unwrap();
            service.cancel_job(first.into()).await.unwrap();
        };
        let (result, ()) = tokio::join!(service.search_read(first, &clock, native), cancel);
        assert_eq!(result.unwrap_err().0, "CANCELLED");

        claim_read(&service, next, plan).await;
        let config = std::fs::read_to_string(&service.config_path).unwrap();
        std::fs::write(
            &service.config_path,
            config.replace("max_concurrent_jobs=2", "max_concurrent_jobs=1"),
        )
        .unwrap();
        assert_eq!(service.reload().await.unwrap()["status"], "applied");
        assert_eq!(
            service
                .search_read(next, &clock, async { Ok(()) })
                .await
                .unwrap_err()
                .0,
            "RESOURCE_BUSY"
        );
        let rebuild = "rebuild-while-reading";
        let sync = "sync-while-reading";
        claim_read(&service, rebuild, RetrievalRequest::Rebuild).await;
        claim_read(&service, sync, RetrievalRequest::Sync).await;
        let before = service.index_epoch.load(Ordering::Acquire);
        for id in [rebuild, sync] {
            assert_eq!(
                service.retrieval_result(id, &clock).await.unwrap_err().0,
                "RESOURCE_BUSY",
                "{id}"
            );
        }
        assert_eq!(service.index_epoch.load(Ordering::Acquire), before);

        std::fs::write(&service.config_path, &config).unwrap();
        assert_eq!(service.reload().await.unwrap()["status"], "applied");
        let cache = service.search_index.lock().await;
        let maintenance = service.retrieval_result(sync, &clock);
        tokio::pin!(maintenance);
        assert!(futures::poll!(&mut maintenance).is_pending());
        assert_eq!(
            service
                .search_read(next, &clock, async { Ok(()) })
                .await
                .unwrap_err()
                .0,
            "RESOURCE_BUSY"
        );
        drop(cache);
        maintenance.await.unwrap();
        service
            .search_read(next, &clock, async { Ok(()) })
            .await
            .unwrap();

        release
            .send(())
            .expect("cancellation dropped the native read");
        drop(
            service
                .native_index_slots
                .acquire_many(MAX_RUNNING as u32)
                .await
                .unwrap(),
        );
        assert_eq!(
            service
                .search_read(next, &clock, async { Ok(42) })
                .await
                .unwrap(),
            42
        );
        service.retrieval_result(rebuild, &clock).await.unwrap();
        service.close(Ok(())).await.unwrap();
    }

    #[tokio::test]
    async fn deadline_releases_the_client_but_shutdown_drains_the_owned_read() {
        let (_root, service, binding) = fixture("native-read-shutdown", "").await;
        let id = "deadline-read";
        claim_read(
            &service,
            id,
            RetrievalRequest::Search {
                query: "needle".into(),
                scope: binding.scope,
            },
        )
        .await;
        let sync = "sync-at-shutdown";
        claim_read(&service, sync, RetrievalRequest::Sync).await;
        tokio::time::pause();
        let duration = Duration::from_secs(30);
        let clock = Deadline::start(Layer::Workflow, duration, None).unwrap();
        let (started, reading) = oneshot::channel();
        let (release, held) = oneshot::channel();
        let native = async move {
            started.send(()).unwrap();
            held.await.unwrap();
            Ok(())
        };
        let expire = async {
            reading.await.unwrap();
            tokio::time::advance(duration).await;
        };
        let (result, ()) = tokio::join!(service.search_read(id, &clock, native), expire);
        assert_eq!(result.unwrap_err().0, "WORKFLOW_TIMEOUT");
        tokio::time::resume();
        let live = Deadline::start(Layer::Workflow, duration, None).unwrap();
        let admission = service.admission.lock().await;
        let maintenance = service.retrieval_result(sync, &live);
        tokio::pin!(maintenance);
        assert!(futures::poll!(&mut maintenance).is_pending());
        let closing = service.close(Ok(()));
        tokio::pin!(closing);
        assert!(futures::poll!(&mut closing).is_pending());
        drop(admission);
        assert!(matches!(
            maintenance.await,
            Err(Error("INDEX_INTERRUPTED" | "PROVIDER_INTERRUPTED"))
        ));
        assert!(futures::poll!(&mut closing).is_pending());
        release.send(()).expect("deadline dropped the native read");
        closing.await.unwrap();
    }
}
