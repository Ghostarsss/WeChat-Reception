//! Exact server ID + selected-conversation binding and exact-or-windowed
//! timestamp, using the observed VoiceInfo schema.
use crate::{
    live::ReadView,
    live_protocol::{LiveVoiceAnchor, LiveVoicePayload},
};
use rusqlite::Connection;
use std::path::Path;
use zeroize::Zeroizing;

fn query(c: &Connection, anchor: &LiveVoiceAnchor) -> Result<Option<String>, &'static str> {
    let server = anchor.server_key().ok_or("LIVE_VOICE_ANCHOR_INVALID")?;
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
            .map_err(|_| "LIVE_VOICE_SCHEMA_UNSUPPORTED")?;
        if !exists {
            return Err("LIVE_VOICE_SCHEMA_UNSUPPORTED");
        }
        let columns: Vec<String> = c
            .prepare("SELECT name FROM pragma_table_info(?1) LIMIT 65")
            .map_err(|_| "LIVE_VOICE_SCHEMA_UNSUPPORTED")?
            .query_map([table], |r| r.get(0))
            .map_err(|_| "LIVE_VOICE_SCHEMA_UNSUPPORTED")?
            .collect::<Result<_, _>>()
            .map_err(|_| "LIVE_VOICE_SCHEMA_UNSUPPORTED")?;
        if columns.len() > 64 || !required.iter().all(|n| columns.iter().any(|c| c == n)) {
            return Err("LIVE_VOICE_SCHEMA_UNSUPPORTED");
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
    let mut statement=c.prepare("SELECT length(voice_data),CASE WHEN typeof(voice_data)='blob' AND length(voice_data) BETWEEN 1 AND 262144 THEN voice_data ELSE NULL END FROM VoiceInfo WHERE chat_name_id IN (SELECT rowid FROM Name2Id WHERE user_name=?4) AND svr_id=?1 AND create_time BETWEEN ?2 AND ?3 LIMIT 2").map_err(|_|"LIVE_VOICE_SCHEMA_UNSUPPORTED")?;
    let mut rows = statement
        .query(rusqlite::params![
            server,
            earliest,
            latest,
            anchor.conversation()
        ])
        .map_err(|_| "LIVE_VOICE_READ_FAILED")?;
    let Some(row) = rows.next().map_err(|_| "LIVE_VOICE_READ_FAILED")? else {
        return Ok(None);
    };
    let length: Option<i64> = row.get(0).map_err(|_| "LIVE_VOICE_INVALID")?;
    let bytes = Zeroizing::new(
        row.get::<_, Option<Vec<u8>>>(1)
            .map_err(|_| "LIVE_VOICE_INVALID")?
            .ok_or("LIVE_VOICE_UNAVAILABLE")?,
    );
    if length != Some(bytes.len() as i64) {
        return Err("LIVE_VOICE_INVALID_LENGTH");
    }
    // WeChat 4.2.2.x may store voice_data without the leading 0x02
    // framing byte; normalize to the canonical SILK stream. Any other
    // header remains invalid (no guessing at encrypted/foreign data).
    let normalized;
    let bytes: &[u8] = if bytes.starts_with(b"\x02#!SILK_V3") {
        &bytes
    } else if bytes.starts_with(b"#!SILK_V3") {
        normalized = {
            let mut v = Vec::with_capacity(bytes.len() + 1);
            v.push(0x02);
            v.extend_from_slice(&bytes);
            Zeroizing::new(v)
        };
        &normalized
    } else {
        // Diagnostic classification by first byte only (no content
        // leaves the worker): tells apart zeroed/encrypted/foreign
        // headers on new WeChat builds without guessing a decode.
        return Err(match bytes.first() {
            Some(0x00) => "LIVE_VOICE_INVALID_HEADER_00",
            Some(0x01) => "LIVE_VOICE_INVALID_HEADER_01",
            Some(0x03) => "LIVE_VOICE_INVALID_HEADER_03",
            _ => "LIVE_VOICE_INVALID_HEADER_OTHER",
        });
    };
    if rows.next().map_err(|_| "LIVE_VOICE_READ_FAILED")?.is_some() {
        return Err("LIVE_VOICE_AMBIGUOUS");
    }
    Ok(Some(hex::encode(bytes)))
}

pub(crate) fn read(
    path: &Path,
    key: &str,
    anchor: &LiveVoiceAnchor,
) -> Result<LiveVoicePayload, &'static str> {
    let view = ReadView::open(path, key)?;
    let silk_hex = query(&view.connection, anchor)?;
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
            assert_eq!(query(&c, &anchor).unwrap_err(), code);
        }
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
