// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright The Lance Authors

use super::fst_v3::{MAX_NODE_BYTES, Step, step};
use super::*;
use bytes::Bytes;
use lance_core::cache::{CacheKey, CacheKeySchema, KeyBuilder};
use lance_io::scheduler::FileScheduler;
use std::hash::{BuildHasher, RandomState};

use crate::scalar::lance_format::{
    DetachedIndexBinding, FstScalarBuffer, LanceIndexStore, NativeRead,
};

const PAGE: usize = 8192;
// For sub-MiB scalars the native decoded-page cache and complete read are
// cheaper than qualifying and dispatching short ranged lookups.
const MIN_DICTIONARY: usize = 1 << 20;
const MAX_DICTIONARY: usize = 16 << 20;

struct Verified {
    binding: DetachedIndexBinding,
    offset: u64,
    file_size: u64,
    len: usize,
    root: usize,
    count: usize,
    hash: RandomState,
    pages: Box<[u64]>,
    binding_bytes: usize,
}

impl DeepSizeOf for Verified {
    fn deep_size_of_children(&self, _: &mut lance_core::deepsize::Context) -> usize {
        self.binding_bytes + std::mem::size_of_val(self.pages.as_ref())
    }
}

// The caller passes a segment/partition-qualified cache. The weak storage
// binding is also checked independently before using a hit.
struct VerifiedKey;
impl CacheKey for VerifiedKey {
    type ValueType = Verified;
    fn key(&self) -> std::borrow::Cow<'_, str> {
        "exact-fst-v3".into()
    }
    fn type_name() -> &'static str {
        "VerifiedExactFstV3"
    }
    fn schema() -> CacheKeySchema {
        CacheKeySchema::new("lance.scalar.inverted.verified-exact-fst", 1)
    }
    fn write_key(&self, _: &mut KeyBuilder) {}
}

impl Verified {
    fn matches_pages(&self, first: usize, bytes: &[u8]) -> bool {
        bytes
            .chunks(PAGE)
            .enumerate()
            .all(|(i, page)| self.pages.get(first + i).copied() == Some(self.hash.hash_one(page)))
    }

    async fn qualify(
        store: &LanceIndexStore,
        name: &str,
        tokens: &TokenSet,
        layout: Option<FstScalarBuffer>,
    ) -> Result<Option<Self>> {
        let TokenMap::Fst(map) = &tokens.tokens else {
            return Ok(None);
        };
        let raw = map.as_fst();
        let data = raw.as_bytes();
        if !(MIN_DICTIONARY..=MAX_DICTIONARY).contains(&data.len())
            || map.len() > u32::MAX as usize
            || data[..8] != 3u64.to_le_bytes()
            || data[8..16] != 0u64.to_le_bytes()
        {
            return Ok(None);
        }
        raw.verify()
            .map_err(|e| Error::index(format!("invalid FST token dictionary checksum: {e}")))?;
        let Some((start, size, file_size)) = layout else {
            return Ok(None);
        };
        if size != 28 + data.len() as u64 {
            return Ok(None);
        }
        let file = store.open_sparse_file(name, file_size).await?;
        let header = file.submit_single(start..start + 28, 0).await?;
        let mut expected = Vec::with_capacity(28);
        // ConstantLayout standalone LargeBinary scalar: two buffer lengths,
        // then the two int64 offsets that delimit the sole value.
        expected.extend_from_slice(&2u32.to_le_bytes());
        expected.extend_from_slice(&16u32.to_le_bytes());
        expected.extend_from_slice(&(data.len() as u32).to_le_bytes());
        expected.extend_from_slice(&0i64.to_le_bytes());
        expected.extend_from_slice(&(data.len() as i64).to_le_bytes());
        if header.as_ref() != expected {
            return Ok(None);
        }
        let root = u64::from_le_bytes(data[data.len() - 12..data.len() - 4].try_into().unwrap());
        if root != (data.len() - 21) as u64 {
            return Ok(None);
        }
        let hash = RandomState::new();
        let pages = data.chunks(PAGE).map(|page| hash.hash_one(page)).collect();
        Ok(Some(Self {
            binding: store.detached_binding(),
            binding_bytes: store.binding_bytes(),
            offset: start + 28,
            file_size,
            len: data.len(),
            root: root as usize,
            count: map.len(),
            hash,
            pages,
        }))
    }
}

struct Window<'a> {
    dict: &'a Verified,
    file: FileScheduler,
    // A hit reuses a contiguous window of at most two genuine pages.
    bytes: Bytes,
    base: usize,
}

impl Window<'_> {
    async fn lookup(&mut self, term: &str) -> Result<Option<Option<u32>>> {
        let mut addr = self.dict.root;
        let mut output = 0u64;
        for input in term.bytes().map(Some).chain(std::iter::once(None)) {
            let next = if addr == 0 {
                if input.is_none() {
                    Step::Final(0)
                } else {
                    Step::Missing
                }
            } else {
                if !(16..=self.dict.root).contains(&addr) {
                    return Ok(None);
                }
                let end = addr + 1;
                let needed = end.saturating_sub(MAX_NODE_BYTES).max(16);
                if needed < self.base || end > self.base + self.bytes.len() {
                    let first = needed / PAGE;
                    let base = first * PAGE;
                    let limit = end.div_ceil(PAGE).saturating_mul(PAGE).min(self.dict.len);
                    let offset = self.dict.offset;
                    let bytes = self
                        .file
                        .submit_single(offset + base as u64..offset + limit as u64, 0)
                        .await?;
                    if bytes.len() != limit - base || !self.dict.matches_pages(first, &bytes) {
                        return Err(Error::index(
                            "FST token dictionary page differs from its verified contents",
                        ));
                    }
                    self.bytes = bytes;
                    self.base = base;
                }
                let Some(next) = step(
                    &self.bytes[needed - self.base..end - self.base],
                    needed,
                    input,
                ) else {
                    return Ok(None);
                };
                next
            };
            match next {
                Step::Missing => return Ok(Some(None)),
                Step::Final(v) => {
                    let id = output.checked_add(v).and_then(|n| u32::try_from(n).ok());
                    return Ok(id.filter(|&n| (n as usize) < self.dict.count).map(Some));
                }
                Step::Next { address, output: v } => {
                    let Some(sum) = output.checked_add(v) else {
                        return Ok(None);
                    };
                    if address >= addr {
                        return Ok(None);
                    }
                    addr = address;
                    output = sum;
                }
            }
        }
        Ok(None)
    }
}

pub(super) async fn load_terms(
    store: &dyn IndexStore,
    id: u64,
    terms: &Tokens,
    cache: &LanceCache,
) -> Result<TokenSet> {
    let name = token_file_path(id);
    let lance = store.as_any().downcast_ref::<LanceIndexStore>();
    if let Some(lance) = lance
        && let Some(dict) = cache.get_with_key(&VerifiedKey).await
        && dict.binding.matches(store)
    {
        if lance.fst_scalar_is_resident(&name).await? {
            // Use the already verified immutable native scalar in memory. Borrow
            // its FST for this query instead of copying it into a new TokenSet.
            let reader = store.open_index_file(&name).await?;
            let batch = reader
                .read_range(0..1, Some(&[TOKEN_FST_BYTES_COL]))
                .await?;
            let column = batch[TOKEN_FST_BYTES_COL].as_binary::<i64>();
            // The cache probe and read can race with eviction. Check the scalar
            // actually consumed against the same immutable snapshot as ranged I/O.
            let data = column.value(0);
            if data.len() != dict.len || !dict.matches_pages(0, data) {
                return Err(Error::index(
                    "resident FST token dictionary differs from its verified contents",
                ));
            }
            let map = fst::Map::new(data)
                .map_err(|e| Error::index(format!("failed to load fst tokens: {e}")))?;
            let ids: Vec<_> = terms
                .into_iter()
                .map(|term| map.get(term).map(|id| id as u32))
                .collect();
            return Ok(TokenSet::exact_terms(terms, &ids));
        }
        let file = lance.open_sparse_file(&name, dict.file_size).await?;
        let mut window = Window {
            dict: &dict,
            file,
            bytes: Bytes::new(),
            base: 0,
        };
        let mut ids = Vec::with_capacity(terms.len());
        for term in terms {
            let Some(id) = window.lookup(term).await? else {
                break;
            };
            ids.push(id);
        }
        if ids.len() == terms.len() {
            return Ok(TokenSet::exact_terms(terms, &ids));
        }
    }

    let (reader, layout) = if let Some(lance) = lance {
        lance
            .open_native_file(&name, NativeRead::InspectFst)
            .await?
    } else {
        (store.open_index_file(&name).await?, None)
    };
    let tokens = TokenSet::load(reader, TokenSetFormat::Fst).await?;
    if let Some(lance) = lance
        && let Some(dict) = Verified::qualify(lance, &name, &tokens, layout).await?
    {
        cache.insert_with_key(&VerifiedKey, Arc::new(dict)).await;
        let ids: Vec<_> = terms.into_iter().map(|term| tokens.get(term)).collect();
        return Ok(TokenSet::exact_terms(terms, &ids));
    }
    Ok(tokens)
}
