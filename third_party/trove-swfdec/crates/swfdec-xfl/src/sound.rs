//! Sound export: DefineSound tags → `DOMSoundItem` + media files.
//! MP3 passes through verbatim; uncompressed PCM and IMA ADPCM decode to
//! WAV containers (FFDec `SoundExporter` MP3_WAV mode). Nellymoser and
//! Speex have no decoder here and are skipped.

use swfdec_core::bitio::BitReader;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SoundFormat {
    UncompressedLe,
    Adpcm,
    Mp3,
    UncompressedBe,
    Nellymoser16,
    Nellymoser8,
    Nellymoser,
    Speex,
}

impl SoundFormat {
    fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => SoundFormat::UncompressedLe,
            1 => SoundFormat::Adpcm,
            2 => SoundFormat::Mp3,
            3 => SoundFormat::UncompressedBe,
            4 => SoundFormat::Nellymoser16,
            5 => SoundFormat::Nellymoser8,
            6 => SoundFormat::Nellymoser,
            11 => SoundFormat::Speex,
            _ => return None,
        })
    }

    /// File extension for the exported media file.
    pub fn extension(&self) -> &'static str {
        match self {
            SoundFormat::Mp3 => "mp3",
            _ => "wav",
        }
    }
}

/// Parsed DefineSound header + raw payload.
#[derive(Clone)]
pub struct DecodedSound {
    pub char_id: u16,
    pub format: SoundFormat,
    /// Sample rate in Hz (5.5k/11k/22k/44k scale, Speex fixed 16k).
    pub rate: u32,
    pub is_16bit: bool,
    pub stereo: bool,
    pub sample_count: u32,
    pub data: Vec<u8>,
}

/// Parses a DefineSound body.
pub fn decode_sound(body: &[u8]) -> Option<DecodedSound> {
    if body.len() < 7 {
        return None;
    }
    let char_id = u16::from_le_bytes([body[0], body[1]]);
    let mut r = BitReader::new(&body[2..]);
    let format_code = r.ub(4).ok()?;
    let rate_code = r.ub(2).ok()?;
    let is_16bit = r.ub(1).ok()? == 1;
    let stereo = r.ub(1).ok()? == 1;
    let sample_count = r.u32().ok()?;
    let format = SoundFormat::from_code(format_code as u8)?;
    let rate = match (format, rate_code) {
        (SoundFormat::Nellymoser16, _) => 16_000,
        (SoundFormat::Nellymoser8, _) => 8_000,
        (SoundFormat::Speex, _) => 16_000,
        _ => match rate_code {
            0 => 5_512,
            1 => 11_025,
            2 => 22_050,
            _ => 44_100,
        },
    };
    Some(DecodedSound {
        char_id,
        format,
        rate,
        is_16bit,
        stereo,
        sample_count,
        data: body[7..].to_vec(),
    })
}

/// The exported media bytes plus the actual sample count after decode.
pub enum SoundMedia {
    /// MP3 data stored verbatim.
    Mp3(Vec<u8>),
    /// WAV container bytes, raw interleaved PCM16, decoded sample count.
    Wav {
        bytes: Vec<u8>,
        pcm: Vec<u8>,
        samples: usize,
    },
}

/// Renders the sound into its export media (FFDec MP3_WAV mode).
pub fn export_media(sound: &DecodedSound) -> Option<SoundMedia> {
    match sound.format {
        SoundFormat::Mp3 => Some(SoundMedia::Mp3(sound.data.clone())),
        SoundFormat::UncompressedLe | SoundFormat::UncompressedBe => {
            let bytes = pcm_to_wav(&sound.data, sound.rate, sound.is_16bit, sound.stereo);
            let bytes_per = if sound.is_16bit { 2 } else { 1 } * if sound.stereo { 2 } else { 1 };
            let samples = if bytes_per == 0 {
                0
            } else {
                sound.data.len() / bytes_per
            };
            Some(SoundMedia::Wav {
                bytes,
                pcm: sound.data.clone(),
                samples,
            })
        }
        SoundFormat::Adpcm => {
            let mono_i16 = decode_ima_adpcm(&sound.data, sound.stereo)?;
            let channels = if sound.stereo { 2 } else { 1 };
            let samples = mono_i16.len() / channels.max(1);
            let bytes = pcm_i16_to_wav(&mono_i16, sound.rate, channels);
            let mut pcm = Vec::with_capacity(mono_i16.len() * 2);
            for s in &mono_i16 {
                pcm.extend_from_slice(&s.to_le_bytes());
            }
            Some(SoundMedia::Wav {
                bytes,
                pcm,
                samples,
            })
        }
        SoundFormat::Nellymoser
        | SoundFormat::Nellymoser8
        | SoundFormat::Nellymoser16
        | SoundFormat::Speex => None,
    }
}

fn pcm_to_wav(data: &[u8], rate: u32, bits16: bool, stereo: bool) -> Vec<u8> {
    let channels: u16 = if stereo { 2 } else { 1 };
    let bits: u16 = if bits16 { 16 } else { 8 };
    wav_container(data, rate, channels, bits)
}

fn pcm_i16_to_wav(samples_i16: &[i16], rate: u32, channels: usize) -> Vec<u8> {
    let mut data = Vec::with_capacity(samples_i16.len() * 2);
    for s in samples_i16 {
        data.extend_from_slice(&s.to_le_bytes());
    }
    wav_container(&data, rate, channels as u16, 16)
}

fn wav_container(data: &[u8], rate: u32, channels: u16, bits: u16) -> Vec<u8> {
    let byte_rate = rate * channels as u32 * bits as u32 / 8;
    let block_align = channels * bits / 8;
    let mut out = Vec::with_capacity(data.len() + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data.len() as u32).to_le_bytes()));
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk
    out.extend_from_slice(&1u16.to_le_bytes()); // format = PCM
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    out
}

/// SWF IMA ADPCM: a bit-packed stream with a 2-bit code size and 4095-code
/// groups per block (FFDec `AdpcmDecoder`). Returns interleaved i16.
fn decode_ima_adpcm(data: &[u8], stereo: bool) -> Option<Vec<i16>> {
    let mut r = BitReader::new(data);
    let code_size = r.ub(2).ok()? as u32;
    let bits_per_code = code_size + 2;

    const STEP_SIZE: [i32; 89] = [
        7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60,
        66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371,
        408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878,
        2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845,
        8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086,
        29794, 32767,
    ];
    const ADJUST: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

    fn decode_code(code: u32, bits: u32, sample: &mut i32, index: &mut i32) -> i16 {
        let step = STEP_SIZE[*index as usize];
        let mut difference = step >> (bits as i32 - 1);
        for k in 0..bits as i32 - 1 {
            if code & (1 << k) != 0 {
                difference += step >> k;
            }
        }
        if code & (1 << (bits - 1)) != 0 {
            difference = -difference;
        }
        *sample = (*sample + difference).clamp(-32768, 32767);
        let adjust = if bits == 2 {
            [-1i32, -1, 2, 2][code as usize]
        } else if bits == 3 {
            [-1, -1, -1, -1, 2, 2, 4, 4][code as usize]
        } else if bits == 4 {
            ADJUST[code as usize]
        } else {
            [
                -1, -1, -1, -1, -1, -1, -1, -1, 1, 1, 2, 2, 4, 4, 6, 6, 8, 8, 10, 10, 13, 13, 16,
                16, -1, -1, -1, -1, -1, -1, -1, -1,
            ][code as usize]
        };
        *index = (*index + adjust).clamp(0, 88);
        *sample as i16
    }

    let total_bits = data.len() * 8;
    let mut consumed_bits = 2usize;
    let mut out: Vec<i16> = Vec::new();
    while consumed_bits < total_bits {
        if stereo {
            let init_l = r.sb(16).ok()?;
            let idx_l = r.ub(6).ok()? as i32;
            let init_r = r.sb(16).ok()?;
            let idx_r = r.ub(6).ok()? as i32;
            consumed_bits += 44;
            let (mut sl, mut il) = (init_l as i32, idx_l);
            let (mut sr, mut ir) = (init_r as i32, idx_r);
            let mut i = 1;
            while i <= 4095 {
                if total_bits - consumed_bits < bits_per_code as usize * 2 {
                    break;
                }
                let cl = r.ub(bits_per_code).ok()?;
                let cr = r.ub(bits_per_code).ok()?;
                consumed_bits += bits_per_code as usize * 2;
                out.push(decode_code(cl, bits_per_code, &mut sl, &mut il));
                out.push(decode_code(cr, bits_per_code, &mut sr, &mut ir));
                i += 1;
            }
        } else {
            let init = r.sb(16).ok()?;
            let idx = r.ub(6).ok()? as i32;
            consumed_bits += 22;
            let (mut s, mut ix) = (init as i32, idx);
            let mut i = 1;
            while i <= 4095 {
                if total_bits - consumed_bits < bits_per_code as usize {
                    break;
                }
                let c = r.ub(bits_per_code).ok()?;
                consumed_bits += bits_per_code as usize;
                out.push(decode_code(c, bits_per_code, &mut s, &mut ix));
                i += 1;
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header() {
        let w = wav_container(&[0, 0, 0, 0], 44100, 2, 16);
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(&w[8..12], b"WAVE");
        let riff_size = u32::from_le_bytes(w[4..8].try_into().unwrap());
        assert_eq!(riff_size, 36 + 4);
    }
}
