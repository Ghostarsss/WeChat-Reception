//! Exact server ID + selected-conversation binding and exact-or-windowed
//! timestamp, using the observed VoiceInfo schema.
use crate::{
    live::ReadView,
    live_protocol::{LiveVoiceAnchor, LiveVoicePayload},
};
use rusqlite::Connection;
use std::path::Path;
use zeroize::Zeroizing;

fn diag_index(value: &rusqlite::types::Value) -> String {
    use rusqlite::types::Value;
    let raw = match value {
        Value::Null => "NULL".to_string(),
        Value::Integer(v) if *v < 0 => format!("N{}", v.unsigned_abs()),
        Value::Integer(v) => v.to_string(),
        Value::Real(v) => format!("{}", *v as i64),
        Value::Text(s) if s.is_empty() => "EMPTY".to_string(),
        Value::Text(s) => s
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_uppercase()
                } else {
                    '_'
                }
            })
            .take(8)
            .collect(),
        Value::Blob(_) => "BLOB".to_string(),
    };
    raw.chars().take(8).collect()
}

fn index_sort_key(value: &rusqlite::types::Value) -> (i64, String) {
    use rusqlite::types::Value;
    let numeric = match value {
        Value::Integer(v) => *v,
        Value::Real(v) => *v as i64,
        Value::Text(s) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    };
    (numeric, diag_index(value))
}

/// Diagnostic error code carrying only metadata (typeof / length /
/// data_index / SILK header offset), never content. Kept within the
/// worker error-code charset (uppercase, digits, underscore) and the
/// 64-byte limit enforced by the caller.
fn diag_error(
    base: &str,
    typeof_: &str,
    length: Option<i64>,
    index: &rusqlite::types::Value,
    header_offset: Option<usize>,
) -> String {
    let offset = match header_offset {
        Some(v) => v.to_string(),
        None => "NONE".to_string(),
    };
    format!(
        "{base}_T{}_L{}_I{}_O{}",
        typeof_.to_ascii_uppercase(),
        length.unwrap_or(-1),
        diag_index(index),
        offset
    )
}

fn query(c: &Connection, anchor: &LiveVoiceAnchor) -> Result<Option<String>, String> {
    let server = anchor
        .server_key()
        .ok_or_else(|| "LIVE_VOICE_ANCHOR_INVALID".to_string())?;
    for (table, required) in [
        ("Name2Id", &["user_name"][..]),
        (
            "VoiceInfo",
            &[
                "chat_name_id",
                "create_time",
                "local_id",
                "svr_id",
                "voice_data",
                "data_index",
            ][..],
        ),
    ] {
        let exists: bool = c
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
                [table],
                |r| r.get(0),
            )
            .map_err(|_| "LIVE_VOICE_SCHEMA_UNSUPPORTED".to_string())?;
        if !exists {
            return Err("LIVE_VOICE_SCHEMA_UNSUPPORTED".to_string());
        }
        let columns: Vec<String> = c
            .prepare("SELECT name FROM pragma_table_info(?1) LIMIT 65")
            .map_err(|_| "LIVE_VOICE_SCHEMA_UNSUPPORTED".to_string())?
            .query_map([table], |r| r.get(0))
            .map_err(|_| "LIVE_VOICE_SCHEMA_UNSUPPORTED".to_string())?
            .collect::<Result<_, _>>()
            .map_err(|_| "LIVE_VOICE_SCHEMA_UNSUPPORTED".to_string())?;
        if columns.len() > 64 || !required.iter().all(|n| columns.iter().any(|c| c == n)) {
            return Err("LIVE_VOICE_SCHEMA_UNSUPPORTED".to_string());
        }
    }
    // Zero tolerance keeps the exact live-path match. A positive tolerance
    // (anchor stamped at receive time) looks back that many seconds and
    // allows up to 300s of forward clock skew.
    let (earliest, latest) = if anchor.timestamp_tolerance == 0 {
        (anchor.timestamp, anchor.timestamp)
    } else {
        (
            anchor.timestamp.saturating_sub(anchor.timestamp_tolerance),
            anchor.timestamp.saturating_add(300),
        )
    };
    // A voice may be stored as several VoiceInfo shards distinguished by
    // data_index; fetch them all and concatenate in data_index order
    // before validating the SILK header (never judge the header from an
    // arbitrary first row).
    let mut statement = c
        .prepare(
            "SELECT typeof(voice_data),length(voice_data),data_index,chat_name_id,create_time,             CASE WHEN typeof(voice_data)='blob' AND length(voice_data) BETWEEN 1 AND 262144              THEN voice_data ELSE NULL END FROM VoiceInfo              WHERE chat_name_id IN (SELECT rowid FROM Name2Id WHERE user_name=?4)              AND svr_id=?1 AND create_time BETWEEN ?2 AND ?3 LIMIT 65",
        )
        .map_err(|_| "LIVE_VOICE_SCHEMA_UNSUPPORTED".to_string())?;
    let mut rows = statement
        .query(rusqlite::params![
            server,
            earliest,
            latest,
            anchor.conversation()
        ])
        .map_err(|_| "LIVE_VOICE_READ_FAILED".to_string())?;
    struct Shard {
        typeof_: String,
        length: Option<i64>,
        index: rusqlite::types::Value,
        chat: i64,
        create_time: i64,
        bytes: Option<Vec<u8>>,
    }
    let mut shards: Vec<Shard> = Vec::new();
    while let Some(row) = rows.next().map_err(|_| "LIVE_VOICE_READ_FAILED".to_string())? {
        shards.push(Shard {
            typeof_: row
                .get(0)
                .map_err(|_| "LIVE_VOICE_INVALID".to_string())?,
            length: row.get(1).map_err(|_| "LIVE_VOICE_INVALID".to_string())?,
            index: row.get(2).map_err(|_| "LIVE_VOICE_INVALID".to_string())?,
            chat: row.get(3).map_err(|_| "LIVE_VOICE_INVALID".to_string())?,
            create_time: row.get(4).map_err(|_| "LIVE_VOICE_INVALID".to_string())?,
            bytes: row.get(5).map_err(|_| "LIVE_VOICE_INVALID".to_string())?,
        });
    }
    if shards.is_empty() {
        return Ok(None);
    }
    if shards.len() > 64 {
        return Err("LIVE_VOICE_AMBIGUOUS".to_string());
    }
    // Shards of one voice share conversation and create_time; anything
    // else matching the anchor is a distinct candidate, not a shard.
    let (chat, create_time) = (shards[0].chat, shards[0].create_time);
    if shards
        .iter()
        .any(|s| s.chat != chat || s.create_time != create_time)
    {
        return Err("LIVE_VOICE_AMBIGUOUS".to_string());
    }
    shards.sort_by(|a, b| index_sort_key(&a.index).cmp(&index_sort_key(&b.index)));
    if shards
        .windows(2)
        .any(|w| diag_index(&w[0].index) == diag_index(&w[1].index))
    {
        return Err("LIVE_VOICE_AMBIGUOUS".to_string());
    }
    let mut joined = Zeroizing::new(Vec::new());
    for shard in &shards {
        let Some(bytes) = &shard.bytes else {
            return Err(diag_error(
                "LIVE_VOICE_UNAVAILABLE",
                &shard.typeof_,
                shard.length,
                &shard.index,
                None,
            ));
        };
        if shard.length != Some(bytes.len() as i64) {
            return Err(diag_error(
                "LIVE_VOICE_INVALID_LENGTH",
                &shard.typeof_,
                shard.length,
                &shard.index,
                None,
            ));
        }
        if joined.len() + bytes.len() > 262144 {
            return Err(diag_error(
                "LIVE_VOICE_UNAVAILABLE",
                &shard.typeof_,
                Some((joined.len() + bytes.len()) as i64),
                &shard.index,
                None,
            ));
        }
        joined.extend_from_slice(bytes);
    }
    // Keep the wire field silk_hex for compatibility. Only SILK takes
    // the extra 0x02 byte; Opus must retain its own 16-byte header.
    const HEADER: &[u8] = b"#!SILK_V3";
    const OPUS: &[u8] = b"#!OPUS_RAW_V1";
    let search = &joined[..joined.len().min(512)];
    let offset = search
        .windows(HEADER.len())
        .position(|w| w == HEADER);
    if let Some(start) = search.windows(OPUS.len()).position(|w| w == OPUS)
        && offset.is_none_or(|silk| start < silk)
    {
        return Ok(Some(hex::encode(&joined[start..])));
    }
    let Some(offset) = offset else {
        let class = match joined.first() {
            Some(0x00) => "LIVE_VOICE_INVALID_HEADER_00",
            Some(0x01) => "LIVE_VOICE_INVALID_HEADER_01",
            Some(0x03) => "LIVE_VOICE_INVALID_HEADER_03",
            _ => "LIVE_VOICE_INVALID_HEADER_OTHER",
        };
        return Err(diag_error(
            class,
            &shards[0].typeof_,
            Some(joined.len() as i64),
            &shards[0].index,
            None,
        ));
    };
    let mut normalized = Zeroizing::new(Vec::with_capacity(joined.len() - offset + 1));
    normalized.push(0x02);
    normalized.extend_from_slice(&joined[offset..]);
    Ok(Some(hex::encode(&*normalized)))
}

pub(crate) fn read(
    path: &Path,
    key: &str,
    anchor: &LiveVoiceAnchor,
) -> Result<LiveVoicePayload, &'static str> {
    let view = ReadView::open(path, key)?;
    // The worker handles one request per process; leak the bounded
    // (<=64 byte) diagnostic code to fit the &'static str channel.
    let silk_hex = query(&view.connection, anchor)
        .map_err(|code| &*Box::leak(code.into_boxed_str()))?;
    view.check_deadline()?;
    view.connection
        .execute_batch("ROLLBACK")
        .map_err(|_| "LIVE_TRANSACTION_FAILED")?;
    Ok(LiveVoicePayload {
        schema_version: 1,
        read_only: true,
        silk_hex,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE Name2Id(user_name TEXT); INSERT INTO Name2Id VALUES('filehelper'),('other'); CREATE TABLE VoiceInfo(chat_name_id INTEGER,create_time INTEGER,local_id INTEGER,svr_id INTEGER,voice_data BLOB,data_index TEXT);").unwrap();
        c
    }
    fn insert(c: &Connection, chat: i64, time: i64, server: i64, bytes: &[u8]) {
        c.execute(
            "INSERT INTO VoiceInfo VALUES(?1,?2,7,?3,?4,'')",
            rusqlite::params![chat, time, server, bytes],
        )
        .unwrap();
    }
    #[test]
    fn opus_header_across_shards_is_not_rewritten_as_silk() {
        let c = fixture();
        let data = b"#!OPUS_RAW_V1\x02\x01\x00\x03\x00\xf8\xff\xfe";
        insert_shard(&c, "1", &data[6..]);
        insert_shard(&c, "0", b"\x04#!OPUS");
        assert_eq!(query(&c, &tolerant_anchor(0)).unwrap(), Some(hex::encode(data)));
    }
    #[test]
    fn voice_is_bound_to_conversation_server_id_and_timestamp() {
        let c = fixture();
        let b = b"\x02#!SILK_V3\x01\x00\x01";
        let anchor = LiveVoiceAnchor {
            username: None,
            server_id: "9223372036854775000".into(),
            timestamp: 1700000000,
            timestamp_tolerance: 0,
        };
        insert(&c, 2, anchor.timestamp, anchor.server_key().unwrap(), b);
        insert(&c, 1, anchor.timestamp + 1, anchor.server_key().unwrap(), b);
        insert(&c, 1, anchor.timestamp, 42, b);
        assert_eq!(query(&c, &anchor).unwrap(), None);
        insert(&c, 1, anchor.timestamp, anchor.server_key().unwrap(), b);
        assert_eq!(query(&c, &anchor).unwrap(), Some(hex::encode(b)));
        insert(&c, 1, anchor.timestamp, anchor.server_key().unwrap(), b);
        assert_eq!(query(&c, &anchor).unwrap_err(), "LIVE_VOICE_AMBIGUOUS");
    }
    #[test]
    fn explicit_conversation_never_falls_back_to_filehelper() {
        let c = fixture();
        let mut anchor = LiveVoiceAnchor {
            username: Some("other".into()),
            server_id: "42".into(),
            timestamp: 1700000000,
            timestamp_tolerance: 0,
        };
        let first = b"\x02#!SILK_V3\x01\x00\x01";
        let second = b"\x02#!SILK_V3\x01\x00\x02";
        insert(&c, 1, anchor.timestamp, 42, first);
        assert_eq!(query(&c, &anchor).unwrap(), None);
        insert(&c, 2, anchor.timestamp, 42, second);
        assert_eq!(query(&c, &anchor).unwrap(), Some(hex::encode(second)));
        anchor.username = None;
        assert_eq!(query(&c, &anchor).unwrap(), Some(hex::encode(first)));
        anchor.username = Some("other' OR 1=1 --".into());
        assert_eq!(query(&c, &anchor).unwrap(), None);
        anchor.username = Some(String::new());
        assert_eq!(query(&c, &anchor).unwrap_err(), "LIVE_VOICE_ANCHOR_INVALID");
    }
    #[test]
    fn voice_rejects_missing_oversized_text_and_invalid_keys() {
        let anchor = LiveVoiceAnchor {
            username: None,
            server_id: "42".into(),
            timestamp: 1700000000,
            timestamp_tolerance: 0,
        };
        for bytes in [vec![], vec![0; 262145], b"not silk".to_vec()] {
            let c = fixture();
            insert(&c, 1, anchor.timestamp, 42, &bytes);
            assert!(query(&c, &anchor).is_err());
        }
        let c = fixture();
        c.execute(
            "INSERT INTO VoiceInfo VALUES(1,1700000000,7,42,'text','')",
            [],
        )
        .unwrap();
        assert!(query(&c, &anchor).is_err());
        for id in ["0", "-1", "042", "9223372036854775808"] {
            assert!(
                query(
                    &c,
                    &LiveVoiceAnchor {
                        username: None,
                        server_id: id.into(),
                        timestamp: anchor.timestamp,
                        timestamp_tolerance: 0,
                    }
                )
                .is_err()
            );
        }
    }

    #[test]
    fn voice_without_framing_byte_is_normalized() {
        let c = fixture();
        let anchor = LiveVoiceAnchor {
            username: None,
            server_id: "42".into(),
            timestamp: 1700000000,
            timestamp_tolerance: 0,
        };
        insert(&c, 1, anchor.timestamp, 42, b"#!SILK_V3\x01\x00\x01");
        assert_eq!(
            query(&c, &anchor).unwrap(),
            Some(hex::encode(b"\x02#!SILK_V3\x01\x00\x01"))
        );
    }
    #[test]
    fn invalid_header_classified_by_first_byte() {
        let anchor = LiveVoiceAnchor {
            username: None,
            server_id: "42".into(),
            timestamp: 1700000000,
            timestamp_tolerance: 0,
        };
        for (bytes, code) in [
            (b"\x00abc".as_slice(), "LIVE_VOICE_INVALID_HEADER_00"),
            (b"\x01abc".as_slice(), "LIVE_VOICE_INVALID_HEADER_01"),
            (b"\x03abc".as_slice(), "LIVE_VOICE_INVALID_HEADER_03"),
            (b"\x09abc".as_slice(), "LIVE_VOICE_INVALID_HEADER_OTHER"),
        ] {
            let c = fixture();
            insert(&c, 1, anchor.timestamp, 42, bytes);
            let err = query(&c, &anchor).unwrap_err();
            assert!(err.starts_with(code), "{err}");
            assert!(err.contains("_TBLOB_L4_IEMPTY_ONONE"), "{err}");
        }
    }
    fn insert_shard(c: &Connection, index: &str, bytes: &[u8]) {
        c.execute(
            "INSERT INTO VoiceInfo VALUES(1,1700000000,7,42,?1,?2)",
            rusqlite::params![bytes, index],
        )
        .unwrap();
    }
    #[test]
    fn shards_are_concatenated_in_data_index_order() {
        let c = fixture();
        let anchor = LiveVoiceAnchor {
            username: None,
            server_id: "42".into(),
            timestamp: 1700000000,
            timestamp_tolerance: 0,
        };
        // Inserted out of order; numeric order must win over text order
        // ("10" after "2").
        insert_shard(&c, "10", b"\x03");
        insert_shard(&c, "2", b"\x01\x00");
        insert_shard(&c, "0", b"\x02#!SILK_V3");
        assert_eq!(
            query(&c, &anchor).unwrap(),
            Some(hex::encode(b"\x02#!SILK_V3\x01\x00\x03"))
        );
        // A duplicate data_index is ambiguous, not another shard.
        insert_shard(&c, "2", b"\x09");
        assert_eq!(query(&c, &anchor).unwrap_err(), "LIVE_VOICE_AMBIGUOUS");
    }
    #[test]
    fn silk_header_at_offset_strips_prefix() {
        let anchor = LiveVoiceAnchor {
            username: None,
            server_id: "42".into(),
            timestamp: 1700000000,
            timestamp_tolerance: 0,
        };
        for stored in [
            b"\x00\x00\x02#!SILK_V3\x01".as_slice(),
            b"\x00\x00#!SILK_V3\x01".as_slice(),
            b"prefix#!SILK_V3\x01".as_slice(),
        ] {
            let c = fixture();
            insert(&c, 1, anchor.timestamp, 42, stored);
            assert_eq!(
                query(&c, &anchor).unwrap(),
                Some(hex::encode(b"\x02#!SILK_V3\x01"))
            );
        }
    }
    #[test]
    fn diagnostic_error_carries_metadata_only() {
        let anchor = LiveVoiceAnchor {
            username: None,
            server_id: "42".into(),
            timestamp: 1700000000,
            timestamp_tolerance: 0,
        };
        let c = fixture();
        c.execute(
            "INSERT INTO VoiceInfo VALUES(1,1700000000,7,42,'text-data','3')",
            [],
        )
        .unwrap();
        let err = query(&c, &anchor).unwrap_err();
        assert_eq!(err, "LIVE_VOICE_UNAVAILABLE_TTEXT_L9_I3_ONONE");
        assert!(err.len() <= 64);
    }
    fn tolerant_anchor(tolerance: i64) -> LiveVoiceAnchor {
        LiveVoiceAnchor {
            username: None,
            server_id: "42".into(),
            timestamp: 1700000000,
            timestamp_tolerance: tolerance,
        }
    }
    #[test]
    fn tolerance_window_matches_create_time_before_receive_stamp() {
        let b = b"\x02#!SILK_V3\x01\x00\x01";
        // Inside the window, including both inclusive bounds.
        for create_time in [
            1700000000 - 3600,
            1700000000 - 1,
            1700000000,
            1700000000 + 300,
        ] {
            let c = fixture();
            insert(&c, 1, create_time, 42, b);
            assert_eq!(
                query(&c, &tolerant_anchor(3600)).unwrap(),
                Some(hex::encode(b)),
                "create_time {create_time}"
            );
        }
        // Outside: older than the tolerance, or past the +300 clock-skew cap.
        for create_time in [1700000000 - 3601, 1700000000 + 301] {
            let c = fixture();
            insert(&c, 1, create_time, 42, b);
            assert_eq!(
                query(&c, &tolerant_anchor(3600)).unwrap(),
                None,
                "create_time {create_time}"
            );
        }
    }
    #[test]
    fn zero_tolerance_keeps_exact_timestamp_match() {
        let b = b"\x02#!SILK_V3\x01\x00\x01";
        for create_time in [1700000000 - 1, 1700000000 + 1, 1700000000 + 300] {
            let c = fixture();
            insert(&c, 1, create_time, 42, b);
            assert_eq!(
                query(&c, &tolerant_anchor(0)).unwrap(),
                None,
                "create_time {create_time}"
            );
        }
        let c = fixture();
        insert(&c, 1, 1700000000, 42, b);
        assert_eq!(
            query(&c, &tolerant_anchor(0)).unwrap(),
            Some(hex::encode(b))
        );
    }
    #[test]
    fn tolerance_window_still_requires_unique_exact_server_and_conversation() {
        let c = fixture();
        let b = b"\x02#!SILK_V3\x01\x00\x01";
        insert(&c, 2, 1700000000 - 60, 42, b); // other conversation
        insert(&c, 1, 1700000000 - 60, 43, b); // other server id
        assert_eq!(query(&c, &tolerant_anchor(3600)).unwrap(), None);
        insert(&c, 1, 1700000000 - 120, 42, b);
        assert_eq!(
            query(&c, &tolerant_anchor(3600)).unwrap(),
            Some(hex::encode(b))
        );
        insert(&c, 1, 1700000000 - 60, 42, b);
        assert_eq!(
            query(&c, &tolerant_anchor(3600)).unwrap_err(),
            "LIVE_VOICE_AMBIGUOUS"
        );
    }
    #[test]
    fn tolerance_out_of_range_is_rejected() {
        let c = fixture();
        let b = b"\x02#!SILK_V3\x01\x00\x01";
        insert(&c, 1, 1700000000, 42, b);
        for tolerance in [-1, LiveVoiceAnchor::MAX_TIMESTAMP_TOLERANCE + 1] {
            assert_eq!(
                query(&c, &tolerant_anchor(tolerance)).unwrap_err(),
                "LIVE_VOICE_ANCHOR_INVALID",
                "tolerance {tolerance}"
            );
        }
        // Both boundary values are accepted.
        assert!(query(&c, &tolerant_anchor(0)).unwrap().is_some());
        assert!(
            query(
                &c,
                &tolerant_anchor(LiveVoiceAnchor::MAX_TIMESTAMP_TOLERANCE)
            )
            .unwrap()
            .is_some()
        );
    }
    #[test]
    fn tolerance_defaults_to_zero_and_is_omitted_when_zero() {
        let legacy: LiveVoiceAnchor =
            serde_json::from_str(r#"{"server_id":"42","timestamp":1700000000}"#).unwrap();
        assert_eq!(legacy.timestamp_tolerance, 0);
        assert_eq!(
            serde_json::to_string(&legacy).unwrap(),
            r#"{"server_id":"42","timestamp":1700000000}"#
        );
        let tolerant = tolerant_anchor(3600);
        let wire = serde_json::to_string(&tolerant).unwrap();
        assert!(wire.contains(r#""timestamp_tolerance":3600"#), "{wire}");
        let round_trip: LiveVoiceAnchor = serde_json::from_str(&wire).unwrap();
        assert_eq!(round_trip, tolerant);
    }
}
