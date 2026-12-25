//! Decode any supported audio file into interleaved stereo f32.

use std::path::Path;

use anyhow::{anyhow, Result};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub const AUDIO_EXTENSIONS: &[&str] = &["mp3", "flac", "wav", "aif", "aiff", "m4a", "aac", "ogg", "alac", "mp4", "m4v"];

pub struct Decoded {
    /// Interleaved stereo samples (L, R, L, R, ...).
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

impl Decoded {
    pub fn frames(&self) -> usize {
        self.samples.len() / 2
    }
    pub fn duration(&self) -> f64 {
        self.frames() as f64 / self.sample_rate as f64
    }
}

/// Decode a library track: a local file, or an Audius / YouTube stream (fetched into memory for this session).
pub fn load(path: &str) -> Result<Decoded> {
    if path.starts_with(crate::stems::SCHEME) {
        return crate::stems::load(path);
    }
    if let Some(id) = path.strip_prefix(crate::audius::SCHEME) {
        let bytes = crate::audius::fetch_audio(id)?;
        let mut hint = Hint::new();
        hint.with_extension("mp3");
        let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(SharedBytes(bytes))), Default::default());
        return decode_stream(mss, hint);
    }
    if let Some(id) = path.strip_prefix(crate::youtube::SCHEME) {
        let bytes = crate::youtube::fetch_audio(id)?;
        let mut hint = Hint::new();
        hint.with_extension("mp3");
        let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(SharedBytes(bytes))), Default::default());
        return decode_stream(mss, hint);
    }
    decode_file(Path::new(path))
}

struct SharedBytes(std::sync::Arc<Vec<u8>>);
impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

pub fn decode_file(path: &Path) -> Result<Decoded> {
    let file = std::fs::File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    decode_stream(mss, hint)
}

fn decode_stream(mss: MediaSourceStream, hint: Hint) -> Result<Decoded> {
    let probed = symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions { enable_gapless: true, ..Default::default() },
        &MetadataOptions::default(),
    )?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| anyhow!("no audio track"))?;
    let track_id = track.id;
    let mut sample_rate = track.codec_params.sample_rate.unwrap_or(44100);
    let mut decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default())?;

    let mut out: Vec<f32> = Vec::new();
    if let Some(n) = track.codec_params.n_frames {
        out.reserve(n as usize * 2);
    }
    let mut sbuf: Option<SampleBuffer<f32>> = None;
    let mut sbuf_frames = 0usize;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(Error::ResetRequired) => break,
            Err(e) => return Err(e.into()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                sample_rate = spec.rate;
                let ch = spec.channels.count().max(1);
                let cap = decoded.capacity();
                if sbuf.is_none() || sbuf_frames < cap {
                    sbuf = Some(SampleBuffer::new(cap as u64, spec));
                    sbuf_frames = cap;
                }
                let b = sbuf.as_mut().unwrap();
                b.copy_interleaved_ref(decoded);
                let s = b.samples();
                if ch == 1 {
                    for &x in s {
                        out.push(x);
                        out.push(x);
                    }
                } else {
                    for f in s.chunks_exact(ch) {
                        out.push(f[0]);
                        out.push(f[1]);
                    }
                }
            }
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    if out.is_empty() {
        return Err(anyhow!("decoded no audio"));
    }
    Ok(Decoded { samples: out, sample_rate })
}
