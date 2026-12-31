use super::*;
use crate::{Captured, PasteOutcome};
use clip_core::model::FormatKind;
use clip_platform::engine::{CaptureBudget as Budget, MAX_CAPTURES};
use std::cell::RefCell;

#[test]
fn capture_bytes_are_shared_until_delivery_and_oversize_runs_alone() {
    let gate = CaptureGate::default();
    let budget = Budget::default();
    let reserve = |bytes| budget.reserve(bytes, &gate, 0);
    let mut first = reserve(CAPTURE_BYTES).unwrap();
    assert!(reserve(1).is_none());
    first.shrink(1);
    let other = reserve(CAPTURE_BYTES - 1).unwrap();
    assert!(reserve(1).is_none());
    drop(other);
    assert!(reserve(usize::MAX).is_none());
    assert!(first.is_current());
    gate.invalidate();
    assert!(!first.is_current());
    drop(first);
    let big = reserve(usize::MAX).unwrap();
    assert!(big.is_oversize());
    assert!(reserve(1).is_none());
    drop(big);
    assert!(reserve(CAPTURE_BYTES).is_some());
}

#[test]
fn file_drop_is_charged_before_queueing_and_invalidated_by_policy_or_lock() {
    let gate = CaptureGate::default();
    let paths = || vec![std::path::PathBuf::from(r"C:\synthetic.txt")];
    let full = gate.budget().reserve(CAPTURE_BYTES, &gate, 0).unwrap();
    assert!(FileDrop::reserve(&gate, paths()).is_err());
    drop(full);
    let pending = FileDrop::reserve(&gate, paths()).unwrap();
    let mut settings = Config::default();
    settings.policy.blocked_formats.push("CF_HDROP".into());
    gate.configure(&settings);
    assert!(!pending.permit.is_current());
    drop(pending);
    gate.configure(&Config::default());
    let pending = FileDrop::reserve(&gate, paths()).unwrap();
    gate.set_locked(true);
    assert!(FileDrop::reserve(&gate, paths()).is_err());
    gate.set_locked(false);
    assert!(!pending.permit.is_current());
    gate.toggle();
    assert!(FileDrop::reserve(&gate, paths()).is_err());
}

#[test]
fn shutdown_drains_accepted_drops_in_order_but_never_reads_the_clipboard() {
    let (tx, rx) = channel();
    let (events, _output) = channel();
    let (submit, order) = channel();
    let gate = CaptureGate::default();
    let files =
        |name: &str| FileDrop::reserve(&gate, vec![std::path::PathBuf::from(name)]).unwrap();
    tx.send(Work::DropFiles(files(r"C:\old"))).unwrap();
    gate.invalidate();
    for name in [r"C:\one", r"C:\two"] {
        tx.send(Work::DropFiles(files(name))).unwrap();
    }
    tx.send(Work::Changed {
        sequence: 1,
        generation: gate.generation().unwrap(),
    })
    .unwrap();
    tx.send(Work::Stop).unwrap();
    Worker {
        announce_paste: false,
        owner: 0,
        events,
        stopping: &AtomicBool::new(true),
        gate,
    }
    .run(
        Config::default(),
        rx,
        Some(Box::new(move |capture| {
            let Captured::Regular(item, _, permit) = capture else {
                panic!("private")
            };
            assert_eq!(permit.bytes(), item.formats[0].data.len());
            submit.send(item.file_paths[0].clone()).is_ok()
        })),
        |_, _, _, _, _| panic!("read during shutdown"),
    );
    assert_eq!(
        order.into_iter().collect::<Vec<_>>(),
        [r"C:\one", r"C:\two"]
    );
}

#[test]
fn full_private_queue_rejects_without_falling_back_to_history() {
    let (events, output) = channel();
    let gate = CaptureGate::default();
    let private = gate.secret_budget();
    let _full = private.reserve(CAPTURE_BYTES, &gate, 0).unwrap();
    let snapshot = Snapshot {
        sequence: 1,
        policy: privacy::SensitivePolicy::Ephemeral,
        rules: Default::default(),
        item: Box::new(ClipItem::text("PGPASSWORD=synthetic")),
        permit: Budget::default().reserve(1024, &gate, 0).unwrap(),
        max_total_bytes: 1024,
    };
    let worker = Worker {
        announce_paste: false,
        owner: 0,
        events,
        stopping: &AtomicBool::new(false),
        gate,
    };
    assert!(worker.classify(
        snapshot,
        &Some(Box::new(|_| panic!("unexpected submission"))),
    ));
    assert!(matches!(
        output.try_recv(),
        Ok(Event::Ignored("secret_backpressure"))
    ));
}

#[test]
fn burst_counter_ignores_normal_formats_pause_and_backward_sequences() {
    let mut watch = SequenceWatch {
        generation: Some(0),
        last: 20,
        bursts: 0,
    };
    assert_eq!(watch.observe(Some(0), 21, 26), None);
    assert_eq!(watch.observe(Some(0), 26, 26), None);
    assert_eq!(watch.observe(Some(0), 29, 83), Some(1));
    assert_eq!(watch.observe(Some(0), 29, 83), None);
    assert_eq!(watch.observe(Some(0), 140, 140), Some(2));
    assert_eq!(watch.observe(Some(2), 310, 310), None);
    assert_eq!(watch.observe(Some(2), 7, 7), None);
    assert_eq!(watch.observe(Some(2), 8, 0), None);
    assert_eq!(watch.observe(None, 8, 92), None);
    assert_eq!(watch.observe(Some(3), u32::MAX - 30, 14), Some(3));
}

#[test]
fn backpressure_budget_is_per_sequence_and_capture_generation() {
    let mut pressure = Backpressure::default();
    for _ in 0..20 {
        assert!(pressure.retry(3, 100));
    }
    assert!(pressure.retry(3, 101));
    for _ in 1..20 {
        assert!(pressure.retry(3, 101));
    }
    assert!(!pressure.retry(3, 101));
    assert!(pressure.retry(4, 101));
}

#[test]
fn blocked_classifier_preserves_order_and_does_not_block_control() {
    let (tx, rx) = channel();
    let (events, output) = channel();
    let (submit, order) = channel::<usize>();
    let (release, wait) = channel();
    let (barrier, ready) = channel();
    let mut calls = 0;
    thread::scope(|scope| {
        scope.spawn(move || {
            for sequence in 1..=MAX_CAPTURES as u32 + 2 {
                tx.send(Work::Changed {
                    sequence,
                    generation: 0,
                })
                .unwrap();
            }
            tx.send(Work::AfterCaptures(Box::new(move |result| {
                barrier.send(result.is_ok()).is_ok()
            })))
            .unwrap();
            // Invalid owner fails before opening the clipboard.
            tx.send(Work::Copy {
                allowed: Box::new(|| true),
                content: ClipboardCopy::Item(Box::new(ClipItem::text("test")), 0),
                sequence: 0,
            })
            .unwrap();
            tx.send(Work::Stop).unwrap();
            assert!(matches!(
                output.recv_timeout(Duration::from_secs(5)),
                Ok(Event::Ignored("capture_backpressure"))
            ));
            assert!(matches!(
                output.recv_timeout(Duration::from_secs(5)),
                Ok(Event::Warning(crate::Error::Invalid(_)))
            ));
            assert_eq!(ready.recv_timeout(Duration::from_secs(5)), Ok(false));
            release.send(()).unwrap();
        });
        let wait = std::cell::Cell::new(Some(wait));
        Worker {
            announce_paste: false,
            owner: 0,
            events,
            stopping: &AtomicBool::new(false),
            gate: CaptureGate::default(),
        }
        .run(
            Config::default(),
            rx,
            Some(Box::new(move |clip| {
                if let Some(wait) = wait.take() {
                    wait.recv_timeout(Duration::from_secs(10)).unwrap();
                }
                let Captured::Regular(item, _, _) = clip else {
                    panic!("private")
                };
                submit.send(item.preview_text.parse().unwrap()).is_ok()
            })),
            |_, _, _, seq, _| {
                calls += 1;
                Ok((
                    seq,
                    Capture::Item(Box::new(ClipItem::text(&seq.to_string()))),
                ))
            },
        );
    });
    assert_eq!(calls, MAX_CAPTURES);
    assert_eq!(
        order.into_iter().collect::<Vec<_>>(),
        (1..=MAX_CAPTURES).collect::<Vec<_>>()
    );
}

#[test]
fn queued_plain_copy_cannot_cross_a_lock_unlock_cycle() {
    let gate = CaptureGate::default();
    let (tx, rx) = std::sync::mpsc::channel();
    let (events, output) = std::sync::mpsc::channel();
    tx.send(Work::Copy {
        allowed: gate.publication(),
        content: ClipboardCopy::Item(Box::new(ClipItem::text("synthetic")), 0),
        sequence: 1,
    })
    .unwrap();
    tx.send(Work::Stop).unwrap();
    gate.set_locked(true);
    gate.set_locked(false);
    Worker {
        announce_paste: false,
        owner: 0,
        events,
        stopping: &AtomicBool::new(false),
        gate,
    }
    .run(Config::default(), rx, None, |_, _, _, _, _| unreachable!());
    assert!(matches!(
        output.try_recv(),
        Ok(Event::Warning(crate::Error::Stopped))
    ));
}

#[test]
fn lock_revokes_private_writes_without_resuming_paused_capture() {
    let gate = CaptureGate::default();
    let active = gate.publication();
    assert!(active());
    gate.set_locked(true);
    assert!(!active());
    assert_eq!(gate.generation(), None);
    let locked = gate.publication();
    assert!(gate.toggle());
    gate.set_locked(false);
    assert_eq!(gate.generation(), None);
    assert!(!active() && !locked());
    assert!(!gate.toggle());
    assert!(gate.generation().is_some());
    assert!(gate.publication()());
}

#[test]
fn resume_never_replays_pending_or_inflight_captures() {
    let gate = CaptureGate::default();
    let reader = gate.clone();
    let pending = reader.generation();
    assert_eq!(pending, Some(0));
    assert!(gate.toggle());
    assert_eq!(reader.generation(), None);
    assert!(!gate.toggle());
    assert_ne!(reader.generation(), pending);
    assert_eq!(reader.generation(), Some(2));
}

#[test]
fn pause_during_classification_discards_public_and_private_results() {
    let gate = CaptureGate::default();
    let public = || {
        Captured::Regular(
            Box::new(ClipItem::text("public")),
            1024,
            Budget::default().reserve(1024, &gate, 0).unwrap(),
        )
    };
    let private = |generation| {
        Captured::Sensitive(
            privacy::Secret::new("synthetic".into(), privacy::SensitivePolicy::Ephemeral),
            gate.secret_budget()
                .reserve(1024, &gate, generation)
                .unwrap(),
        )
    };
    assert!(public().current(false).is_some());
    gate.toggle();
    gate.toggle();
    assert!(public().current(false).is_none());
    assert!(private(0).current(false).is_none());
    assert!(private(2).current(false).is_some());
    assert!(public().current(true).is_none());
}

#[test]
fn capture_limit_follows_the_snapshot_across_config_reload() {
    let (tx, rx) = std::sync::mpsc::channel();
    let (events, _output) = std::sync::mpsc::channel();
    let (submit, limits) = std::sync::mpsc::channel();
    for sequence in [1, 2] {
        let mut config = Config::default();
        config.policy.max_total_bytes = sequence as usize * 1024;
        tx.send(Work::Reload(Box::new(config))).unwrap();
        tx.send(Work::Changed {
            sequence,
            generation: 0,
        })
        .unwrap();
    }
    drop(tx);
    Worker {
        announce_paste: false,
        owner: 0,
        events,
        stopping: &AtomicBool::new(false),
        gate: CaptureGate::default(),
    }
    .run(
        Config::default(),
        rx,
        Some(Box::new(move |clip| {
            let Captured::Regular(_, limit, _) = clip else {
                panic!("unexpected sensitive item")
            };
            submit.send(limit).is_ok()
        })),
        |_, _, _, seq, _| Ok((seq, Capture::Item(Box::new(ClipItem::text("ordinary"))))),
    );
    assert_eq!(limits.into_iter().collect::<Vec<_>>(), [1024, 2048]);
}

#[test]
fn rapid_browser_multiformat_notifications_reach_the_app_sink_once_per_write() {
    let (tx, rx) = channel();
    let (events, output) = channel();
    let (capture, sink) = channel();
    // Each write can advance the sequence while Windows synthesizes text aliases.
    for sequence in 1..=20 {
        tx.send(Work::Changed {
            sequence,
            generation: 0,
        })
        .unwrap();
    }
    drop(tx);
    Worker {
        announce_paste: false,
        owner: 0,
        events,
        stopping: &AtomicBool::new(false),
        gate: CaptureGate::default(),
    }
    .run(
        Config::default(),
        rx,
        Some(Box::new(move |clip| capture.send(clip).is_ok())),
        |policy, _, _, seq, _| {
            assert_eq!(seq % 2, 1);
            let text = format!("echo synthetic-browser-copy-{}", seq.div_ceil(2));
            let mut item = ClipItem::captured("msedge.exe".to_owned());
            let formats = [
                (13, "CF_UNICODETEXT".to_owned()),
                (1, "CF_TEXT".to_owned()),
                (7, "CF_OEMTEXT".to_owned()),
                (16, "CF_LOCALE".to_owned()),
            ];
            policy.capture_formats(&mut item, &formats, |id, _| {
                Some(match id {
                    13 => ClipFormat::unicode(&text).data,
                    16 => 1033u32.to_le_bytes().to_vec(),
                    _ => format!("{text}\0").into_bytes(),
                })
            });
            Ok((seq + 1, Capture::Item(Box::new(item))))
        },
    );
    assert!(output.try_recv().is_err());
    for n in 1..=10 {
        let Captured::Regular(item, _, permit) = sink.try_recv().unwrap() else {
            panic!("private")
        };
        assert!(permit.is_current());
        assert_eq!(
            item.preview_text,
            format!("echo synthetic-browser-copy-{n}")
        );
    }
    assert!(sink.try_recv().is_err());
}

#[test]
fn ten_rapid_browser_copies_deliver_ten_snapshots_in_order() {
    let (tx, rx) = std::sync::mpsc::channel();
    let (events, output) = std::sync::mpsc::channel();
    for sequence in 1..=10 {
        tx.send(Work::Changed {
            sequence,
            generation: 0,
        })
        .unwrap();
    }
    drop(tx);
    Worker {
        announce_paste: true,
        owner: 0,
        events,
        stopping: &AtomicBool::new(false),
        gate: CaptureGate::default(),
    }
    .run(Config::default(), rx, None, |_, _, _, seq, _| {
        Ok((
            seq,
            Capture::Item(Box::new(ClipItem::text(&format!("sample-{seq}")))),
        ))
    });
    for sequence in 1..=10 {
        let Event::Captured {
            sequence: actual,
            item,
            permit,
        } = output.try_recv().unwrap()
        else {
            panic!("missing capture");
        };
        assert_eq!(actual, sequence);
        assert!(permit.is_current());
        assert_eq!(item.preview_text, format!("sample-{sequence}"));
    }
    assert!(output.try_recv().is_err());
}

#[test]
fn latest_paste_rejects_unread_clipboard_then_waits_for_recovered_capture() {
    for initial in [
        Err(crate::Error::Busy),
        Err(crate::Error::Invalid(i18n::privacy_markers())),
        Ok((2, Capture::Empty(Duration::from_secs(10)))),
    ] {
        let (tx, rx) = channel();
        let (events, _output) = channel();
        let (submit, order) = channel();
        let barrier = || {
            let submit = submit.clone();
            Work::AfterCaptures(Box::new(move |result| {
                submit
                    .send(if result.is_ok() { "latest" } else { "refused" })
                    .is_ok()
            }))
        };
        let change = || Work::Changed {
            sequence: 2,
            generation: 0,
        };
        for command in [
            change(),
            barrier(),
            barrier(),
            change(),
            barrier(),
            Work::Stop,
        ] {
            tx.send(command).unwrap();
        }
        let mut first = Some(initial);
        let captured = submit.clone();
        Worker {
            announce_paste: false,
            owner: 0,
            events,
            stopping: &AtomicBool::new(false),
            gate: CaptureGate::default(),
        }
        .run(
            Config::default(),
            rx,
            Some(Box::new(move |_| captured.send("captured").is_ok())),
            |_, _, _, seq, _| {
                if let Some(result) = first.take() {
                    return result;
                }
                Ok((seq, Capture::Item(Box::new(ClipItem::text("new")))))
            },
        );
        assert_eq!(
            order.try_iter().collect::<Vec<_>>(),
            ["refused", "refused", "captured", "latest"]
        );
    }
}

#[test]
fn empty_or_busy_reads_retry_and_accept_a_new_locked_sequence() {
    for (busy, retry_sequence) in [(false, 1), (true, 1), (false, 2)] {
        let window = CaptureWindow::default();
        window.record(0, 1, Some(std::process::id()), || 1);
        let (tx, rx) = std::sync::mpsc::channel();
        let (events, output) = std::sync::mpsc::channel();
        tx.send(Work::Changed {
            sequence: 1,
            generation: 0,
        })
        .unwrap();
        let mut calls = 0;
        Worker {
            announce_paste: true,
            owner: 0,
            events,
            stopping: &AtomicBool::new(false),
            gate: CaptureGate::default(),
        }
        .run(
            Config::default(),
            rx,
            None,
            |_, _, _, sequence, generation| {
                assert_eq!(
                    window.resolve_owner(generation, sequence, None).is_some(),
                    sequence == 1
                );
                calls += 1;
                if calls == 1 {
                    if busy {
                        return Err(crate::Error::Busy);
                    }
                    return Ok((retry_sequence, Capture::Empty(std::time::Duration::ZERO)));
                }
                assert_eq!(sequence, retry_sequence);
                tx.send(Work::Changed {
                    sequence: 2,
                    generation: 0,
                })
                .unwrap();
                tx.send(Work::Stop).unwrap();
                Ok((2, Capture::Item(Box::new(ClipItem::text("sample")))))
            },
        );
        assert_eq!(calls, 2);
        assert!(matches!(
            output.try_recv(),
            Ok(Event::Captured { sequence: 2, .. })
        ));
        assert!(output.try_recv().is_err());
    }
}

#[test]
fn capture_owner_queued_a_reads_blocked_b_before_b_is_dispatched() {
    let window = CaptureWindow::default();
    let (tx, rx) = channel();
    let (events, output) = channel();
    for sequence in [41, 42] {
        let pid = (sequence == 42).then(std::process::id);
        window.record(0, sequence, pid, || sequence);
        tx.send(Work::Changed {
            sequence,
            generation: 0,
        })
        .unwrap();
    }
    tx.send(Work::Stop).unwrap();
    let mut config = Config::default();
    config.policy.blocked_apps = vec![
        std::env::current_exe()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    ];
    Worker {
        announce_paste: false,
        owner: 0,
        events,
        stopping: &AtomicBool::new(false),
        gate: CaptureGate::default(),
    }
    .run(config, rx, None, |policy, _, _, notified, generation| {
        assert_eq!(notified, 41);
        let locked = 42;
        let source = window.resolve_owner(generation, locked, None).unwrap();
        assert!(policy.capture_delay(&source, &[]).is_none());
        Ok((locked, Capture::Ignored("blocked_app")))
    });
    assert!(matches!(
        output.try_recv(),
        Ok(Event::Ignored("blocked_app"))
    ));
    assert!(output.try_recv().is_err());
}

#[test]
fn capture_owner_cannot_cross_a_pause_even_for_the_same_sequence() {
    let window = CaptureWindow::default();
    window.record(0, 7, Some(std::process::id()), || 7);
    let (tx, rx) = channel();
    let (events, _output) = channel();
    let gate = CaptureGate::default();
    tx.send(Work::Changed {
        sequence: 7,
        generation: 0,
    })
    .unwrap();
    let mut calls = 0;
    Worker {
        announce_paste: false,
        owner: 0,
        events,
        stopping: &AtomicBool::new(false),
        gate: gate.clone(),
    }
    .run(
        Config::default(),
        rx,
        None,
        |_, _, _, sequence, generation| {
            let hint = window.resolve_owner(generation, sequence, None);
            calls += 1;
            if calls == 1 {
                assert!(hint.is_some());
                gate.toggle();
                gate.toggle();
                tx.send(Work::Changed {
                    sequence,
                    generation: 2,
                })
                .unwrap();
                tx.send(Work::Stop).unwrap();
                return Err(crate::Error::Busy);
            }
            assert!(hint.is_none());
            Ok((sequence, Capture::Ignored("unknown_source")))
        },
    );
    assert_eq!(calls, 2);
}

#[test]
fn skipped_credentials_emit_only_a_static_reason() {
    for (config, text, reason) in [
        (Config::default(), "PGPASSWORD=synthetic", "sensitive"),
        (
            Config::parse("[privacy]\nnotify_skips=true\nkeywords=['internal']").unwrap(),
            "internal synthetic",
            "keywords",
        ),
    ] {
        let (tx, rx) = std::sync::mpsc::channel();
        let (events, output) = std::sync::mpsc::channel();
        tx.send(Work::Changed {
            sequence: 1,
            generation: 0,
        })
        .unwrap();
        drop(tx);
        Worker {
            announce_paste: false,
            owner: 0,
            events,
            stopping: &AtomicBool::new(false),
            gate: CaptureGate::default(),
        }
        .run(
            config,
            rx,
            Some(Box::new(|_| panic!("secret reached sink"))),
            |_, _, _, seq, _| Ok((seq, Capture::Item(Box::new(ClipItem::text(text))))),
        );
        assert!(matches!(output.try_recv(), Ok(Event::Ignored(actual)) if actual == reason));
        assert!(output.try_recv().is_err());
    }
}

#[test]
fn private_copy_publishes_all_exclusions_before_any_text() {
    let item = private_copy("synthetic");
    let names: Vec<_> = item.formats.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "ExcludeClipboardContentFromMonitorProcessing",
            "CanIncludeInClipboardHistory",
            "CanUploadToCloudClipboard",
            "CF_UNICODETEXT",
        ]
    );
    for marker in &item.formats[..3] {
        assert_eq!(marker.data, 0u32.to_le_bytes());
    }
}

#[test]
fn default_plain_keeps_images_files_and_full_text_bytes() {
    let mut item = ClipItem::text(&"中".repeat(2048));
    item.formats.push(ClipFormat {
        name: "HTML Format".into(),
        data: vec![7],
        win_format_id: None,
        priority: 0,
    });
    for kind in [FormatKind::Html, FormatKind::Rtf, FormatKind::Text] {
        item.primary_kind = kind;
        assert_eq!(paste_formats(&item, PasteMode::PlainText, false).len(), 1);
        assert_eq!(
            paste_formats(&item, PasteMode::PlainText, false)[0]
                .data
                .len(),
            4098
        );
        assert_eq!(paste_formats(&item, PasteMode::Original, false).len(), 2);
        assert_eq!(paste_formats(&item, PasteMode::Original, true).len(), 1);
        assert_eq!(paste_formats(&item, PasteMode::CopyOnly, true).len(), 2);
        assert!(paste_formats(&item, PasteMode::AllFormats, true) == item.formats);
    }
    for kind in [FormatKind::Files, FormatKind::Image, FormatKind::Custom] {
        item.primary_kind = kind;
        assert_eq!(paste_formats(&item, PasteMode::PlainText, false).len(), 2);
    }
    item.formats.remove(0);
    item.primary_kind = FormatKind::Html;
    assert_eq!(
        paste_formats(&item, PasteMode::PlainText, false)[0].name,
        "HTML Format"
    );
}

#[test]
fn hide_follows_write_and_precedes_input_one_use_per_write() -> Result<()> {
    for copy_only in [false, true] {
        let order = RefCell::new(Vec::new());
        let event = paste_event::<Windows>(
            Box::new(ClipItem::text("synthetic")),
            copy_only,
            |_| {
                order.borrow_mut().push("write");
                Ok(27)
            },
            || {
                order.borrow_mut().push("hide");
                Ok(())
            },
            |sequence| {
                assert_eq!(sequence, 27);
                order.borrow_mut().push("send");
                Ok(PasteOutcome::Elevated)
            },
        )?;
        let Event::Pasted { item, outcome, .. } = event else {
            panic!()
        };
        assert_eq!(item.paste_count, 1);
        assert!(item.last_used_at_ms >= item.created_at_ms);
        if copy_only {
            assert_eq!(outcome, PasteOutcome::Copied);
            assert_eq!(*order.borrow(), ["write", "hide"]);
        } else {
            assert_eq!(outcome, PasteOutcome::Elevated);
            assert!(outcome.notice().is_some());
            assert_eq!(*order.borrow(), ["write", "hide", "send"]);
        }
    }
    assert!(
        paste_event::<Windows>(
            Box::default(),
            false,
            |_| Err(crate::Error::Busy),
            || panic!(),
            |_| panic!()
        )
        .is_err()
    );
    Ok(())
}
