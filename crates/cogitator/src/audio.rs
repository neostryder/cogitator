//! Decodes an uploaded audio file (wav, mp3, flac, ogg, m4a and more) to mono 16 kHz float samples.

use audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};
use std::io::Cursor;
use symphonia::core::audio::sample::Sample;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

pub const TARGET_RATE: u32 = 16_000;

/// Splits samples into pieces of at most `max_secs`, cutting each piece at the quietest tenth of a second in its
/// last 15 seconds so a cut rarely lands inside a word. Long recordings go through a model piece by piece
/// because the cost of one pass grows much faster than the length of the audio.
pub fn split_quiet(pcm: &[f32], max_secs: u32) -> Vec<std::ops::Range<usize>> {
    let max = (max_secs.max(30) * TARGET_RATE) as usize;
    let window = (TARGET_RATE / 10) as usize;
    let search = (15 * TARGET_RATE) as usize;
    let mut out = Vec::new();
    let mut start = 0;
    while pcm.len() - start > max {
        let hard = start + max;
        let from = hard - search.min(max / 2);
        let mut best = (f32::MAX, hard);
        let mut at = from;
        while at + window <= hard {
            let energy: f32 = pcm[at..at + window].iter().map(|s| s * s).sum();
            if energy < best.0 {
                best = (energy, at + window / 2);
            }
            at += window;
        }
        out.push(start..best.1);
        start = best.1;
    }
    out.push(start..pcm.len());
    out
}

/// `extension` is only a hint for the format probe (for example the upload's file extension).
pub fn decode_16k_mono(bytes: Vec<u8>, extension: Option<&str>) -> Result<Vec<f32>, String> {
    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = extension {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| format!("this audio format is not supported: {e}"))?;
    let track = format.default_track(TrackType::Audio).ok_or("the file has no audio track")?;
    let track_id = track.id;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or("the audio track has no codec parameters")?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|e| format!("this audio codec is not supported: {e}"))?;

    let mut mono: Vec<f32> = Vec::new();
    let mut rate = 0u32;
    let mut scratch: Vec<f32> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(Error::IoError(_)) => break,
            Err(e) => return Err(format!("reading the audio failed: {e}")),
        };
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(buf) => {
                rate = buf.spec().rate();
                let channels = buf.spec().channels().count().max(1);
                scratch.resize(buf.samples_interleaved(), f32::MID);
                buf.copy_to_slice_interleaved(&mut scratch);
                for frame in scratch.chunks_exact(channels) {
                    mono.push(frame.iter().sum::<f32>() / channels as f32);
                }
            }
            Err(Error::DecodeError(_)) | Err(Error::IoError(_)) => continue,
            Err(e) => return Err(format!("decoding the audio failed: {e}")),
        }
    }
    if mono.is_empty() || rate == 0 {
        return Err("the audio has no samples".into());
    }
    if rate == TARGET_RATE {
        return Ok(mono);
    }
    let mut resampler = Fft::<f32>::new(rate as usize, TARGET_RATE as usize, 1024, 1, FixedSync::Both)
        .map_err(|e| format!("resampler: {e}"))?;
    let input = InterleavedSlice::new(&mono, 1, mono.len()).map_err(|e| format!("resampler input: {e}"))?;
    let out = resampler.process_all(&input, mono.len(), None).map_err(|e| format!("resampling failed: {e}"))?;
    Ok(out.take_data())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 16-bit PCM WAV with the same tone on every channel.
    fn wav(rate: u32, channels: u16, seconds: f32) -> Vec<u8> {
        let frames = (rate as f32 * seconds) as u32;
        let mut data = Vec::new();
        for i in 0..frames {
            let s = ((i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 12000.0) as i16;
            for _ in 0..channels {
                data.extend_from_slice(&s.to_le_bytes());
            }
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
        out.extend_from_slice(&(channels * 2).to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&data);
        out
    }

    #[test]
    fn resamples_stereo_48k_to_mono_16k() {
        let pcm = decode_16k_mono(wav(48_000, 2, 2.0), Some("wav")).unwrap();
        assert!((pcm.len() as i64 - 32_000).abs() < 64, "got {} samples", pcm.len());
        let peak = pcm.iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(peak > 0.3 && peak < 0.5, "the tone survives resampling, peak {peak}");
    }

    #[test]
    fn long_audio_is_cut_in_the_quietest_spot_near_the_limit() {
        let rate = TARGET_RATE as usize;
        // 100 s of a loud tone with one silent gap at 50.0 s to 50.2 s; the limit is 60 s, so the cut must land in the gap.
        let mut pcm: Vec<f32> = (0..100 * rate).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        for s in &mut pcm[50 * rate..50 * rate + rate / 5] {
            *s = 0.0;
        }
        let parts = split_quiet(&pcm, 60);
        assert_eq!(parts.len(), 2);
        assert!(parts[0].end >= 50 * rate && parts[0].end <= 50 * rate + rate / 5, "cut at {}", parts[0].end);
        assert_eq!(parts[0].end, parts[1].start);
        assert_eq!(parts[1].end, pcm.len());
        assert_eq!(split_quiet(&pcm[..30 * rate], 60).len(), 1);
    }

    #[test]
    fn keeps_16k_audio_as_is() {
        let pcm = decode_16k_mono(wav(16_000, 1, 1.0), None).unwrap();
        assert_eq!(pcm.len(), 16_000);
    }

    #[test]
    fn refuses_bytes_that_are_not_audio() {
        assert!(decode_16k_mono(b"this is not audio at all".to_vec(), Some("wav")).is_err());
    }
}
