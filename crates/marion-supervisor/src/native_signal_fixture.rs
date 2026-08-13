const PROTOCOL_MAGIC: [u8; 4] = *b"MSF1";
const PROTOCOL_VERSION: u8 = 1;
const TERMINAL_BYTES_TAG: u8 = 1;
const HEADER_BYTES: usize = 10;
const MAX_RECORD_BYTES: usize = 4096;

#[derive(Debug, PartialEq, Eq)]
enum FixtureRecord {
    TerminalBytes(Vec<u8>),
}

#[derive(Debug, PartialEq, Eq)]
enum ProtocolError {
    Truncated,
    BadMagic,
    UnsupportedVersion(u8),
    UnknownTag(u8),
    RecordTooLarge { bytes: usize, limit: usize },
    TrailingBytes { bytes: usize },
}

fn encode_record(record: &FixtureRecord) -> Result<Vec<u8>, ProtocolError> {
    let FixtureRecord::TerminalBytes(payload) = record;
    let declared_len = payload.len();
    if declared_len > MAX_RECORD_BYTES {
        return Err(ProtocolError::RecordTooLarge {
            bytes: declared_len,
            limit: MAX_RECORD_BYTES,
        });
    }
    let mut encoded = Vec::with_capacity(HEADER_BYTES + payload.len());
    encoded.extend_from_slice(&PROTOCOL_MAGIC);
    encoded.push(PROTOCOL_VERSION);
    encoded.push(TERMINAL_BYTES_TAG);
    encoded.extend_from_slice(&(declared_len as u32).to_be_bytes());
    encoded.extend_from_slice(payload);
    Ok(encoded)
}

fn decode_record(encoded: &[u8]) -> Result<FixtureRecord, ProtocolError> {
    if encoded.len() < HEADER_BYTES {
        return Err(ProtocolError::Truncated);
    }
    if encoded[..PROTOCOL_MAGIC.len()] != PROTOCOL_MAGIC {
        return Err(ProtocolError::BadMagic);
    }
    if encoded[4] != PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion(encoded[4]));
    }
    if encoded[5] != TERMINAL_BYTES_TAG {
        return Err(ProtocolError::UnknownTag(encoded[5]));
    }
    let payload_len = u32::from_be_bytes(encoded[6..10].try_into().expect("fixed-size header"));
    let payload_len = usize::try_from(payload_len).expect("u32 fits usize on supported targets");
    if payload_len > MAX_RECORD_BYTES {
        return Err(ProtocolError::RecordTooLarge {
            bytes: payload_len,
            limit: MAX_RECORD_BYTES,
        });
    }
    if encoded.len() < HEADER_BYTES + payload_len {
        return Err(ProtocolError::Truncated);
    }
    if encoded.len() > HEADER_BYTES + payload_len {
        return Err(ProtocolError::TrailingBytes {
            bytes: encoded.len() - HEADER_BYTES - payload_len,
        });
    }
    Ok(FixtureRecord::TerminalBytes(
        encoded[HEADER_BYTES..HEADER_BYTES + payload_len].to_vec(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_protocol_round_trips_opaque_terminal_bytes() {
        let record = FixtureRecord::TerminalBytes(vec![0, 255]);
        let encoded = encode_record(&record).expect("bounded record encodes");

        assert_eq!(
            encoded,
            [b"MSF1".as_slice(), &[1, 1, 0, 0, 0, 2], &[0, 255]].concat()
        );
        assert_eq!(decode_record(&encoded), Ok(record));

        let truncated = [b"MSF1".as_slice(), &[1, 1, 0, 0, 0, 2], &[0]].concat();
        assert_eq!(decode_record(&truncated), Err(ProtocolError::Truncated));
    }

    #[test]
    fn binary_protocol_uses_locked_fixture_record_type() {
        let encoded = [b"MSF1".as_slice(), &[1, 1, 0, 0, 0, 0]].concat();
        let decoded = decode_record(&encoded).expect("empty terminal record decodes");

        assert!(std::any::type_name_of_val(&decoded).ends_with("::FixtureRecord"));
    }

    #[test]
    fn binary_protocol_round_trips_the_exact_record_size_boundary() {
        let record = FixtureRecord::TerminalBytes(vec![0xa5; MAX_RECORD_BYTES]);
        let encoded = encode_record(&record);

        assert_eq!(
            encoded.as_ref().map(Vec::len),
            Ok(HEADER_BYTES + MAX_RECORD_BYTES)
        );
        let encoded = encoded.expect("the inclusive record-size boundary encodes");
        assert_eq!(&encoded[..HEADER_BYTES], b"MSF1\x01\x01\x00\x00\x10\x00");
        assert_eq!(decode_record(&encoded), Ok(record));
    }

    #[test]
    fn binary_protocol_rejects_malformed_frames() {
        let valid = [b"MSF1".as_slice(), &[1, 1, 0, 0, 0, 1], &[42]].concat();

        assert_eq!(decode_record(&valid[..9]), Err(ProtocolError::Truncated));

        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        assert_eq!(decode_record(&bad_magic), Err(ProtocolError::BadMagic));

        let mut unsupported_version = valid.clone();
        unsupported_version[4] = 2;
        assert_eq!(
            decode_record(&unsupported_version),
            Err(ProtocolError::UnsupportedVersion(2))
        );

        let mut unknown_tag = valid.clone();
        unknown_tag[5] = 2;
        assert_eq!(
            decode_record(&unknown_tag),
            Err(ProtocolError::UnknownTag(2))
        );

        let oversized = [b"MSF1".as_slice(), &[1, 1, 0, 0, 0x10, 1]].concat();
        assert_eq!(
            decode_record(&oversized),
            Err(ProtocolError::RecordTooLarge {
                bytes: MAX_RECORD_BYTES + 1,
                limit: MAX_RECORD_BYTES,
            })
        );
        assert_eq!(
            encode_record(&FixtureRecord::TerminalBytes(vec![0; MAX_RECORD_BYTES + 1])),
            Err(ProtocolError::RecordTooLarge {
                bytes: MAX_RECORD_BYTES + 1,
                limit: MAX_RECORD_BYTES,
            })
        );

        let trailing = [b"MSF1".as_slice(), &[1, 1, 0, 0, 0, 1], &[42, 43]].concat();
        assert_eq!(
            decode_record(&trailing),
            Err(ProtocolError::TrailingBytes { bytes: 1 })
        );
    }
}
