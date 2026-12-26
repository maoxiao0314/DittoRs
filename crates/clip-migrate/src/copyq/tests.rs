use super::*;

fn field(dst: &mut Vec<u8>, bytes: &[u8]) {
    dst.extend((bytes.len() as u32).to_be_bytes());
    dst.extend(bytes);
}

fn string(dst: &mut Vec<u8>, value: &str) {
    field(
        dst,
        &value
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect::<Vec<_>>(),
    );
}

fn record(dst: &mut Vec<u8>, fields: &[(&str, bool, &[u8])]) {
    dst.extend((-2i32).to_be_bytes());
    dst.extend((fields.len() as u32).to_be_bytes());
    for &(name, compressed, data) in fields {
        string(dst, name);
        dst.push(compressed as u8);
        field(dst, data);
    }
}

fn decode(path: &Path) -> Result<Vec<Option<ClipItem>>> {
    let mut items = Vec::new();
    read(&files(path)?, &mut |i| {
        items.push(i);
        Ok(true)
    })?;
    Ok(items)
}

#[test]
fn v4_tabs_keep_notes_and_continue_after_corrupt_and_private_items() {
    let mut archive = Vec::new();
    field(&mut archive, b"CopyQ v4");
    archive.extend(1_u32.to_be_bytes());
    string(&mut archive, "tabs");
    archive.extend([0, 0, 0, 11, 0, 0, 0, 0, 2]);
    for name in ["One", "Two"] {
        string(&mut archive, name);
    }
    for name in ["One", "Two"] {
        let mut tab = 5_u32.to_be_bytes().to_vec();
        record(&mut tab, &[("4", true, b"bad")]);
        record(
            &mut tab,
            &[("4", false, b"private"), ("3secret", false, b"")],
        );
        record(&mut tab, &[("0FILE:image/png", false, b"external.png")]);
        record(&mut tab, &[("4", true, &u32::MAX.to_be_bytes())]);
        record(
            &mut tab,
            &[
                ("4", false, "合成".as_bytes()),
                ("2", false, name.as_bytes()),
                ("5", false, b"<i>text</i>"),
            ],
        );
        archive.extend(2_u32.to_be_bytes());
        string(&mut archive, "name");
        archive.extend([0, 0, 0, 10, 0]);
        string(&mut archive, name);
        string(&mut archive, "data");
        archive.extend([0, 0, 0, 12, 0]);
        field(&mut archive, &tab);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample.cpq");
    fs::write(&path, &archive).unwrap();
    let rows = decode(&path).unwrap();
    assert_eq!(rows.len(), 10);
    for (chunk, name) in rows.as_chunks::<5>().0.iter().zip(["One", "Two"]) {
        assert!(chunk[..4].iter().all(Option::is_none));
        let clip = chunk[4].as_ref().unwrap();
        assert_eq!(clip.preview_text, "合成");
        assert_eq!(clip.note, name);
        assert_eq!(clip.formats.len(), 2);
    }
    assert_eq!(fs::read(path).unwrap(), archive);
}

#[test]
fn legacy_qcompress_and_directory_streaming_respect_stop() {
    let dir = tempfile::tempdir().unwrap();
    let mut archive = Vec::new();
    field(&mut archive, b"CopyQ v2");
    string(&mut archive, "One");
    let mut tab = 1_u32.to_be_bytes().to_vec();
    tab.extend(1_u32.to_be_bytes());
    string(&mut tab, "text/plain");
    // qCompress("plain") from Qt's QDataStream.
    field(
        &mut tab,
        &[
            0, 0, 0, 5, 120, 156, 43, 200, 73, 204, 204, 3, 0, 6, 72, 2, 21,
        ],
    );
    archive.extend(&tab);
    fs::write(dir.path().join("a.cpq"), archive).unwrap();
    fs::write(dir.path().join("copyq_tab_QQ==.dat"), tab).unwrap();
    fs::write(dir.path().join("copyq_cmds.dat"), "never import").unwrap();
    fs::write(dir.path().join("top.txt"), "line 1\r\nline 2").unwrap();
    fs::write(
        dir.path().join("items.json"),
        r#"{"items":["one",{"text/plain":"two","note":"notes"},null]}"#,
    )
    .unwrap();
    fs::write(dir.path().join("more.jsonl"), "{}\n\"second\"").unwrap();
    let rows = decode(dir.path()).unwrap();
    assert_eq!(rows.len(), 9);
    assert_eq!(
        rows.iter()
            .flatten()
            .filter(|item| item.preview_text == "plain")
            .count(),
        2
    );
    assert_eq!(rows[3].as_ref().unwrap().note, "notes");
    assert_eq!(rows[8].as_ref().unwrap().preview_text, "line 2");
    let mut count = 0;
    read(&files(dir.path()).unwrap(), &mut |_| {
        count += 1;
        Ok(false)
    })
    .unwrap();
    assert_eq!(count, 1);
}

#[test]
fn encrypted_export_does_not_read_payload_as_history() {
    let mut data = Vec::new();
    field(&mut data, b"CopyQ v5");
    assert!(matches!(
        qt::archive(&mut data.as_slice(), &mut |_| panic!()),
        Err(ImportError::Schema(_))
    ));
}

#[test]
fn v3_nested_tabs_resume_after_invalid_record_framing() {
    let mut data = Vec::new();
    field(&mut data, b"CopyQ v3");
    data.extend(1_u32.to_be_bytes());
    string(&mut data, "tabs");
    data.extend([0, 0, 0, 9, 0, 0, 0, 0, 2]); // QVariantList with two tab maps
    for malformed in [true, false] {
        data.extend([0, 0, 0, 8, 0, 0, 0, 0, 1]);
        string(&mut data, "data");
        data.extend([0, 0, 0, 12, 0]);
        let mut tab = 1_u32.to_be_bytes().to_vec();
        if malformed {
            tab.extend((-10_i32).to_be_bytes());
        }
        record(&mut tab, &[("4", false, b"second")]);
        field(&mut data, &tab);
    }
    let mut seen = Vec::new();
    qt::archive(&mut data.as_slice(), &mut |row| {
        seen.push(row.map(|c| c.preview_text));
        Ok(true)
    })
    .unwrap();
    assert_eq!(seen, [None, Some("second".into())]);
}

#[test]
fn malformed_header_or_missing_tab_cannot_report_an_empty_success() {
    let mut archive = Vec::new();
    field(&mut archive, b"CopyQ v4");
    archive.extend(1_u32.to_be_bytes());
    string(&mut archive, "tabs");
    archive.extend([0, 0, 0, 11, 0, 0, 0, 0, 1]);
    string(&mut archive, "one");
    for extra in [&[][..], &[0, 0, 0, 0]] {
        let data = [archive.as_slice(), extra].concat();
        assert!(qt::archive(&mut data.as_slice(), &mut |_| panic!()).is_err());
    }
    let mut data = Vec::new();
    field(&mut data, b"CopyQ v3");
    data.extend(1_u32.to_be_bytes());
    string(&mut data, "tabs");
    data.extend([0, 0, 0, 10, 0]);
    string(&mut data, "not a list");
    assert!(qt::archive(&mut data.as_slice(), &mut |_| panic!()).is_err());
}

#[test]
fn private_copyq_mime_parameters_and_case_cannot_bypass_filter() {
    for key in [
        "Application/X-CopyQ-Hidden",
        "application/x-copyq-secret; charset=utf-8",
    ] {
        assert!(
            item(vec![
                ("text/plain".into(), b"synthetic".to_vec()),
                (key.into(), vec![])
            ])
            .is_none()
        );
    }
    let clip = item(vec![
        ("text/plain".into(), b"public".to_vec()),
        (
            "Application/X-CopyQ-Private-Plugin".into(),
            b"ignored".to_vec(),
        ),
    ])
    .unwrap();
    assert_eq!(clip.formats.len(), 1);
}

#[test]
fn broken_record_frame_counts_all_unrecoverable_rows() {
    let mut tab = 3_u32.to_be_bytes().to_vec();
    tab.extend((-100_i32).to_be_bytes());
    let mut skipped = 0;
    qt::tab(&mut tab.as_slice(), &mut |row| {
        assert!(row.is_none());
        skipped += 1;
        Ok(true)
    })
    .unwrap();
    assert_eq!(skipped, 3);
}

#[test]
fn json_budget_counts_structure_without_rejecting_punctuation_in_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bounded.json");
    let crowded = format!("[{}null]", "[],".repeat(300_000));
    fs::write(&path, &crowded).unwrap();
    assert!(matches!(decode(&path), Err(ImportError::InvalidPayload)));
    fs::write(&path, serde_json::to_vec(&crowded).unwrap()).unwrap();
    assert_eq!(decode(&path).unwrap().len(), 1);
}

#[path = "../../../tests/xorshift.rs"]
mod corpus;

#[test]
fn deterministic_fuzz_copyq_streams() -> Result<()> {
    use flate2::{Compression, write::ZlibEncoder};
    use std::io::Write;

    let mut next = corpus::xorshift64(0x0043_6f70_7951);
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&[b'a'; 65536])?;
    let compressed = encoder.finish()?;
    for case in 0..corpus::CASES {
        let value = next();
        let mut data = Vec::new();
        match case % 4 {
            0 | 1 => {
                // A real zlib stream with a false output length or a damaged checksum.
                let size = match case % 8 {
                    0 => LIMIT as u32 + 1 + value as u32 % 65536,
                    4 => 1 + value as u32 % 65535,
                    _ => 65536,
                };
                let mut body = size.to_be_bytes().to_vec();
                body.extend(&compressed);
                if case % 4 == 1 {
                    let at = body.len() - 4;
                    for (byte, mask) in body[at..].iter_mut().zip((value as u32 | 1).to_be_bytes())
                    {
                        *byte ^= mask;
                    }
                }
                data.extend(2_u32.to_be_bytes());
                record(&mut data, &[("4", true, &body)]);
                record(&mut data, &[("4", false, b"next")]);
                let mut rows = Vec::new();
                qt::tab(&mut data.as_slice(), &mut |row| {
                    rows.push(row.map(|c| c.preview_text));
                    Ok(true)
                })?;
                assert_eq!(rows, [None, Some("next".into())], "case {case}");
                continue;
            }
            2 => {
                field(&mut data, b"CopyQ v2");
                string(&mut data, &format!("tab{value}😀"));
                if value & 1 == 0 {
                    data.truncate(data.len() - 1 - value as usize % 4);
                } else {
                    // A high surrogate at the end of an otherwise complete tab name.
                    data.truncate(data.len() - 2);
                    let n = (data.len() - 16) as u32;
                    data[12..16].copy_from_slice(&n.to_be_bytes());
                    data.extend(0_u32.to_be_bytes());
                }
            }
            _ => {
                field(&mut data, b"CopyQ v3");
                data.extend(2_u32.to_be_bytes());
                string(&mut data, &format!("setting{value}"));
                // Complete nested QVariantLists followed by a valid empty tabs list.
                for _ in 0..17 + value % 64 {
                    data.extend([0, 0, 0, 9, 0, 0, 0, 0, 1]);
                }
                data.extend([0, 0, 0, 1, 0, 1]);
                string(&mut data, "tabs");
                data.extend([0, 0, 0, 9, 0, 0, 0, 0, 0]);
            }
        }
        let mut emitted = 0;
        let result = qt::archive(&mut data.as_slice(), &mut |_| {
            emitted += 1;
            Ok(true)
        });
        assert!(result.is_err(), "case {case}");
        assert_eq!(emitted, 0, "case {case}");
    }
    Ok(())
}

#[test]
fn copyq_rejects_eof_amplification_and_handles_invalid_qvariant_and_empty_compressed() {
    // 4-byte truncated tab claiming 100,000 items must fail immediately rather than amplify.
    let truncated = 100_000_u32.to_be_bytes();
    let mut emitted = 0;
    assert!(
        qt::tab(&mut truncated.as_slice(), &mut |_| {
            emitted += 1;
            Ok(true)
        })
        .is_err()
    );
    assert_eq!(emitted, 0);

    // QVariant::Invalid (type=0, isNull=1) in an ignored setting must not consume a length word.
    let mut archive = Vec::new();
    field(&mut archive, b"CopyQ v3");
    archive.extend(2_u32.to_be_bytes());
    string(&mut archive, "ignored_null");
    archive.extend([0, 0, 0, 0, 1]); // type=0 (Invalid), isNull=1, NO length
    string(&mut archive, "tabs");
    archive.extend([0, 0, 0, 9, 0, 0, 0, 0, 1]); // QVariantList of 1 tab
    archive.extend([0, 0, 0, 8, 0, 0, 0, 0, 1]); // QVariantMap with 1 key
    string(&mut archive, "data");
    archive.extend([0, 0, 0, 12, 0]);
    let mut tab = 1_u32.to_be_bytes().to_vec();
    // Empty compressed field (n=0, compressed=true) alongside plain text in v-2.
    record(&mut tab, &[("4", false, b"kept"), ("3extra", true, b"")]);
    field(&mut archive, &tab);
    let mut rows = Vec::new();
    qt::archive(&mut archive.as_slice(), &mut |r| {
        rows.push(r.map(|c| c.preview_text));
        Ok(true)
    })
    .unwrap();
    assert_eq!(rows, [Some("kept".into())]);
}
