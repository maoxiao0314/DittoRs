use clip_store::vault::ipc::Stream;
use std::{
    io::{self, Read, Write},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
};
use zeroize::Zeroizing;

const MAX_FRAME: usize = 128 * 1024 * 1024;
const CHUNK: usize = 4096;
pub(super) const CAPACITY: usize = 16;
type Frame = Zeroizing<Vec<u8>>;

pub(crate) struct Streams {
    pub reader: Stream,
    pub writer: Stream,
}

pub(crate) struct Link {
    pub rx: Receiver<Frame>,
    pub tx: SyncSender<Frame>,
}

impl Link {
    pub(super) fn open_sink(
        mut reader: Stream,
        mut writer: Stream,
        mut on_frame: impl FnMut(Frame) -> bool + Send + 'static,
        on_close: impl FnOnce() + Send + 'static,
    ) -> io::Result<SyncSender<Frame>> {
        let (tx, outgoing) = mpsc::sync_channel::<Frame>(CAPACITY);
        thread::Builder::new()
            .name("ui-ipc-write".into())
            .spawn(move || {
                for frame in outgoing {
                    if send(&mut writer, &frame).is_err() {
                        break;
                    }
                }
            })?;
        thread::Builder::new()
            .name("ui-ipc-read".into())
            .spawn(move || {
                while let Ok(frame) = receive(&mut reader) {
                    if !on_frame(frame) {
                        return;
                    }
                }
                on_close();
            })?;
        Ok(tx)
    }

    pub(super) fn open(reader: Stream, writer: Stream, worker: bool) -> io::Result<Self> {
        let (incoming, rx) = mpsc::sync_channel(CAPACITY);
        let tx = Self::open_sink(
            reader,
            writer,
            move |frame| incoming.send(frame).is_ok(),
            move || {
                if worker {
                    // The owner keeps its sender alive through orderly UI shutdown.
                    // EOF (including a truncated frame) revokes this entire UI session.
                    std::process::exit(1);
                }
            },
        )?;
        Ok(Self { rx, tx })
    }
}

fn receive(reader: &mut impl Read) -> io::Result<Frame> {
    let mut header = [0; 4];
    reader.read_exact(&mut header)?;
    let size = u32::from_le_bytes(header) as usize;
    if !(1..=MAX_FRAME).contains(&size) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // Reserve address space once. Touch only the chunk being read and never
    // move a partially filled secret into an unprotected allocation.
    let mut data = Frame::default();
    data.try_reserve_exact(size).map_err(io::Error::other)?;
    while data.len() < size {
        let start = data.len();
        data.resize((start + CHUNK).min(size), 0);
        reader.read_exact(&mut data[start..])?;
    }
    Ok(data)
}

fn send(writer: &mut impl Write, frame: &[u8]) -> io::Result<()> {
    if !(1..=MAX_FRAME).contains(&frame.len()) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    writer.write_all(&(frame.len() as u32).to_le_bytes())?;
    for chunk in frame.chunks(CHUNK) {
        writer.write_all(chunk)?;
    }
    Ok(())
}

// The owner can briefly wait for a congested pipe. GUI callbacks never wait.
pub(super) fn deliver(
    tx: &SyncSender<Frame>,
    mut frame: Frame,
) -> Result<(), mpsc::TrySendError<Frame>> {
    let start = std::time::Instant::now();
    loop {
        match tx.try_send(frame) {
            Err(mpsc::TrySendError::Full(f))
                if start.elapsed() < std::time::Duration::from_millis(200) =>
            {
                frame = f;
                thread::sleep(std::time::Duration::from_millis(1));
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn slow_consumer_preserves_all_frames_beyond_queue_capacity()
    -> Result<(), Box<dyn std::error::Error>> {
        let (left_in, right_out) = Stream::pair()?;
        let (right_in, left_out) = Stream::pair()?;
        let left = Link::open(left_in, left_out, false)?;
        let right = Link::open(right_in, right_out, false)?;
        for id in 0..(CAPACITY + 2) {
            left.tx.send(Frame::new(vec![id as u8]))?;
        }
        thread::sleep(std::time::Duration::from_millis(250));
        for id in 0..(CAPACITY + 2) {
            assert_eq!(
                right
                    .rx
                    .recv_timeout(std::time::Duration::from_secs(2))?
                    .as_slice(),
                [id as u8]
            );
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn simultaneous_large_frames_and_disconnects() -> Result<(), Box<dyn std::error::Error>> {
        let (left_in, right_out) = Stream::pair()?;
        let (right_in, left_out) = Stream::pair()?;
        let left = Link::open(left_in, left_out, false)?;
        let right = Link::open(right_in, right_out, false)?;
        let wait = std::time::Duration::from_secs(5);
        let a = vec![b'a'; 512 * 1024];
        let b = vec![b'b'; 513 * 1024];
        left.tx.send(Frame::new(a.clone()))?;
        right.tx.send(Frame::new(b.clone()))?;
        assert_eq!(left.rx.recv_timeout(wait)?.as_slice(), b);
        assert_eq!(right.rx.recv_timeout(wait)?.as_slice(), a);
        drop(right);
        assert_eq!(
            left.rx.recv_timeout(wait),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        Ok(())
    }

    #[test]
    fn transport_keeps_order_across_temporary_backpressure()
    -> Result<(), Box<dyn std::error::Error>> {
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(Frame::new(vec![1]))?;
        let drain = thread::spawn(move || {
            thread::sleep(std::time::Duration::from_millis(5));
            assert_eq!(rx.recv().unwrap().as_slice(), [1]);
            assert_eq!(rx.recv().unwrap().as_slice(), [2]);
        });
        deliver(&tx, Frame::new(vec![2]))?;
        drain.join().unwrap();
        assert!(matches!(
            deliver(&tx, Frame::new(vec![3])),
            Err(mpsc::TrySendError::Disconnected(_))
        ));
        Ok(())
    }

    #[test]
    fn frame_reader_preserves_boundaries_and_rejects_partial_or_invalid_frames() -> io::Result<()> {
        let first = vec![0x27; CHUNK * 2 + 5];
        let mut bytes = Vec::new();
        send(&mut bytes, &first)?;
        assert!(receive(&mut &bytes[..bytes.len() - 1]).is_err());
        send(&mut bytes, &[1])?;
        let mut input = &bytes[..];
        assert_eq!(receive(&mut input)?.as_slice(), &first);
        assert_eq!(receive(&mut input)?.as_slice(), &[1]);
        assert!(input.is_empty());
        for size in [0, MAX_FRAME as u32 + 1, u32::MAX] {
            assert_eq!(
                receive(&mut &size.to_le_bytes()[..]).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        Ok(())
    }
}
