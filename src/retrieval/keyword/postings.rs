use super::*;

// The stats entry already binds the exact term, index directory and object store.
// Bits refer to the complete posting before applying any live deletions.
#[derive(Clone)]
pub(super) struct Posting {
    pub(super) body: u128,
    pub(super) tree: u128,
    digest: [u8; 32],
    bits: Box<[u8]>,
}

fn digest(segment: &IndexMetadata, scope: &str, ids: &[u64]) -> Option<[u8; 32]> {
    let fragments = segment.fragment_bitmap.as_ref()?;
    let mut state = Sha256::new();
    state.update(scope.len().to_le_bytes());
    state.update(scope);
    for id in ids {
        if !fragments.contains((id >> 32) as u32) {
            return None;
        }
        state.update(id.to_le_bytes());
    }
    Some(state.finalize().into())
}

impl Posting {
    pub(super) fn bytes(&self) -> usize {
        size_of::<Self>() + self.bits.len()
    }

    pub(super) fn capture(
        segment: &IndexMetadata,
        tree: u128,
        scope: &str,
        ids: &[u64],
        mask: &RowAddrMask,
        budget: usize,
    ) -> Option<Self> {
        let bytes = ids.len().div_ceil(8);
        if size_of::<Self>() + bytes > budget {
            return None;
        }
        let digest = digest(segment, scope, ids)?;
        let mut bits = vec![0; bytes];
        for (i, &id) in ids.iter().enumerate() {
            if mask.selected(id) {
                bits[i / 8] |= 1 << (i % 8);
            }
        }
        Some(Self {
            body: segment.uuid.as_u128(),
            tree,
            digest,
            bits: bits.into_boxed_slice(),
        })
    }

    pub(super) fn restore(
        &self,
        segment: &IndexMetadata,
        scope: &str,
        ids: &[u64],
        allowed: &mut RowAddrTreeMap,
    ) -> bool {
        if Some(self.digest) != digest(segment, scope, ids) {
            return false;
        }
        allowed.extend(
            ids.iter()
                .enumerate()
                .filter_map(|(i, &id)| (self.bits[i / 8] & (1 << (i % 8)) != 0).then_some(id)),
        );
        true
    }
}

#[test]
fn posting_bits_require_the_same_order_and_live_fragment_coverage() {
    let mut segment = IndexMetadata {
        uuid: Default::default(),
        fields: vec![1],
        covering_fields: vec![],
        name: "body_idx".into(),
        dataset_version: 1,
        fragment_bitmap: Some([0, 1].into_iter().collect()),
        index_details: None,
        index_version: 1,
        created_at: None,
        base_id: None,
        files: None,
    };
    let ids = [1 << 32, 5];
    let mask = RowAddrMask::from_allowed([5u64].into_iter().collect());
    let saved = Posting::capture(&segment, 7, "own", &ids, &mask, 256).unwrap();
    assert!(Posting::capture(&segment, 7, "own", &ids, &mask, saved.bytes() - 1).is_none());
    let mut rows = RowAddrTreeMap::new();
    assert!(!saved.restore(&segment, "other", &ids, &mut rows));
    assert!(!saved.restore(&segment, "own", &[5, 1 << 32], &mut rows));
    segment.fragment_bitmap.as_mut().unwrap().remove(1);
    assert!(!saved.restore(&segment, "own", &ids, &mut rows));
    assert!(rows.is_empty());
    segment.fragment_bitmap.as_mut().unwrap().insert(1);
    assert!(saved.restore(&segment, "own", &ids, &mut rows));
    assert_eq!(rows, [5u64].into_iter().collect::<RowAddrTreeMap>());
}
