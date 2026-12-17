use f3rt_machine::state_io::CANONICAL_F3CPU_CC_OP;
use proptest::prelude::*;

use super::{base64_decode, base64_encode, load_blob_atomic};

const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn encode(bytes: &[u8]) -> String {
    let mut text = String::new();
    for part in bytes.chunks(3) {
        let mut word = [0; 4];
        word[1..=part.len()].copy_from_slice(part);
        let bits = u32::from_be_bytes(word);
        for i in 0..4 {
            text.push(if i <= part.len() {
                ALPHABET[((bits >> (18 - 6 * i)) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    text
}

proptest! {
    #[test]
    fn checkpoint_wire_formats(
        bytes in prop::collection::vec(any::<u8>(), 0..128),
        wrap in 1usize..32,
        separator in prop::sample::select(vec![" ", "\r", "\n", "\r\n "]),
    ) {
        let expected = encode(&bytes);
        prop_assert_eq!(base64_encode(&bytes), expected.as_str());
        for wire in [expected.as_str(), expected.trim_end_matches('=')] {
            prop_assert_eq!(base64_decode(wire).unwrap(), bytes.as_slice());
            let wrapped: String = wire.chars().enumerate().flat_map(|(i, ch)| {
                let prefix = if i % wrap == 0 { separator } else { "" };
                prefix.chars().chain([ch])
            }).collect();
            prop_assert_eq!(base64_decode(&wrapped).unwrap(), bytes.as_slice());
        }
    }

    #[test]
    fn corrupt_checkpoint_framing(
        data in prop::collection::vec(any::<u8>(), 1..96),
        at in any::<usize>(),
        digit in 0usize..64,
    ) {
        let canonical = encode(&data);
        let end = canonical.trim_end_matches('=').len();
        let mut interior = canonical.clone();
        interior.insert(at % end, '=');
        let mut dangling = canonical[..end / 4 * 4].to_owned();
        dangling.push(ALPHABET[digit] as char);
        for wire in [dangling, interior, format!("{canonical}="), format!("{canonical}!")] {
            prop_assert!(base64_decode(&wire).is_err(), "accepted {wire:?}");
        }
        if end != canonical.len() {
            let mut wire = canonical.into_bytes();
            let last = ALPHABET.iter().position(|&c| c == wire[end - 1]).unwrap();
            wire[end - 1] = ALPHABET[last | 1];
            let wire = std::str::from_utf8(&wire).unwrap();
            prop_assert!(base64_decode(wire).is_err(), "discarded nonzero bits in {wire:?}");
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    #[test]
    fn rejected_checkpoint_preserves_live_state(
        events in 1..6,
        inputs in any::<[u32; 6]>(),
        bad_cpu in any::<bool>(),
        byte in 5u8..=255,
        drain in 0usize..64,
    ) {
        let mut machine = crate::tool::test_machine();
        let mut bad = vec![0; machine.state_size()];
        machine.save_state(&mut bad).unwrap();
        if bad_cpu {
            bad[CANONICAL_F3CPU_CC_OP] = byte;
        } else {
            *bad.last_mut().unwrap() = byte; // Audio snapshot's reserved tail.
        }
        machine.inputs = inputs;
        for _ in 0..events {
            machine.next_event();
        }
        machine.audio_render(&mut [0; 128], drain);
        let queued = machine.audio.available_frames();
        prop_assert!(queued > 0);
        let mut live = vec![0; machine.state_size()];
        machine.save_state(&mut live).unwrap();
        prop_assert!(load_blob_atomic(&mut machine, &bad).is_err());
        prop_assert_eq!(machine.audio.available_frames(), queued);
        machine.save_state(&mut bad).unwrap();
        prop_assert!(bad == live, "rejected load changed the serialized machine");
    }
}
