//! Exercise the shipping subprocess entry point, with no desktop session or real history.
#[path = "../src/broker_transport/parent.rs"]
mod parent;

#[cfg(target_os = "linux")]
use clip_linux as native;
#[cfg(target_os = "macos")]
use clip_macos as native;
use clip_store::vault::{
    Vault,
    ipc::{Header, Op, Stream},
};
#[cfg(windows)]
use clip_win32 as native;
use std::{
    io::{self, Write},
    path::Path,
    process::Child,
    thread,
    time::{Duration, Instant},
};

const PASSWORD: &[u8] = b"synthetic-broker-test";
type Result = std::result::Result<(), Box<dyn std::error::Error>>;

fn start(dir: &Path, op: Op, ttl: u64, password: &[u8]) -> io::Result<(Child, Stream, u8)> {
    // Keep the UNC share when Cargo cross-compiles on WSL and the host runs the test.
    let binary = std::env::current_exe()?.join(env!("CARGO_BIN_EXE_dittors"));
    let (child, mut stream) = parent::spawn(&binary, dir)?;
    let mut request = Header::request(op);
    request.timeout_ms = ttl;
    request.send(&mut stream, password)?;
    let (reply, body) = Header::receive(&mut stream)?;
    assert_eq!(reply.op, op);
    assert!(matches!(body.as_slice(), [] | [1]));
    if reply.status == 0 {
        assert!(reply.timeout_ms > 0 && reply.timeout_ms <= ttl);
        eprintln!("vault page protection degraded={}", !body.is_empty());
    }
    Ok((child, stream, reply.status))
}

fn exited(mut child: Child) -> io::Result<()> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) {
        if let Some(status) = child.try_wait()? {
            assert!(status.success(), "broker exit status {status}");
            return Ok(());
        }
        thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    Err(io::ErrorKind::TimedOut.into())
}

#[test]
fn process_disconnect_timeout_revoke_and_wrong_password() -> Result {
    let dir = tempfile::tempdir()?;
    let (child, stream, status) = start(dir.path(), Op::Create, 60_000, PASSWORD)?;
    assert_eq!(status, 0);
    drop(stream);
    exited(child)?;
    let mut locked = Vault::open(dir.path())?;
    let payload = "Synthetic 🗝 中文\n".repeat(1200);
    let id = locked.seal(payload.as_bytes())?;
    assert!(locked.with_entry(id, |_| ()).is_err());
    let (child, _, status) = start(dir.path(), Op::Unlock, 60_000, b"wrong")?;
    assert_eq!(status, 2);
    exited(child)?;
    let (child, mut stream, status) = start(dir.path(), Op::Unlock, 60_000, PASSWORD)?;
    assert_eq!(status, 0);
    let mut read = Header::request(Op::Read);
    read.id = id;
    read.send(&mut stream, &[])?;
    let (reply, body) = Header::receive(&mut stream)?;
    assert_eq!(reply.status, 0);
    assert_eq!(&body[..], payload.as_bytes());
    Header::request(Op::Revoke).send(&mut stream, &[])?;
    assert_eq!(Header::receive(&mut stream)?.0.status, 0);
    exited(child)?;
    assert!(Header::receive(&mut stream).is_err());
    let (child, mut stream, status) = start(dir.path(), Op::Unlock, 60_000, PASSWORD)?;
    assert_eq!(status, 0);
    let mut touch = Header::request(Op::Touch);
    touch.timeout_ms = 350;
    touch.send(&mut stream, &[])?;
    assert_eq!(Header::receive(&mut stream)?.0.status, 0);
    // An unfinished message cannot extend the key lifetime.
    stream.write_all(b"DTV2")?;
    exited(child)?;
    assert!(Header::receive(&mut stream).is_err());
    Ok(())
}

#[test]
fn broker_rejects_rollback_even_after_reopening_the_vault() -> Result {
    let dir = tempfile::tempdir()?;
    let (child, stream, status) = start(dir.path(), Op::Create, 60_000, PASSWORD)?;
    assert_eq!(status, 0);
    drop(stream);
    exited(child)?;
    let id = Vault::open(dir.path())?.seal_expiring(b"synthetic expired text", 1)?;
    rusqlite::Connection::open(dir.path().join("vault.db"))?
        .execute("UPDATE entries SET expires_at_ms=0 WHERE id=?", [id])?;
    let (child, mut stream, status) = start(dir.path(), Op::Unlock, 60_000, PASSWORD)?;
    assert_eq!(status, 0);
    let mut read = Header::request(Op::Read);
    read.id = id;
    read.send(&mut stream, &[])?;
    let (reply, body) = Header::receive(&mut stream)?;
    assert_eq!(reply.status, 2);
    assert!(body.is_empty());
    exited(child)?;
    Ok(())
}

#[test]
fn isolated_worker_revokes_an_outstanding_copy_before_reporting_lock() -> Result {
    use clip_core::privacy::{Secret, SensitivePolicy};
    use clip_store::vault::worker::{self, Command, Update};
    use std::sync::mpsc;
    use zeroize::Zeroizing;

    fn launch(dir: &Path) -> io::Result<(Child, Stream)> {
        parent::spawn(
            &std::env::current_exe()?.join(env!("CARGO_BIN_EXE_dittors")),
            dir,
        )
    }

    let dir = tempfile::tempdir()?;
    let (tx, rx) = mpsc::channel();
    let ttl = Duration::from_secs(30);
    let (commands, worker) = worker::start_supervised(
        dir.path(),
        move |m| {
            let _ = tx.send(m);
        },
        ttl,
        ttl,
        launch,
    )?;
    let state = || loop {
        match rx.recv_timeout(ttl).unwrap() {
            Update::State(state) => break state,
            Update::Error(message) => eprintln!("worker: {message}"),
            Update::Copy(..) => panic!("unexpected copy"),
        }
    };
    let generation = state().permit.generation;
    commands.send(Command::Unlock(
        generation,
        Zeroizing::new("synthetic".into()),
    ))?;
    let unlocked = state();
    assert!(unlocked.unlocked);
    commands.send(Command::Capture(Secret::new(
        "temporary test text".into(),
        SensitivePolicy::Vault,
    )))?;
    let id = state().ids[0];
    commands.send(Command::Touch)?;
    assert!(state().unlocked);
    commands.send(Command::Reveal(generation, id))?;
    let (revealed, text) = state().revealed.unwrap();
    assert_eq!(revealed, id);
    assert_eq!(*text, "temporary test text");
    commands.send(Command::Copy(generation, id))?;
    let Update::Copy(permit, text) = rx.recv_timeout(ttl)? else {
        panic!("missing copy")
    };
    assert_eq!(*text, "temporary test text");
    assert!(state().unlocked && permit.valid());
    commands.send(Command::Lock)?;
    let locked = state();
    assert!(!locked.unlocked && !permit.valid() && !unlocked.permit.valid());
    assert!(locked.permit.generation > generation);
    // Shutting down an unlocked owner must also reap the broker, without
    // relying on an explicit lock or on its idle timeout.
    commands.send(Command::Unlock(
        locked.permit.generation,
        Zeroizing::new("synthetic".into()),
    ))?;
    let last = state();
    assert!(last.unlocked && last.permit.valid());
    drop(commands);
    worker
        .join()
        .map_err(|_| io::Error::other("vault worker failed"))?;
    assert!(!last.permit.valid());
    Ok(())
}
