use super::*;
use std::io::{Seek, SeekFrom};

use crate::corpus;

#[test]
fn deterministic_fuzz_dtp2_records() -> Result<()> {
    let mut next = corpus::xorshift64(0x4454_5032);
    let dir = tempfile::tempdir()?;
    let mut slab = File::create(path(dir.path(), 1))?;
    for case in 0..corpus::CASES {
        let value = next();
        let payload = value.to_le_bytes();
        let hash = blake3::hash(&payload);
        let mut loc = Location {
            id: 1,
            offset: 0,
            stored: payload.len() as u64,
        };
        let mut bytes = Record {
            hash: &hash,
            codec: "raw",
            raw: payload.len(),
            stored: loc.stored,
        }
        .header()?
        .to_vec();
        bytes.extend(payload);
        let flip = 1 << (value % 8);
        match case % 8 {
            0 => bytes.truncate((value % HEADER) as usize),
            1 => bytes[4..12].copy_from_slice(&(u64::MAX - value % 4096).to_le_bytes()),
            2 => bytes[12..20].copy_from_slice(&(u64::MAX - value % 4096).to_le_bytes()),
            3 => bytes[value as usize % 4] ^= flip,
            4 => {
                loc.offset = 1 + value % (HEADER - 1);
                // Keep the displaced extent readable so this reaches the header comparison.
                bytes.resize(bytes.len() + loc.offset as usize, 0);
            }
            5 => bytes[21 + value as usize % 32] ^= flip,
            6 => bytes[HEADER as usize + value as usize % payload.len()] ^= flip,
            _ => loc.offset = u64::MAX - value % HEADER,
        }
        slab.seek(SeekFrom::Start(0))?;
        slab.write_all(&bytes)?;
        slab.set_len(bytes.len() as u64)?;
        let opened = Scan::default().open(dir.path(), loc, &hash, "raw", payload.len());
        let result = if case % 8 == 6 {
            // The original header is authentic. Only hashing the payload detects this change.
            blob::verify_reader(opened?, "raw", payload.len(), &hash, loc.stored)
        } else {
            opened.map(drop)
        };
        assert!(
            matches!(result, Err(StoreError::InvalidBlob)),
            "case {case}"
        );
    }
    Ok(())
}
