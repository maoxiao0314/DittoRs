use super::*;
use crate::Linux;
use clip_platform::Desktop;
use std::sync::mpsc;

#[test]
#[ignore = "requires an isolated X11 display"]
fn xvfb_xfixes_multiformat_secret_and_incr_roundtrip()
-> std::result::Result<(), Box<dyn std::error::Error>> {
    assert_eq!(std::env::var("DITTORS_TEST_X11").as_deref(), Ok("1"));
    let (sender_sink, sender_rx) = crate::test_sink();
    let sender = start(sender_sink)?;
    let (receiver_sink, receiver_rx) = crate::test_sink();
    let _receiver = start(receiver_sink)?;
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(2, 3, image::Rgba([12, 34, 56, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
    let offer = Offer::from([
        ("UTF8_STRING".into(), "你好 X11".as_bytes().to_vec()),
        ("text/html".into(), "<i>你好</i>".as_bytes().to_vec()),
        ("image/png".into(), png),
        (
            "text/uri-list".into(),
            b"file:///example%20file.txt\r\n".to_vec(),
        ),
    ]);
    let stale = Linux::clipboard_sequence();
    sender.publish(offer.clone(), stale)?;
    assert_eq!(receiver_rx.recv_timeout(TIMEOUT)?, offer);
    assert!(matches!(
        sender.publish(offer, stale),
        Err(Error::ClipboardChanged)
    ));
    for hint in [
        &b"secret"[..],
        b"SeCrEt\0",
        b"",
        b"secret\0public",
        &[0xff],
        &[b'x'; 257],
    ] {
        sender.publish(
            Offer::from([
                ("UTF8_STRING".into(), b"synthetic private text".to_vec()),
                (SECRET.into(), hint.to_vec()),
            ]),
            Linux::clipboard_sequence(),
        )?;
        assert!(matches!(
            receiver_rx.recv_timeout(Duration::from_millis(150)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
    }
    for n in [2 * CHUNK, 1024 * 1024 + 11] {
        let data = (0..n).map(|i| b'a' + (i % 26) as u8).collect::<Vec<_>>();
        let kind = "text/plain;charset=utf-8";
        sender.publish(
            Offer::from([(kind.to_owned(), data.clone())]),
            Linux::clipboard_sequence(),
        )?;
        let captured = receiver_rx.recv_timeout(TIMEOUT)?;
        assert!(captured.get(kind) == Some(&data));
    }
    assert!(matches!(
        sender_rx.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    Ok(())
}
