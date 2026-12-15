//! Mix recording: the master output, as the audience hears it, to a WAV file.
//!
//! The audio thread fills preallocated buffers (`RecTap::push`, no allocation, no I/O) and
//! hands them to a writer thread, which writes them out and hands them back.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

use anyhow::Result;
use crossbeam_channel::{bounded, Receiver, Sender};

/// Buffers in the pool × frames each: ~20 s of slack at 48 kHz before anything is dropped.
const POOL: usize = 256;
const FRAMES: usize = 4096;

/// The audio thread's end.
pub struct RecTap {
    free: Receiver<Vec<f32>>,
    full: Sender<Vec<f32>>,
    cur: Option<Vec<f32>>,
    /// Frames lost because the disk fell behind (should stay 0).
    pub dropped: u64,
}

impl RecTap {
    #[inline]
    pub fn push(&mut self, l: f32, r: f32) {
        if self.cur.is_none() {
            self.cur = self.free.try_recv().ok();
            if self.cur.is_none() {
                self.dropped += 1;
                return;
            }
        }
        let c = self.cur.as_mut().unwrap();
        c.push(l);
        c.push(r);
        if c.len() + 2 > c.capacity() {
            let b = self.cur.take().unwrap();
            let _ = self.full.try_send(b);
        }
    }

    /// Send what's buffered (before stopping).
    pub fn flush(&mut self) {
        if let Some(b) = self.cur.take() {
            let _ = self.full.try_send(b);
        }
    }
}

/// A tap for the engine, and the other end: filled buffers, and where to hand them back (empty).
pub fn pool() -> (RecTap, Receiver<Vec<f32>>, Sender<Vec<f32>>) {
    let (free_tx, free) = bounded::<Vec<f32>>(POOL);
    let (full, full_rx) = bounded::<Vec<f32>>(POOL);
    for _ in 0..POOL {
        free_tx.send(Vec::with_capacity(FRAMES * 2)).unwrap();
    }
    (RecTap { free, full, cur: None, dropped: 0 }, full_rx, free_tx)
}

/// The app's end: the writer thread.
pub struct Recording {
    pub path: PathBuf,
    pub started: std::time::Instant,
    thread: Option<JoinHandle<Result<u64>>>,
}

impl Recording {
    /// Opens the file and starts the writer; give the tap to the engine.
    pub fn start(path: &Path, sr: u32) -> Result<(Recording, RecTap)> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let mut f = BufWriter::with_capacity(1 << 20, File::create(path)?);
        write_header(&mut f, sr, 0)?;
        let (tap, full_rx, free_tx) = pool();
        let thread = std::thread::Builder::new().name("recorder".into()).spawn(move || -> Result<u64> {
            let mut frames = 0u64;
            let mut hdr_at = 0u64;
            // ends when the engine drops its tap (and everything sent has been written)
            for mut b in full_rx.iter() {
                let mut bytes = Vec::with_capacity(b.len() * 4);
                for x in &b {
                    bytes.extend_from_slice(&x.to_le_bytes());
                }
                f.write_all(&bytes)?;
                frames += (b.len() / 2) as u64;
                b.clear();
                // keep the header current every few seconds: a crash still leaves a playable file
                if frames - hdr_at >= sr as u64 * 5 {
                    hdr_at = frames;
                    f.seek(SeekFrom::Start(0))?;
                    write_header(&mut f, sr, frames)?;
                    f.seek(SeekFrom::End(0))?;
                }
                let _ = free_tx.try_send(b);
            }
            f.flush()?;
            let mut f = f.into_inner().map_err(|e| anyhow::anyhow!("{e}"))?;
            f.seek(SeekFrom::Start(0))?;
            let mut w = BufWriter::new(&mut f);
            write_header(&mut w, sr, frames)?;
            w.flush()?;
            Ok(frames)
        })?;
        Ok((
            Recording { path: path.to_path_buf(), started: std::time::Instant::now(), thread: Some(thread) },
            tap,
        ))
    }

    /// Wait for the writer to finish (call after the engine has let go of the tap).
    pub fn finish(mut self) -> Result<u64> {
        match self.thread.take() {
            Some(t) => t.join().map_err(|_| anyhow::anyhow!("recorder thread panicked"))?,
            None => Ok(0),
        }
    }
}

/// 32-bit float stereo WAV header (WAVE_FORMAT_IEEE_FLOAT).
fn write_header<W: Write>(w: &mut W, sr: u32, frames: u64) -> Result<()> {
    let data = (frames * 8).min(u32::MAX as u64 - 64) as u32;
    w.write_all(b"RIFF")?;
    w.write_all(&(data + 36 + 14).to_le_bytes())?;
    w.write_all(b"WAVE")?;
    w.write_all(b"fmt ")?;
    w.write_all(&18u32.to_le_bytes())?;
    w.write_all(&3u16.to_le_bytes())?; // float
    w.write_all(&2u16.to_le_bytes())?;
    w.write_all(&sr.to_le_bytes())?;
    w.write_all(&(sr * 8).to_le_bytes())?;
    w.write_all(&8u16.to_le_bytes())?;
    w.write_all(&32u16.to_le_bytes())?;
    w.write_all(&0u16.to_le_bytes())?; // cbSize
    w.write_all(b"fact")?;
    w.write_all(&4u32.to_le_bytes())?;
    w.write_all(&(frames.min(u32::MAX as u64) as u32).to_le_bytes())?;
    w.write_all(b"data")?;
    w.write_all(&data.to_le_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_a_playable_wav() {
        let dir = std::env::temp_dir().join(format!("djp-rec-{}", std::process::id()));
        let p = dir.join("t.wav");
        let (rec, mut tap) = Recording::start(&p, 48000).unwrap();
        for i in 0..100_000 {
            let x = (i as f32 * 0.01).sin() * 0.5;
            tap.push(x, -x);
        }
        tap.flush();
        drop(tap);
        let frames = rec.finish().unwrap();
        assert_eq!(frames, 100_000);
        let b = std::fs::read(&p).unwrap();
        assert_eq!(&b[0..4], b"RIFF");
        assert_eq!(b.len(), 58 + 100_000 * 8);
        let data_len = u32::from_le_bytes(b[54..58].try_into().unwrap());
        assert_eq!(data_len, 800_000);
        let s1 = f32::from_le_bytes(b[58 + 8..58 + 12].try_into().unwrap());
        assert!((s1 - 0.01f32.sin() * 0.5).abs() < 1e-6);
        let _ = std::fs::remove_dir_all(dir);
    }
}
