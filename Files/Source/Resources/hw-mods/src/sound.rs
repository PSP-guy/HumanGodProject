//! Puts a sound of a mod into a sound of the game: plain samples in the container of FMOD, which the engine plays as it is.

use anyhow::{ensure, Context, Result};

use crate::bundle::Reader;
use crate::things::Things;
use crate::value::Value;

/// The rates that have a number of their own in the header of a sound (`FSB5` frequency codes `1..=9`).
const RATES: [u32; 9] = [8000, 11000, 11025, 16000, 22050, 24000, 32000, 44100, 48000];
const PCM16: u32 = 2;

pub struct Sound {
    rate: u32,
    channels: u16,
    samples: Vec<i16>,
}

impl Sound {
    /// How loud each part of `step` seconds is, up to `loudest`, and silence at the end.
    pub fn loudness(&self, step: f32, loudest: f32) -> Vec<f32> {
        let part = ((self.rate as f32 * step) as usize * self.channels as usize).max(1);
        let power = |s: &[i16]| (s.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / s.len() as f64).sqrt() as f32;
        let mut all: Vec<f32> = self.samples.chunks(part).map(power).collect();
        let most = all.iter().copied().fold(1.0, f32::max);
        all.iter_mut().for_each(|p| *p *= loudest / most);
        all.push(0.0);
        all
    }
}

/// A WAV file with 8, 16, 24 or 32 bits.
pub fn read(bytes: &[u8]) -> Result<Sound> {
    let r = &mut Reader::new(bytes);
    ensure!(r.bytes(4)? == b"RIFF" && r.bytes(8)?[4..] == *b"WAVE", "声音要用 WAV 格式");
    let (mut format, mut data) = (None, None);
    while data.is_none() || format.is_none() {
        let name: [u8; 4] = r.array().context("WAV 文件不完整")?;
        let size = u32::from_le_bytes(r.array()?) as usize;
        let part = r.bytes(size.min(r.rest().len()))?;
        r.align(2);
        match &name {
            b"fmt " => format = Some(part),
            b"data" => data = Some(part),
            _ => {}
        }
    }
    let f = &mut Reader::new(format.context("WAV 文件不完整")?);
    let [mut kind, channels] = [u16::from_le_bytes(f.array()?), u16::from_le_bytes(f.array()?)];
    let rate = u32::from_le_bytes(f.array()?);
    f.bytes(6)?;
    let bits = u16::from_le_bytes(f.array()?);
    if kind == 0xfffe {
        f.bytes(8)?;
        kind = u16::from_le_bytes(f.array()?);
    }
    ensure!((1..=2).contains(&channels), "声音只能是单声道或双声道");
    ensure!(RATES.contains(&rate), "声音的采样率要用 44100 或 48000");
    let step = usize::from(bits / 8).max(1);
    let sample = |b: &[u8]| match (kind, bits) {
        (1, 8) => Some((i16::from(b[0]) - 128) << 8),
        (1, 16 | 24 | 32) => Some(i16::from_le_bytes([b[step - 2], b[step - 1]])),
        (3, 32) => Some((f32::from_le_bytes([b[0], b[1], b[2], b[3]]).clamp(-1.0, 1.0) * 32767.0) as i16),
        _ => None,
    };
    let data = data.unwrap_or_default();
    let samples =
        data.chunks_exact(step).map(sample).collect::<Option<Vec<_>>>().context("不支持这种 WAV 格式，请用 16 位")?;
    let whole = samples.len() / channels as usize * channels as usize;
    ensure!(whole > 0, "声音是空的");
    Ok(Sound { rate, channels, samples: samples[..whole].to_vec() })
}

/// The container with one sound.
fn container(sound: &Sound) -> Vec<u8> {
    let mut data: Vec<u8> = sound.samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    data.resize(data.len().next_multiple_of(32), 0);
    let rate = RATES.iter().position(|r| *r == sound.rate).unwrap_or(7) as u64 + 1;
    let count = (sound.samples.len() / sound.channels as usize) as u64;
    // From the lowest bit: more follows (1), rate (4), channels (2), start / 32 (27), samples (30).
    let head = (rate << 1) | ((sound.channels as u64 - 1) << 5) | (count << 34);
    let mut out = b"FSB5".to_vec();
    for value in [1, 1, 8, 0, data.len() as u32, PCM16, 0, 0] {
        out.extend(value.to_le_bytes());
    }
    out.extend([0; 24]);
    out.extend(head.to_le_bytes());
    out.resize(out.len().next_multiple_of(32), 0);
    out.extend(data);
    out
}

/// Gives a sound of the game other samples. They go to the end of `store`, the file its samples are in.
pub fn replace(things: &mut Things, id: i64, store: &mut Vec<u8>, sound: &Sound) -> Result<()> {
    let data = container(sound);
    store.resize(store.len().next_multiple_of(32), 0);
    let start = store.len() as i64;
    let length = sound.samples.len() as f32 / sound.channels as f32 / sound.rate as f32;
    things.change(id, |s| {
        s.field("m_Channels")?.set_whole(sound.channels.into())?;
        s.field("m_Frequency")?.set_whole(sound.rate.into())?;
        s.field("m_BitsPerSample")?.set_whole(16)?;
        s.field("m_Length")?.set_float(length)?;
        s.field("m_CompressionFormat")?.set_whole(0)?;
        let place = s.field("m_Resource")?;
        place.field("m_Offset")?.set_whole(start)?;
        place.field("m_Size")?.set_whole(data.len() as i64)
    })?;
    store.extend(data);
    Ok(())
}

/// The file the samples of a sound are in.
pub fn store(sound: &Value) -> Option<String> {
    Some(sound.get("m_Resource")?.get("m_Source")?.text()?.rsplit('/').next()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fsb5_rate_codes_match_fmod_spec() {
        for (hz, expected_code) in [(8000, 1), (22050, 5), (24000, 6), (44100, 8), (48000, 9)] {
            let sound = Sound { rate: hz, channels: 1, samples: vec![0; 64] };
            let fsb = container(&sound);
            assert_eq!(&fsb[..4], b"FSB5");
            // 60-byte FSB5 header followed by 8-byte sample header; bits 1..=4 carry the frequency code.
            let head = u64::from_le_bytes(fsb[60..68].try_into().unwrap());
            let code = (head >> 1) & 0xf;
            assert_eq!(code, expected_code, "{hz} Hz should map to FSB5 code {expected_code}");
        }
    }
}
