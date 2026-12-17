//! AAC-LC to float PCM with AudioToolbox's converter. Packets come from `adts::parse`;
//! the output is interleaved f32 at the stream's own rate and channel count.

use crate::adts::Segment;
use objc2_audio_toolbox::{
    AudioConverterDispose, AudioConverterFillComplexBuffer, AudioConverterNew, AudioConverterRef,
    AudioConverterReset, AudioConverterSetProperty, kAudioConverterDecompressionMagicCookie,
};
use objc2_core_audio_types::{
    AudioBuffer, AudioBufferList, AudioStreamBasicDescription, AudioStreamPacketDescription,
};
use std::ffi::c_void;
use std::ptr::{NonNull, null_mut};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AacError {
    #[error("AudioToolbox refused the format ({0})")]
    Open(i32),
    #[error("decoding failed ({0})")]
    Decode(i32),
}

const AAC: u32 = 0x6161_6320; // 'aac '
const LPCM: u32 = 0x6c70_636d; // 'lpcm'
/// Returned from the input callback when the packets are used up.
const NO_MORE: i32 = 0x6e6f_6d6f;
/// Frames asked for per call.
const CHUNK: usize = 4096;

/// The ES descriptor AudioToolbox takes as the AAC "magic cookie", around the two-byte
/// AudioSpecificConfig.
fn esds(asc: [u8; 2]) -> Vec<u8> {
    let mut config = vec![0x40, 0x15];
    config.extend_from_slice(&[0; 11]); // buffer size, maximum and average bit rate
    config.extend_from_slice(&[0x05, 2, asc[0], asc[1]]); // DecoderSpecificInfo
    let mut es = vec![0, 0, 0, 0x04, config.len() as u8];
    es.extend_from_slice(&config);
    es.extend_from_slice(&[0x06, 1, 0x02]); // SLConfig
    let mut out = vec![0x03, es.len() as u8];
    out.extend_from_slice(&es);
    out
}

pub struct AacDecoder {
    conv: AudioConverterRef,
    channels: usize,
    rate: u32,
}

// SAFETY: the converter is only used from one thread at a time (`&mut self`).
unsafe impl Send for AacDecoder {}

struct Feed<'a> {
    bytes: &'a [u8],
    frames: &'a [std::ops::Range<usize>],
    next: usize,
    desc: AudioStreamPacketDescription,
    channels: u32,
}

unsafe extern "C-unwind" fn supply(
    _conv: AudioConverterRef,
    n: NonNull<u32>,
    data: NonNull<AudioBufferList>,
    desc: *mut *mut AudioStreamPacketDescription,
    user: *mut c_void,
) -> i32 {
    // SAFETY: `user` is the `Feed` that `decode` keeps alive for the whole call.
    let f = unsafe { &mut *user.cast::<Feed>() };
    let Some(r) = f.frames.get(f.next).cloned() else {
        // SAFETY: `n` is the converter's own counter.
        unsafe { *n.as_ptr() = 0 };
        return NO_MORE;
    };
    let Some(p) = f.bytes.get(r.clone()) else {
        // SAFETY: as above.
        unsafe { *n.as_ptr() = 0 };
        return NO_MORE;
    };
    f.next += 1;
    f.desc = AudioStreamPacketDescription {
        mStartOffset: 0,
        mVariableFramesInPacket: 0,
        mDataByteSize: p.len() as u32,
    };
    // SAFETY: the converter gave valid pointers; the packet outlives the call.
    unsafe {
        *n.as_ptr() = 1;
        let l = data.as_ptr();
        (*l).mNumberBuffers = 1;
        (*l).mBuffers[0] = AudioBuffer {
            mNumberChannels: f.channels,
            mDataByteSize: p.len() as u32,
            mData: p.as_ptr() as *mut c_void,
        };
        if !desc.is_null() {
            *desc = &mut f.desc;
        }
    }
    0
}

impl AacDecoder {
    pub fn new(seg: &Segment) -> Result<AacDecoder, AacError> {
        let ch = u32::from(seg.channels);
        let src = AudioStreamBasicDescription {
            mSampleRate: f64::from(seg.rate),
            mFormatID: AAC,
            mFormatFlags: 2,
            mBytesPerPacket: 0,
            mFramesPerPacket: 1024,
            mBytesPerFrame: 0,
            mChannelsPerFrame: ch,
            mBitsPerChannel: 0,
            mReserved: 0,
        };
        let dst = AudioStreamBasicDescription {
            mSampleRate: f64::from(seg.rate),
            mFormatID: LPCM,
            mFormatFlags: 1 | 8,
            mBytesPerPacket: 4 * ch,
            mFramesPerPacket: 1,
            mBytesPerFrame: 4 * ch,
            mChannelsPerFrame: ch,
            mBitsPerChannel: 32,
            mReserved: 0,
        };
        let mut conv: AudioConverterRef = null_mut();
        // SAFETY: valid descriptions and an out pointer on our stack.
        let st = unsafe {
            AudioConverterNew(
                NonNull::from(&src),
                NonNull::from(&dst),
                NonNull::from(&mut conv),
            )
        };
        if st != 0 || conv.is_null() {
            return Err(AacError::Open(st));
        }
        let cookie = esds(seg.config());
        // SAFETY: the cookie is bytes we own for the call.
        let st = unsafe {
            AudioConverterSetProperty(
                conv,
                kAudioConverterDecompressionMagicCookie,
                cookie.len() as u32,
                NonNull::new(cookie.as_ptr() as *mut c_void).unwrap_or(NonNull::dangling()),
            )
        };
        if st != 0 {
            // SAFETY: `conv` was just created.
            unsafe { AudioConverterDispose(conv) };
            return Err(AacError::Open(st));
        }
        Ok(AacDecoder {
            conv,
            channels: usize::from(seg.channels),
            rate: seg.rate,
        })
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Forget everything: the next packets start a new stream.
    pub fn reset(&mut self) {
        // SAFETY: valid converter.
        unsafe { AudioConverterReset(self.conv) };
    }

    /// Decode every packet of `seg` (whose bytes are `bytes`), appending PCM to `out`.
    pub fn decode(
        &mut self,
        bytes: &[u8],
        seg: &Segment,
        out: &mut Vec<f32>,
    ) -> Result<(), AacError> {
        let mut feed = Feed {
            bytes,
            frames: &seg.frames,
            next: 0,
            desc: AudioStreamPacketDescription {
                mStartOffset: 0,
                mVariableFramesInPacket: 0,
                mDataByteSize: 0,
            },
            channels: self.channels as u32,
        };
        let mut buf = vec![0f32; CHUNK * self.channels];
        loop {
            let mut frames = CHUNK as u32;
            let mut list = AudioBufferList {
                mNumberBuffers: 1,
                mBuffers: [AudioBuffer {
                    mNumberChannels: self.channels as u32,
                    mDataByteSize: (buf.len() * 4) as u32,
                    mData: buf.as_mut_ptr().cast(),
                }],
            };
            // SAFETY: the buffer list points at `buf`; `feed` outlives the call.
            let st = unsafe {
                AudioConverterFillComplexBuffer(
                    self.conv,
                    Some(supply),
                    (&mut feed as *mut Feed).cast(),
                    NonNull::from(&mut frames),
                    NonNull::from(&mut list),
                    null_mut(),
                )
            };
            let got = (frames as usize).min(CHUNK) * self.channels;
            out.extend_from_slice(&buf[..got]);
            match st {
                0 if frames > 0 => {}
                0 => return Ok(()),
                s if s == NO_MORE => return Ok(()),
                s => return Err(AacError::Decode(s)),
            }
        }
    }
}

impl Drop for AacDecoder {
    fn drop(&mut self) {
        // SAFETY: created in `new`, disposed once.
        unsafe { AudioConverterDispose(self.conv) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adts;
    use crate::resample::Resampler;

    /// A burst of tone at a known time goes through afconvert, our parser, the decoder
    /// and the resampler; its onset must come out at the time it was put in (plus the
    /// encoder's own delay, which is under 60 ms).
    #[test]
    fn decoded_onset_lands_where_the_burst_was() {
        let dir = std::env::temp_dir().join(format!("mica-aac-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (wav, aac) = (dir.join("in.wav"), dir.join("out.aac"));
        let n = 44_100 * 3;
        let mut pcm = Vec::new();
        for i in 0..n {
            let t = i as f64 / 44_100.0;
            let v = if (1.0..1.5).contains(&t) {
                (0.5 * (2.0 * std::f64::consts::PI * 1000.0 * t).sin() * 32767.0) as i16
            } else {
                0
            };
            pcm.extend_from_slice(&v.to_le_bytes());
            pcm.extend_from_slice(&v.to_le_bytes());
        }
        let mut f = b"RIFF".to_vec();
        f.extend_from_slice(&(36 + pcm.len() as u32).to_le_bytes());
        f.extend_from_slice(b"WAVEfmt ");
        for v in [16u32, 0x0002_0001, 44_100, 44_100 * 4, 0x0010_0004] {
            f.extend_from_slice(&v.to_le_bytes());
        }
        f.extend_from_slice(b"data");
        f.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        f.extend_from_slice(&pcm);
        std::fs::write(&wav, f).unwrap();
        let st = std::process::Command::new("afconvert")
            .args(["-f", "adts", "-d", "aac", "-b", "128000"])
            .arg(&wav)
            .arg(&aac)
            .status();
        let Ok(st) = st else { return };
        assert!(st.success());
        let raw = std::fs::read(&aac).unwrap();
        let ts: u64 = 20 * 90_000 + 1234;
        let bytes = adts::with_timestamp(ts, &raw);
        let seg = adts::parse(&bytes).unwrap();
        assert_eq!((seg.rate, seg.channels), (44_100, 2));
        let mut dec = AacDecoder::new(&seg).unwrap();
        let mut pcm = Vec::new();
        dec.decode(&bytes, &seg, &mut pcm).unwrap();
        assert!(pcm.len() / 2 >= 44_100 * 3);
        let start = seg.start_secs();
        let grid = (start * 48_000.0).ceil();
        let off = (grid / 48_000.0 - start) * 44_100.0;
        let mut rs = Resampler::new(44_100, 48_000, 2, off);
        let mut out = Vec::new();
        rs.push(&pcm, &mut out);
        let first = out.chunks(2).position(|f| f[0].abs() > 0.1).unwrap();
        let onset = (grid + first as f64) / 48_000.0 - start;
        let _ = std::fs::remove_dir_all(&dir);
        eprintln!("burst put in at 1.000 s, decoded onset at {onset:.4} s");
        assert!((0.99..1.06).contains(&onset), "onset {onset}");
    }
}
