use std::sync::OnceLock;

use bitchord_streaming::AudioCodec;
use symphonia::core::audio::sample::i24;
use symphonia::core::audio::{Audio, GenericAudioBufferRef};
use symphonia::core::codecs::audio::well_known::{
    CODEC_ID_AAC, CODEC_ID_ALAC, CODEC_ID_FLAC, CODEC_ID_MP3, CODEC_ID_OPUS, CODEC_ID_PCM_ALAW,
    CODEC_ID_PCM_F32LE, CODEC_ID_PCM_MULAW, CODEC_ID_PCM_S16LE, CODEC_ID_PCM_S24LE,
    CODEC_ID_PCM_S32LE, CODEC_ID_VORBIS,
};
use symphonia::core::codecs::audio::{
    AudioCodecParameters, AudioDecoder as SymphoniaAudioDecoder, AudioDecoderOptions,
};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, Timestamp};
use tokio_util::sync::CancellationToken;

use crate::error::DecodeError;
use crate::pcm::{ChannelLayout, PcmBuffer, PcmSamples, PcmSpec, SampleFormat, SourceAudioFormat};
use crate::registry::{AudioStreamDecoder, DecoderBackendId};

fn codec_registry() -> &'static CodecRegistry {
    static REGISTRY: OnceLock<CodecRegistry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut reg = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut reg);
        reg.register_audio_decoder_at_tier::<symphonia_opus::OpusDecoder>(Tier::Fallback);
        reg
    })
}

fn time_to_secs(t: Time) -> f64 {
    t.as_secs_f64()
}

/// Symphonia-backed progressive audio decoder preserving native sample rate and bit depth.
pub struct AudioDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn SymphoniaAudioDecoder>,
    track_id: u32,
    source_format: SourceAudioFormat,
    cancel: CancellationToken,
}

impl AudioDecoder {
    pub fn open(
        media_source: Box<dyn MediaSource>,
        ext_hint: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<Self, DecodeError> {
        if cancel.is_cancelled() {
            return Err(DecodeError::Cancelled);
        }

        let seekable = media_source.is_seekable();
        let mss = MediaSourceStream::new(media_source, Default::default());

        let mut hint = Hint::new();
        if let Some(ext) = ext_hint {
            hint.with_extension(ext);
        }

        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(map_symphonia_err)?;

        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| DecodeError::Unsupported("no audio track found".into()))?;

        let track_id = track.id;
        let audio_params = track
            .codec_params
            .as_ref()
            .and_then(|cp| cp.audio())
            .ok_or_else(|| DecodeError::Unsupported("missing audio codec parameters".into()))?;

        let source_format = build_source_format(track, audio_params, seekable)?;
        let decoder = codec_registry()
            .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
            .map_err(map_symphonia_err)?;

        Ok(Self {
            format,
            decoder,
            track_id,
            source_format,
            cancel,
        })
    }

    pub fn source_format(&self) -> &SourceAudioFormat {
        &self.source_format
    }

    /// Decodes the next audio packet into a bounded `PcmBuffer`, returning `Ok(None)` at EOF.
    pub fn decode_next_packet(&mut self) -> Result<Option<PcmBuffer>, DecodeError> {
        loop {
            if self.cancel.is_cancelled() {
                return Err(DecodeError::Cancelled);
            }

            let packet = match self.format.next_packet() {
                Ok(Some(pkt)) => pkt,
                Ok(None) => return Ok(None),
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(None);
                }
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::Interrupted =>
                {
                    return Err(DecodeError::Cancelled);
                }
                Err(SymphoniaError::ResetRequired) => {
                    return Err(DecodeError::Unsupported(
                        "mid-stream codec reset not supported".into(),
                    ));
                }
                Err(err) => return Err(map_symphonia_err(err)),
            };

            if packet.track_id != self.track_id {
                continue;
            }

            let pts_secs = self
                .format
                .tracks()
                .iter()
                .find(|t| t.id == self.track_id)
                .and_then(|t| t.time_base)
                .and_then(|tb| tb.calc_time(packet.pts))
                .map(time_to_secs)
                .unwrap_or(0.0);

            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    if decoded.frames() == 0 {
                        continue;
                    }
                    let pcm = convert_audio_buffer(
                        &decoded,
                        self.source_format.bits_per_sample,
                        pts_secs,
                    );
                    return Ok(Some(pcm));
                }
                Err(SymphoniaError::DecodeError(msg)) => {
                    tracing::warn!(%msg, "Skipping corrupted frame");
                    continue;
                }
                Err(err) => return Err(map_symphonia_err(err)),
            }
        }
    }

    /// Seeks to `target_secs` when the underlying media source is seekable.
    pub fn seek(&mut self, target_secs: f64) -> Result<f64, DecodeError> {
        if !self.source_format.seekable {
            return Err(DecodeError::NotSeekable);
        }
        if self.cancel.is_cancelled() {
            return Err(DecodeError::Cancelled);
        }

        let clamped = target_secs.max(0.0);
        let time = Time::try_from_secs_f64(clamped)
            .ok_or_else(|| DecodeError::Corrupted("invalid seek timestamp".into()))?;
        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time,
                    track_id: Some(self.track_id),
                },
            )
            .map_err(map_symphonia_err)?;

        self.decoder.reset();

        let actual = self
            .format
            .tracks()
            .iter()
            .find(|t| t.id == self.track_id)
            .and_then(|t| t.time_base)
            .and_then(|tb| tb.calc_time(seeked.actual_ts))
            .map(time_to_secs)
            .unwrap_or(clamped);
        Ok(actual)
    }
}

fn build_source_format(
    track: &symphonia::core::formats::Track,
    params: &AudioCodecParameters,
    seekable: bool,
) -> Result<SourceAudioFormat, DecodeError> {
    let codec = match params.codec {
        CODEC_ID_FLAC => AudioCodec::Flac,
        CODEC_ID_MP3 => AudioCodec::Mp3,
        CODEC_ID_AAC => AudioCodec::Aac,
        CODEC_ID_ALAC => AudioCodec::Alac,
        CODEC_ID_VORBIS => AudioCodec::Vorbis,
        CODEC_ID_PCM_S16LE | CODEC_ID_PCM_S24LE | CODEC_ID_PCM_S32LE | CODEC_ID_PCM_F32LE
        | CODEC_ID_PCM_ALAW | CODEC_ID_PCM_MULAW => AudioCodec::Wav,
        CODEC_ID_OPUS => AudioCodec::Opus,
        other => {
            return Err(DecodeError::Unsupported(format!(
                "unsupported codec id: {other}"
            )));
        }
    };

    let sample_rate_hz = params
        .sample_rate
        .ok_or_else(|| DecodeError::Corrupted("missing sample rate".into()))?;
    let channels = params
        .channels
        .as_ref()
        .map(|c| c.count() as u8)
        .unwrap_or(2);
    let bits_per_sample = params.bits_per_sample.map(|b| b as u8);

    let duration_secs = match (track.num_frames, track.time_base) {
        (Some(n_frames), Some(tb)) => tb
            .calc_time(Timestamp::new(n_frames as i64))
            .map(time_to_secs),
        (Some(n_frames), None) => Some(n_frames as f64 / f64::from(sample_rate_hz)),
        _ => None,
    };

    Ok(SourceAudioFormat {
        codec,
        sample_rate_hz,
        channels,
        channel_layout: ChannelLayout::from_count(channels),
        bits_per_sample,
        duration_secs,
        seekable,
    })
}

fn convert_audio_buffer(
    buf: &GenericAudioBufferRef<'_>,
    source_bits: Option<u8>,
    pts_secs: f64,
) -> PcmBuffer {
    let spec = buf.spec();
    let sample_rate_hz = spec.rate();
    let channels = spec.channels().count() as u8;
    let frames = buf.frames();
    let channel_layout = ChannelLayout::from_count(channels);

    match buf {
        GenericAudioBufferRef::S16(b) => {
            let mut out: Vec<i16> = Vec::with_capacity(frames * channels as usize);
            b.copy_to_vec_interleaved(&mut out);
            let i32_out = out.into_iter().map(i32::from).collect();
            PcmBuffer {
                spec: PcmSpec {
                    sample_rate_hz,
                    channels,
                    channel_layout,
                    sample_format: SampleFormat::S16,
                    valid_bit_depth: Some(source_bits.unwrap_or(16)),
                    interleaved: true,
                },
                frames,
                samples: PcmSamples::I32(i32_out),
                pts_secs,
            }
        }
        GenericAudioBufferRef::S24(b) => {
            let mut out: Vec<i24> = Vec::with_capacity(frames * channels as usize);
            b.copy_to_vec_interleaved(&mut out);
            let i32_out = out.into_iter().map(|s| s.inner()).collect();
            PcmBuffer {
                spec: PcmSpec {
                    sample_rate_hz,
                    channels,
                    channel_layout,
                    sample_format: SampleFormat::S24,
                    valid_bit_depth: Some(source_bits.unwrap_or(24)),
                    interleaved: true,
                },
                frames,
                samples: PcmSamples::I32(i32_out),
                pts_secs,
            }
        }
        GenericAudioBufferRef::S32(b) => {
            let mut out: Vec<i32> = Vec::with_capacity(frames * channels as usize);
            b.copy_to_vec_interleaved(&mut out);
            PcmBuffer {
                spec: PcmSpec {
                    sample_rate_hz,
                    channels,
                    channel_layout,
                    sample_format: SampleFormat::S32,
                    valid_bit_depth: source_bits.or(Some(32)),
                    interleaved: true,
                },
                frames,
                samples: PcmSamples::I32(out),
                pts_secs,
            }
        }
        GenericAudioBufferRef::U8(b) => {
            let mut out: Vec<u8> = Vec::with_capacity(frames * channels as usize);
            b.copy_to_vec_interleaved(&mut out);
            let i32_out = out.into_iter().map(|s| (i32::from(s) - 128) << 8).collect();
            PcmBuffer {
                spec: PcmSpec {
                    sample_rate_hz,
                    channels,
                    channel_layout,
                    sample_format: SampleFormat::S16,
                    valid_bit_depth: Some(8),
                    interleaved: true,
                },
                frames,
                samples: PcmSamples::I32(i32_out),
                pts_secs,
            }
        }
        GenericAudioBufferRef::F32(b) => {
            let mut out: Vec<f32> = Vec::with_capacity(frames * channels as usize);
            b.copy_to_vec_interleaved(&mut out);
            PcmBuffer {
                spec: PcmSpec {
                    sample_rate_hz,
                    channels,
                    channel_layout,
                    sample_format: SampleFormat::F32,
                    valid_bit_depth: source_bits,
                    interleaved: true,
                },
                frames,
                samples: PcmSamples::F32(out),
                pts_secs,
            }
        }
        other => {
            let mut out: Vec<f32> = Vec::with_capacity(frames * channels as usize);
            other.copy_to_vec_interleaved(&mut out);
            PcmBuffer {
                spec: PcmSpec {
                    sample_rate_hz,
                    channels,
                    channel_layout,
                    sample_format: SampleFormat::F32,
                    valid_bit_depth: source_bits,
                    interleaved: true,
                },
                frames,
                samples: PcmSamples::F32(out),
                pts_secs,
            }
        }
    }
}

impl AudioStreamDecoder for AudioDecoder {
    fn backend_id(&self) -> DecoderBackendId {
        DecoderBackendId::SymphoniaPrimary
    }

    fn source_format(&self) -> &SourceAudioFormat {
        self.source_format()
    }

    fn decode_next_packet(&mut self) -> Result<Option<PcmBuffer>, DecodeError> {
        self.decode_next_packet()
    }

    fn seek(&mut self, position_secs: f64) -> Result<f64, DecodeError> {
        self.seek(position_secs)
    }
}

fn map_symphonia_err(err: SymphoniaError) -> DecodeError {
    match err {
        SymphoniaError::IoError(e) if e.kind() == std::io::ErrorKind::Interrupted => {
            DecodeError::Cancelled
        }
        SymphoniaError::IoError(e) => DecodeError::Io(e),
        SymphoniaError::Unsupported(msg) => DecodeError::Unsupported(msg.to_string()),
        SymphoniaError::DecodeError(msg) => DecodeError::Corrupted(msg.to_string()),
        other => DecodeError::Corrupted(other.to_string()),
    }
}
