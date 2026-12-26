//! Byte-exact re-serialization of AVM1 action records.
//!
//! Serialization is intentionally dumb: it writes each record back exactly
//! as it was parsed — original code byte, original stored length (for
//! records that have one) and original operand bytes — followed by the
//! trailing bytes found after the End record. It never re-derives lengths
//! from [`Action::data`], so round-tripping an unmodified stream is exact
//! even for truncated records.

use crate::model::Action;

/// Serializes action records plus the trailing bytes (everything found after
/// the terminating End record) back into an action stream.
///
/// Byte-exactness contract: for every `(records, trailing)` produced by
/// [`crate::parse::parse_actions_with_trailing`] over a stream `data`,
/// `serialize(&records, &trailing) == data`.
///
/// Per record the writer emits:
///
/// - the code byte;
/// - the original `stored_len` as u16 LE plus `data` — unless the record is
///   a truncated record whose length field itself was cut off
///   (`truncated && stored_len == 0`), in which case `data` holds the
///   partial length-field bytes and is written as-is.
///
/// Short records (`code < 0x80`, no length field) and the End record emit
/// only their code byte.
pub fn serialize(actions: &[Action], trailing: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        actions.iter().map(Action::record_len).sum::<usize>() + trailing.len(),
    );
    for action in actions {
        write_action(&mut out, action);
    }
    out.extend_from_slice(trailing);
    out
}

/// Appends one record's serialized form to `out` (see [`serialize`]).
pub fn write_action(out: &mut Vec<u8>, action: &Action) {
    out.push(action.code);
    if action.has_length_field {
        if action.truncated && action.stored_len == 0 {
            // The 2-byte length field itself was cut off by the end of the
            // stream; `data` holds its partial bytes. Emit exactly those.
            out.extend_from_slice(&action.data);
        } else {
            // Original stored length, even when the record is truncated and
            // `data` is shorter than `stored_len`.
            out.extend_from_slice(&action.stored_len.to_le_bytes());
            out.extend_from_slice(&action.data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::parse_actions_with_trailing;

    #[test]
    fn roundtrip_stream_with_junk_and_truncation() {
        // GotoFrame, then a Push that declares 16 operand bytes but whose
        // data runs into the end of the stream (swallowing the would-be End
        // and junk bytes). Parsing stops at the first truncated record.
        let data: Vec<u8> = vec![
            0x81, 0x02, 0x00, 0x05, 0x00, // GotoFrame 5
            0x96, 0x10, 0x00, 0x01, 0x00, // Push declared 16 bytes, only 2 arrive
            0x00, // (this End byte is inside the truncated record's data)
            0xFF, 0x00, 0x42, // (so is this junk)
        ];
        let (actions, trailing) = parse_actions_with_trailing(&data);
        assert_eq!(actions.len(), 2);
        assert!(actions[1].truncated);
        assert_eq!(actions[1].stored_len, 16);
        assert_eq!(actions[1].data, vec![0x01, 0x00, 0x00, 0xFF, 0x00, 0x42]);
        assert!(trailing.is_empty());
        assert_eq!(serialize(&actions, &trailing), data);
    }

    #[test]
    fn roundtrip_no_end_stream() {
        // Stream cut off without End: everything is records, no trailing.
        let data: Vec<u8> = vec![0x07, 0x06, 0x96, 0x02, 0xAA];
        let (actions, trailing) = parse_actions_with_trailing(&data);
        assert!(trailing.is_empty());
        assert_eq!(actions.len(), 3);
        assert_eq!(serialize(&actions, &trailing), data);
    }

    #[test]
    fn record_len_matches_serialized_size() {
        let cases: Vec<Action> = vec![
            Action::simple(0x06),
            Action::end(),
            Action {
                code: 0x96,
                stored_len: 3,
                has_length_field: true,
                truncated: false,
                data: vec![1, 2, 3],
            },
            Action {
                code: 0x96,
                stored_len: 10,
                has_length_field: true,
                truncated: true,
                data: vec![1],
            },
            Action {
                code: 0x96,
                stored_len: 0,
                has_length_field: true,
                truncated: true,
                data: vec![0x02],
            },
        ];
        for action in &cases {
            let mut out = Vec::new();
            write_action(&mut out, action);
            assert_eq!(out.len(), action.record_len(), "for {action:?}");
            let mut again = Vec::new();
            write_action(&mut again, action);
            assert_eq!(out, again);
        }
    }
}
