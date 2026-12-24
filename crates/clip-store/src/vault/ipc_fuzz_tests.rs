use super::*;

use crate::corpus;

#[test]
fn deterministic_fuzz_broker_frames() -> io::Result<()> {
    let mut next = corpus::xorshift64(0x4454_5632);
    let mut wire = Vec::new();
    Header::request(Op::Read).send(&mut wire, &[0x5a; FRAME_SIZE])?;
    for case in 0..corpus::CASES {
        let mut data = wire.clone();
        let value = next();
        data[16..24].copy_from_slice(&value.to_le_bytes());
        data[FRAME_SIZE + 16..FRAME_SIZE + 24].copy_from_slice(&value.to_le_bytes());
        let mut expected = io::ErrorKind::InvalidData;
        match case % 6 {
            0 => data[4] = 8 + (value % 248) as u8,
            1 => data[8..12].copy_from_slice(&(u32::MAX - value as u32 % 4096).to_le_bytes()),
            2 => {
                data[8..12].copy_from_slice(&(LIMIT as u32 + 1 + value as u32 % 4096).to_le_bytes())
            }
            3 => {
                let offset = (FRAME_SIZE - HEADER) as u32;
                data[FRAME_SIZE + 12..FRAME_SIZE + 16]
                    .copy_from_slice(&(offset ^ (1 << (value % 32))).to_le_bytes());
            }
            4 => data[12..16].copy_from_slice(&(u32::MAX - value as u32 % 4096).to_le_bytes()),
            _ => {
                data.truncate(value as usize % data.len());
                expected = io::ErrorKind::UnexpectedEof;
            }
        }
        assert_eq!(
            Header::receive(data.as_slice()).err().map(|e| e.kind()),
            Some(expected),
            "case {case}"
        );
    }
    Ok(())
}
