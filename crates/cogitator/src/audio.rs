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
    Ok(mix_mono(decode_16k_channels(bytes, extension)?))
}

/// The average of the channels.
pub fn mix_mono(channels: Vec<Vec<f32>>) -> Vec<f32> {
    if channels.len() == 1 {
        return channels.into_iter().next().unwrap_or_default();
    }
    let n = channels.len() as f32;
    let len = channels.iter().map(Vec::len).min().unwrap_or(0);
    (0..len).map(|i| channels.iter().map(|c| c[i]).sum::<f32>() / n).collect()
}

/// Every channel of the file as its own 16 kHz float stream, all the same length.
pub fn decode_16k_channels(bytes: Vec<u8>, extension: Option<&str>) -> Result<Vec<Vec<f32>>, String> {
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

    let mut streams: Vec<Vec<f32>> = Vec::new();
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
                if streams.is_empty() {
                    streams = vec![Vec::new(); channels];
                }
                scratch.resize(buf.samples_interleaved(), f32::MID);
                buf.copy_to_slice_interleaved(&mut scratch);
                for frame in scratch.chunks_exact(channels) {
                    for (stream, sample) in streams.iter_mut().zip(frame) {
                        stream.push(*sample);
                    }
                }
            }
            Err(Error::DecodeError(_)) | Err(Error::IoError(_)) => continue,
            Err(e) => return Err(format!("decoding the audio failed: {e}")),
        }
    }
    if streams.iter().all(Vec::is_empty) || rate == 0 {
        return Err("the audio has no samples".into());
    }
    if rate == TARGET_RATE {
        return Ok(streams);
    }
    streams
        .into_iter()
        .map(|mono| {
            let mut resampler = Fft::<f32>::new(rate as usize, TARGET_RATE as usize, 1024, 1, FixedSync::Both)
                .map_err(|e| format!("resampler: {e}"))?;
            let input = InterleavedSlice::new(&mono, 1, mono.len()).map_err(|e| format!("resampler input: {e}"))?;
            let out = resampler.process_all(&input, mono.len(), None).map_err(|e| format!("resampling failed: {e}"))?;
            Ok(out.take_data())
        })
        .collect()
}

/// A stretch of one channel in which that channel alone is speaking. `pcm` has every frame the channel did not
/// dominate zeroed, so the other speaker's leakage into this channel is not transcribed.
pub struct Region {
    pub channel: usize,
    pub start: usize,
    pub pcm: Vec<f32>,
}

const FRAME: usize = TARGET_RATE as usize / 50; // 20 ms
const BRIDGE_FRAMES: usize = 30; // gaps shorter than 0.6 s inside one speaker's turn stay in it
const MIN_FRAMES: usize = 5; // a burst shorter than 0.1 s is noise, not speech
const PAD_FRAMES: usize = 5;

/// Attributes each 20 ms of a multi-channel recording to the channel that dominates it (at least twice the
/// amplitude of every other channel, and above that channel's own noise floor), then joins the frames into
/// turns. The time of each turn is known exactly from its sample offset, whatever the speech model reports.
pub fn dominant_regions(channels: &[Vec<f32>]) -> Vec<Region> {
    let len = channels.iter().map(Vec::len).min().unwrap_or(0);
    let frames = len / FRAME;
    if channels.len() < 2 || frames == 0 {
        return Vec::new();
    }
    let rms: Vec<Vec<f32>> = channels
        .iter()
        .map(|c| (0..frames).map(|f| (c[f * FRAME..(f + 1) * FRAME].iter().map(|x| x * x).sum::<f32>() / FRAME as f32).sqrt()).collect())
        .collect();
    let floor: Vec<f32> = rms
        .iter()
        .map(|r| {
            let mut sorted = r.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            (0.04 * sorted[(sorted.len() * 95 / 100).min(sorted.len() - 1)]).max(0.002)
        })
        .collect();
    let mut owner: Vec<Option<usize>> = vec![None; frames];
    for (f, slot) in owner.iter_mut().enumerate() {
        let (best, loudest) = (0..channels.len()).map(|c| (c, rms[c][f])).fold((0, 0.0f32), |a, b| if b.1 > a.1 { b } else { a });
        let runner_up = (0..channels.len()).filter(|c| *c != best).map(|c| rms[c][f]).fold(0.0f32, f32::max);
        if loudest > floor[best] && loudest >= 2.0 * runner_up {
            *slot = Some(best);
        }
    }
    let mut out = Vec::new();
    for (c, channel) in channels.iter().enumerate() {
        let active: Vec<bool> = owner.iter().map(|o| *o == Some(c)).collect();
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut f = 0;
        while f < frames {
            if !active[f] {
                f += 1;
                continue;
            }
            let from = f;
            let mut last = f;
            while f < frames && f <= last + BRIDGE_FRAMES {
                if active[f] {
                    last = f;
                }
                f += 1;
            }
            runs.push((from, last + 1));
        }
        for (from, to) in runs.into_iter().filter(|(a, b)| b - a >= MIN_FRAMES) {
            let (from, to) = (from.saturating_sub(PAD_FRAMES), (to + PAD_FRAMES).min(frames));
            let mut pcm = channel[from * FRAME..to * FRAME].to_vec();
            for f in from..to {
                if owner[f] != Some(c) {
                    pcm[(f - from) * FRAME..(f - from + 1) * FRAME].fill(0.0);
                }
            }
            out.push(Region { channel: c, start: from * FRAME, pcm });
        }
    }
    out.sort_by_key(|r| r.start);
    out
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
    fn each_channel_keeps_its_own_samples() {
        // Left holds a tone for the first half second, right for the second half second.
        let mut bytes = wav(16_000, 2, 1.0);
        let data = 44;
        for i in 0..16_000usize {
            let (l, r) = if i < 8_000 { (8_000i16, 0i16) } else { (0, 8_000) };
            bytes[data + i * 4..data + i * 4 + 2].copy_from_slice(&l.to_le_bytes());
            bytes[data + i * 4 + 2..data + i * 4 + 4].copy_from_slice(&r.to_le_bytes());
        }
        let ch = decode_16k_channels(bytes, Some("wav")).unwrap();
        assert_eq!(ch.len(), 2);
        assert!(ch[0][1_000].abs() > 0.2 && ch[1][1_000].abs() < 0.01);
        assert!(ch[1][12_000].abs() > 0.2 && ch[0][12_000].abs() < 0.01);
    }

    #[test]
    fn a_turn_belongs_to_the_channel_that_dominates_it_despite_leakage() {
        let tone = |hz: f32, amp: f32, secs: f32, start: f32| -> Vec<f32> {
            (0..(secs * 16_000.0) as usize).map(|i| amp * (2.0 * std::f32::consts::PI * hz * (i as f32 / 16_000.0 + start)).sin()).collect()
        };
        // 0 to 2 s: A talks (left loud, right leaks at 10%). 2 to 3 s: silence. 3 to 5 s: B talks (right loud, left leaks).
        let mut left = tone(200.0, 0.5, 2.0, 0.0);
        let mut right = tone(200.0, 0.05, 2.0, 0.0);
        left.extend(vec![0.0; 16_000]);
        right.extend(vec![0.0; 16_000]);
        left.extend(tone(300.0, 0.04, 2.0, 0.0));
        right.extend(tone(300.0, 0.4, 2.0, 0.0));
        let regions = dominant_regions(&[left, right]);
        assert_eq!(regions.len(), 2, "one turn per speaker");
        assert_eq!((regions[0].channel, regions[1].channel), (0, 1));
        assert!(regions[0].start < 1_000 && (45_000..49_000).contains(&regions[1].start), "turn times come from the sample offsets");
    }

    #[test]
    fn silence_and_a_single_channel_make_no_turns() {
        assert!(dominant_regions(&[vec![0.0; 32_000], vec![0.0; 32_000]]).is_empty());
        assert!(dominant_regions(&[vec![0.5; 32_000]]).is_empty());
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
