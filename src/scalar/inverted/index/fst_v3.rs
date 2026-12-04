// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright The Lance Authors

//! Checked exact transitions in bounded windows of an fst 0.4 version-3 map.
//! Addresses are relative to the complete FST. Every byte supplied to this
//! decoder belongs to the original file, even for transitions outside the window.

/// A v3 node has at most 256 labels, 256 8-byte deltas and outputs,
/// a 256-byte transition index, an 8-byte final output and three control bytes.
pub(super) const MAX_NODE_BYTES: usize = 256 * (1 + 8 + 8) + 256 + 8 + 3;

// The 63 single-transition label codes are part of the fst wire format.
// See fst 0.4.7, src/raw/common_inputs.rs (MIT, licenses/fst-MIT).
const COMMON: &[u8; 63] = b"te/oasripcnw.hlm-du012g=:bf3y5&_4v9678k%?xCDASFIBEjPTzRNM+LOqHG";

#[derive(Debug, PartialEq)]
pub(super) enum Step {
    Missing,
    Final(u64),
    Next { address: usize, output: u64 },
}

fn pop_tail<'a>(bytes: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let i = bytes.len().checked_sub(n)?;
    let (rest, tail) = bytes.split_at(i);
    *bytes = rest;
    Some(tail)
}

fn uint(bytes: &[u8]) -> Option<u64> {
    let mut value = [0; 8];
    value.get_mut(..bytes.len())?.copy_from_slice(bytes);
    Some(u64::from_le_bytes(value))
}

fn packed(bytes: &[u8], width: usize, slot: usize) -> Option<u64> {
    uint(bytes.get(slot * width..(slot + 1) * width)?)
}

fn step_to(start: usize, delta: u64, output: u64) -> Option<Step> {
    let address = if delta == 0 {
        0
    } else {
        start.checked_sub(usize::try_from(delta).ok()?)?
    };
    (address == 0 || address >= 16).then_some(Step::Next { address, output })
}

/// `bytes` ends at the node's control byte. `base` is the absolute address
/// of its first byte. None means unsupported or malformed and calls for the
/// ordinary dictionary reader, never a guessed absent term.
pub(super) fn step(mut bytes: &[u8], base: usize, input: Option<u8>) -> Option<Step> {
    let state = pop_tail(&mut bytes, 1)?[0];
    let code = usize::from(state & 63);
    if state & 128 != 0 {
        let label = if code == 0 {
            pop_tail(&mut bytes, 1)?[0]
        } else {
            COMMON[code - 1]
        };
        if input != Some(label) {
            return Some(Step::Missing);
        }
        if state & 64 != 0 {
            return step_to(base + bytes.len(), 1, 0);
        }
        let widths = pop_tail(&mut bytes, 1)?[0];
        let delta = uint(pop_tail(&mut bytes, usize::from(widths >> 4))?)?;
        let output = uint(pop_tail(&mut bytes, usize::from(widths & 15))?)?;
        return step_to(base + bytes.len(), delta, output);
    }

    let n = if code == 0 {
        match pop_tail(&mut bytes, 1)?[0] {
            1 => 256,
            n => usize::from(n),
        }
    } else {
        code
    };
    let widths = pop_tail(&mut bytes, 1)?[0];
    let (dw, ow) = (usize::from(widths >> 4), usize::from(widths & 15));
    if dw > 8 || ow > 8 {
        return None;
    }
    let table = if n > 32 {
        Some(pop_tail(&mut bytes, 256)?)
    } else {
        None
    };
    let labels = pop_tail(&mut bytes, n)?;
    let deltas = pop_tail(&mut bytes, n * dw)?;
    let outputs = pop_tail(&mut bytes, n * ow)?;
    let final_output = if state & 64 != 0 {
        Some(uint(pop_tail(&mut bytes, ow)?)?)
    } else {
        None
    };
    let Some(label) = input else {
        return Some(final_output.map_or(Step::Missing, Step::Final));
    };
    // Labels, deltas and outputs are in the reverse order of the transition index.
    let slot = if let Some(table) = table {
        let i = usize::from(table[usize::from(label)]);
        if i >= n {
            return Some(Step::Missing);
        }
        let slot = n - i - 1;
        if labels[slot] != label {
            return None;
        }
        slot
    } else if let Some(slot) = labels.iter().position(|&x| x == label) {
        slot
    } else {
        return Some(Step::Missing);
    };
    step_to(
        base + bytes.len(),
        packed(deltas, dw, slot)?,
        packed(outputs, ow, slot)?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, HashSet};

    #[test]
    fn every_reachable_transition_matches_native_for_all_inputs() {
        let mut entries = BTreeMap::from([(Vec::new(), 1u64 << 45)]);
        for label in 0..=255u8 {
            entries.insert(vec![label], u64::from(label) * 65537);
            entries.insert(vec![label, b'a', b'b', b'c'], u64::from(label) * 277);
            if label % 3 == 0 {
                for child in 10..80 {
                    entries.insert(vec![label, child, 0xff], 1u64 << (label % 60));
                }
            }
        }
        let map = fst::Map::from_iter(entries).unwrap();
        let fst = map.as_fst();
        let data = fst.as_bytes();
        let mut pending = vec![fst.root().addr()];
        let mut visited = HashSet::new();
        while let Some(address) = pending.pop() {
            if address == 0 || !visited.insert(address) {
                continue;
            }
            let node = fst.node(address);
            let start = (address + 1).saturating_sub(MAX_NODE_BYTES).max(16);
            let window = &data[start..=address];
            let expected_final = if node.is_final() {
                Step::Final(node.final_output().value())
            } else {
                Step::Missing
            };
            assert_eq!(step(window, start, None), Some(expected_final));
            for label in 0..=255 {
                let expected = if let Some(i) = node.find_input(label) {
                    let transition = node.transition(i);
                    pending.push(transition.addr);
                    Step::Next {
                        address: transition.addr,
                        output: transition.out.value(),
                    }
                } else {
                    Step::Missing
                };
                assert_eq!(
                    step(window, start, Some(label)),
                    Some(expected),
                    "address {address}, byte {label}"
                );
            }
        }
        assert!(visited.len() > 100);
    }

    #[test]
    fn malformed_node_windows_decline() {
        for bytes in [&[][..], &[0], &[0x7f], &[0xff, 0x42], &[0, 0xff, 0]] {
            assert_eq!(step(bytes, 16, None), None);
        }
    }
}
