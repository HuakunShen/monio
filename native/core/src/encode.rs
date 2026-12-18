//! Group `encode` (PARITY G16): streaming video/audio encoder types, profile ceilings, provider trait,
//! and a deterministic [`SyntheticEncoder`] producing valid Annex-B H.264/HEVC NAL streams and Opus/AAC packets.

use crate::error::{ErrorCode, RpcError};
use crate::protocol::b64;
use serde::{Deserialize, Serialize};

/// Supported video codecs for streaming encode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VideoCodec {
    H264,
    Hevc,
}

impl VideoCodec {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "h264" => Some(Self::H264),
            "hevc" => Some(Self::Hevc),
            _ => None,
        }
    }
}

/// Supported audio codecs for streaming encode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AudioCodec {
    Opus,
    Aac,
}

impl AudioCodec {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Opus => "opus",
            Self::Aac => "aac",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "opus" => Some(Self::Opus),
            "aac" => Some(Self::Aac),
            _ => None,
        }
    }
}

pub const MIN_WIDTH: u32 = 64;
pub const MAX_WIDTH: u32 = 7680;
pub const MIN_HEIGHT: u32 = 64;
pub const MAX_HEIGHT: u32 = 4320;
pub const MIN_FPS: u32 = 1;
pub const MAX_FPS: u32 = 120;
pub const MIN_BITRATE_KBPS: u32 = 100;
pub const MAX_BITRATE_KBPS: u32 = 50_000;
pub const MIN_KEYFRAME_INTERVAL: u32 = 1;
pub const MAX_KEYFRAME_INTERVAL: u32 = 600;
/// Maximum number of packets returned in a single pull call.
pub const MAX_PULL_PACKETS: usize = 64;

/// Encoder configuration for a streaming session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncodeProfile {
    pub video_codec: VideoCodec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_codec: Option<AudioCodec>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub keyframe_interval: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_window_id: Option<String>,
}

impl Default for EncodeProfile {
    fn default() -> Self {
        Self {
            video_codec: VideoCodec::H264,
            audio_codec: None,
            width: 1280,
            height: 720,
            fps: 30,
            bitrate_kbps: 2_000,
            keyframe_interval: 60,
            source_window_id: None,
        }
    }
}

impl EncodeProfile {
    /// Validate profile values against host floors (`badParams`) and ceilings (`limitAboveCeiling`).
    pub fn validate(&self) -> Result<(), RpcError> {
        self.validate_at("encode.start")
    }

    /// Validate profile values with an explicit RPC stage name.
    pub fn validate_at(&self, stage: &str) -> Result<(), RpcError> {
        check_range(self.width, MIN_WIDTH, MAX_WIDTH, "width", stage)?;
        check_range(self.height, MIN_HEIGHT, MAX_HEIGHT, "height", stage)?;
        check_range(self.fps, MIN_FPS, MAX_FPS, "fps", stage)?;
        check_range(
            self.bitrate_kbps,
            MIN_BITRATE_KBPS,
            MAX_BITRATE_KBPS,
            "bitrateKbps",
            stage,
        )?;
        check_range(
            self.keyframe_interval,
            MIN_KEYFRAME_INTERVAL,
            MAX_KEYFRAME_INTERVAL,
            "keyframeInterval",
            stage,
        )?;
        Ok(())
    }
}

fn check_range(val: u32, min: u32, max: u32, name: &str, stage: &str) -> Result<(), RpcError> {
    if val < min {
        return Err(RpcError::new(
            ErrorCode::BadRequest,
            stage,
            format!("{name} ({val}) must be at least {min}"),
        )
        .reason("badParams"));
    }
    if val > max {
        return Err(RpcError::new(
            ErrorCode::ResourceLimit,
            stage,
            format!("{name} ({val}) exceeds ceiling of {max}"),
        )
        .reason("limitAboveCeiling"));
    }
    Ok(())
}

/// One encoded video or audio access unit emitted by an [`EncoderSession`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncodedPacket {
    pub seq: u64,
    pub pts_ns: String,
    pub dts_ns: String,
    pub keyframe: bool,
    pub codec: String,
    pub track: String,
    pub payload_b64: String,
    pub byte_len: usize,
}

/// Capabilities advertised by an [`EncoderProvider`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncoderCapabilities {
    pub video_codecs: Vec<VideoCodec>,
    pub audio_codecs: Vec<AudioCodec>,
    pub hardware_accelerated: bool,
    pub max_width: u32,
    pub max_height: u32,
    pub max_fps: u32,
    pub simulated: bool,
}

/// An active streaming encoder session.
pub trait EncoderSession: Send {
    fn pull_packets(&mut self, max_packets: usize) -> Result<Vec<EncodedPacket>, RpcError>;
    fn request_keyframe(&mut self) -> Result<(), RpcError>;
    fn stop(&mut self) -> Result<(), RpcError>;
}

/// Backend provider capable of creating [`EncoderSession`] instances.
pub trait EncoderProvider: Send + Sync {
    fn capabilities(&self) -> EncoderCapabilities;
    fn start_session(&self, profile: &EncodeProfile) -> Result<Box<dyn EncoderSession>, RpcError>;
    fn is_simulated(&self) -> bool {
        false
    }
}

/// Deterministic SIMULATED encoder producing valid Annex-B video NAL units and Opus/AAC audio packets.
#[derive(Debug, Clone, Default)]
pub struct SyntheticEncoder;

impl SyntheticEncoder {
    pub fn new() -> Self {
        Self
    }
}

impl EncoderProvider for SyntheticEncoder {
    fn capabilities(&self) -> EncoderCapabilities {
        EncoderCapabilities {
            video_codecs: vec![VideoCodec::H264, VideoCodec::Hevc],
            audio_codecs: vec![AudioCodec::Opus, AudioCodec::Aac],
            hardware_accelerated: false,
            max_width: MAX_WIDTH,
            max_height: MAX_HEIGHT,
            max_fps: MAX_FPS,
            simulated: true,
        }
    }

    fn start_session(&self, profile: &EncodeProfile) -> Result<Box<dyn EncoderSession>, RpcError> {
        profile.validate()?;
        Ok(Box::new(SyntheticEncoderSession {
            profile: profile.clone(),
            next_seq: 1,
            video_frames: 0,
            audio_frames: 0,
            frames_since_keyframe: 0,
            force_keyframe: false,
            next_is_audio: false,
            stopped: false,
        }))
    }

    fn is_simulated(&self) -> bool {
        true
    }
}

struct SyntheticEncoderSession {
    profile: EncodeProfile,
    next_seq: u64,
    video_frames: u64,
    audio_frames: u64,
    frames_since_keyframe: u64,
    force_keyframe: bool,
    next_is_audio: bool,
    stopped: bool,
}

impl EncoderSession for SyntheticEncoderSession {
    fn pull_packets(&mut self, max_packets: usize) -> Result<Vec<EncodedPacket>, RpcError> {
        if self.stopped {
            return Err(RpcError::new(
                ErrorCode::Stopped,
                "encode.pull",
                "encoder session is stopped",
            )
            .reason("encoderStopped"));
        }
        if max_packets == 0 {
            return Ok(Vec::new());
        }
        let count = max_packets.min(MAX_PULL_PACKETS);
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            if self.profile.audio_codec.is_some() && self.next_is_audio {
                let pkt = self.next_audio_packet();
                out.push(pkt);
                self.next_is_audio = false;
            } else {
                let pkt = self.next_video_packet();
                out.push(pkt);
                if self.profile.audio_codec.is_some() {
                    self.next_is_audio = true;
                }
            }
        }
        Ok(out)
    }

    fn request_keyframe(&mut self) -> Result<(), RpcError> {
        if self.stopped {
            return Err(RpcError::new(
                ErrorCode::Stopped,
                "encode.keyframe",
                "encoder session is stopped",
            )
            .reason("encoderStopped"));
        }
        self.force_keyframe = true;
        Ok(())
    }

    fn stop(&mut self) -> Result<(), RpcError> {
        self.stopped = true;
        Ok(())
    }
}

impl SyntheticEncoderSession {
    fn next_video_packet(&mut self) -> EncodedPacket {
        let seq = self.next_seq;
        self.next_seq += 1;

        let is_keyframe = self.force_keyframe
            || self.frames_since_keyframe == 0
            || self.frames_since_keyframe >= self.profile.keyframe_interval as u64;
        self.force_keyframe = false;
        if is_keyframe {
            self.frames_since_keyframe = 1;
        } else {
            self.frames_since_keyframe += 1;
        }

        let frame_step_ns = 1_000_000_000u64 / self.profile.fps as u64;
        let pts = self.video_frames * frame_step_ns;
        self.video_frames += 1;

        let raw = match self.profile.video_codec {
            VideoCodec::H264 => {
                build_h264_annex_b(is_keyframe, seq, self.profile.width, self.profile.height)
            }
            VideoCodec::Hevc => {
                build_hevc_annex_b(is_keyframe, seq, self.profile.width, self.profile.height)
            }
        };
        let pts_ns = pts.to_string();
        EncodedPacket {
            seq,
            pts_ns: pts_ns.clone(),
            dts_ns: pts_ns,
            keyframe: is_keyframe,
            codec: self.profile.video_codec.as_str().to_string(),
            track: "video".to_string(),
            payload_b64: b64(&raw),
            byte_len: raw.len(),
        }
    }

    fn next_audio_packet(&mut self) -> EncodedPacket {
        let seq = self.next_seq;
        self.next_seq += 1;
        // 20 ms frame cadence for Opus/AAC synthetic audio packets.
        let pts = self.audio_frames * 20_000_000u64;
        self.audio_frames += 1;

        let codec = self.profile.audio_codec.unwrap_or(AudioCodec::Opus);
        let raw = match codec {
            AudioCodec::Opus => {
                let mut pkt = Vec::with_capacity(13);
                pkt.push(0xF8);
                pkt.extend_from_slice(&seq.to_be_bytes());
                pkt.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]);
                pkt
            }
            AudioCodec::Aac => {
                // Minimal 7-byte ADTS header + 8-byte seq payload (frame_length = 15).
                let mut pkt = vec![0xFF, 0xF1, 0x50, 0x80, 0x01, 0xFF, 0xFC];
                pkt.extend_from_slice(&seq.to_be_bytes());
                pkt
            }
        };
        let pts_ns = pts.to_string();
        EncodedPacket {
            seq,
            pts_ns: pts_ns.clone(),
            dts_ns: pts_ns,
            keyframe: false,
            codec: codec.as_str().to_string(),
            track: "audio".to_string(),
            payload_b64: b64(&raw),
            byte_len: raw.len(),
        }
    }
}

const ANNEX_B_START_CODE: [u8; 4] = [0x00, 0x00, 0x00, 0x01];

/// Append RBSP bytes with Annex-B emulation-prevention (`00 00` -> `00 00 03`) so start codes never collide.
fn append_ebsp(out: &mut Vec<u8>, rbsp: &[u8]) {
    let mut zeros = 0u8;
    for &b in rbsp {
        if zeros >= 2 && b <= 0x03 {
            out.push(0x03);
            zeros = 0;
        }
        out.push(b);
        if b == 0x00 {
            zeros = zeros.saturating_add(1);
        } else {
            zeros = 0;
        }
    }
}

fn push_nal(out: &mut Vec<u8>, header: &[u8], rbsp: &[u8]) {
    out.extend_from_slice(&ANNEX_B_START_CODE);
    out.extend_from_slice(header);
    append_ebsp(out, rbsp);
}

fn build_h264_annex_b(keyframe: bool, seq: u64, width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    if keyframe {
        // SPS (NAL unit type 7 = 0x67): Baseline profile (0x42), constraints (0xC0), level 3.1 (0x1F).
        let mut sps_body = vec![0x42, 0xC0, 0x1F, 0xD9, 0x01, 0x41];
        sps_body.extend_from_slice(&(width as u16).to_be_bytes());
        sps_body.extend_from_slice(&(height as u16).to_be_bytes());
        sps_body.push(0x80);
        push_nal(&mut out, &[0x67], &sps_body);

        // PPS (NAL unit type 8 = 0x68).
        push_nal(&mut out, &[0x68], &[0xCE, 0x3C, 0x80]);

        // IDR slice (NAL unit type 5 = 0x65).
        let mut idr_body = vec![0x88, 0x84, 0x21];
        idr_body.extend_from_slice(&seq.to_be_bytes());
        idr_body.push(0x80);
        push_nal(&mut out, &[0x65], &idr_body);
    } else {
        // Coded slice of a non-IDR picture (NAL unit type 1 = 0x41).
        let mut slice_body = vec![0x9A, 0x24];
        slice_body.extend_from_slice(&seq.to_be_bytes());
        slice_body.push(0x80);
        push_nal(&mut out, &[0x41], &slice_body);
    }
    out
}

fn build_hevc_annex_b(keyframe: bool, seq: u64, width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(80);
    if keyframe {
        // VPS (type 32 -> 0x40 0x01).
        push_nal(&mut out, &[0x40, 0x01], &[0x0C, 0x01, 0xFF, 0xFF, 0x80]);
        // SPS (type 33 -> 0x42 0x01).
        let mut sps = vec![0x01, 0x01, 0x60];
        sps.extend_from_slice(&(width as u16).to_be_bytes());
        sps.extend_from_slice(&(height as u16).to_be_bytes());
        sps.push(0x80);
        push_nal(&mut out, &[0x42, 0x01], &sps);
        // PPS (type 34 -> 0x44 0x01).
        push_nal(&mut out, &[0x44, 0x01], &[0xC1, 0x72, 0xB4, 0x80]);
        // IDR_W_RADL (type 19 -> 0x26 0x01).
        let mut idr = vec![0xAF, 0x08];
        idr.extend_from_slice(&seq.to_be_bytes());
        idr.push(0x80);
        push_nal(&mut out, &[0x26, 0x01], &idr);
    } else {
        // TRAIL_R (type 1 -> 0x02 0x01).
        let mut trail = vec![0xD0, 0x04];
        trail.extend_from_slice(&seq.to_be_bytes());
        trail.push(0x80);
        push_nal(&mut out, &[0x02, 0x01], &trail);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::unb64;

    fn split_annex_b_nal_headers(data: &[u8]) -> Vec<u8> {
        let mut headers = Vec::new();
        let mut i = 0;
        while i + 4 < data.len() {
            if data[i..i + 4] == ANNEX_B_START_CODE {
                headers.push(data[i + 4]);
                i += 4;
            } else {
                i += 1;
            }
        }
        headers
    }

    #[test]
    fn profile_validation_enforces_floors_and_ceilings() {
        let valid = EncodeProfile::default();
        assert!(valid.validate().is_ok());

        let min_edge = EncodeProfile {
            video_codec: VideoCodec::H264,
            audio_codec: Some(AudioCodec::Opus),
            width: MIN_WIDTH,
            height: MIN_HEIGHT,
            fps: MIN_FPS,
            bitrate_kbps: MIN_BITRATE_KBPS,
            keyframe_interval: MIN_KEYFRAME_INTERVAL,
            source_window_id: None,
        };
        assert!(min_edge.validate().is_ok());

        let max_edge = EncodeProfile {
            video_codec: VideoCodec::Hevc,
            audio_codec: Some(AudioCodec::Aac),
            width: MAX_WIDTH,
            height: MAX_HEIGHT,
            fps: MAX_FPS,
            bitrate_kbps: MAX_BITRATE_KBPS,
            keyframe_interval: MAX_KEYFRAME_INTERVAL,
            source_window_id: None,
        };
        assert!(max_edge.validate().is_ok());

        // Below-floor cases return BadRequest + badParams.
        for bad in [
            EncodeProfile {
                width: 63,
                ..valid.clone()
            },
            EncodeProfile {
                height: 0,
                ..valid.clone()
            },
            EncodeProfile {
                fps: 0,
                ..valid.clone()
            },
            EncodeProfile {
                bitrate_kbps: 99,
                ..valid.clone()
            },
            EncodeProfile {
                keyframe_interval: 0,
                ..valid.clone()
            },
        ] {
            let err = bad.validate().unwrap_err();
            assert_eq!(
                (err.code, err.reason.as_deref()),
                (ErrorCode::BadRequest, Some("badParams"))
            );
        }

        // Above-ceiling cases return ResourceLimit + limitAboveCeiling.
        for over in [
            EncodeProfile {
                width: MAX_WIDTH + 1,
                ..valid.clone()
            },
            EncodeProfile {
                height: MAX_HEIGHT + 1,
                ..valid.clone()
            },
            EncodeProfile {
                fps: MAX_FPS + 1,
                ..valid.clone()
            },
            EncodeProfile {
                bitrate_kbps: MAX_BITRATE_KBPS + 1,
                ..valid.clone()
            },
            EncodeProfile {
                keyframe_interval: MAX_KEYFRAME_INTERVAL + 1,
                ..valid
            },
        ] {
            let err = over.validate().unwrap_err();
            assert_eq!(
                (err.code, err.reason.as_deref()),
                (ErrorCode::ResourceLimit, Some("limitAboveCeiling"))
            );
        }
    }

    #[test]
    fn synthetic_h264_annex_b_start_codes_and_nal_types() {
        let enc = SyntheticEncoder::new();
        let caps = enc.capabilities();
        assert!(caps.simulated);
        assert!(caps.video_codecs.contains(&VideoCodec::H264));
        assert!(caps.audio_codecs.contains(&AudioCodec::Opus));

        let profile = EncodeProfile {
            video_codec: VideoCodec::H264,
            audio_codec: None,
            width: 640,
            height: 360,
            fps: 25,
            bitrate_kbps: 1500,
            keyframe_interval: 3,
            source_window_id: None,
        };
        let mut session = enc.start_session(&profile).unwrap();
        let pkts = session.pull_packets(4).unwrap();
        assert_eq!(pkts.len(), 4);

        // Frame spacing: 1_000_000_000 / 25 = 40_000_000 ns.
        assert_eq!(pkts[0].seq, 1);
        assert_eq!(pkts[0].pts_ns, "0");
        assert!(pkts[0].keyframe);
        let raw0 = unb64(&pkts[0].payload_b64).unwrap();
        assert_eq!(raw0.len(), pkts[0].byte_len);
        assert_eq!(&raw0[..4], &ANNEX_B_START_CODE);
        assert_eq!(split_annex_b_nal_headers(&raw0), vec![0x67, 0x68, 0x65]);

        // Frame 1 & 2 are inter frames (non-IDR 0x41).
        for (idx, expected_pts) in [(1usize, "40000000"), (2usize, "80000000")] {
            assert_eq!(pkts[idx].pts_ns, expected_pts);
            assert!(!pkts[idx].keyframe);
            let raw = unb64(&pkts[idx].payload_b64).unwrap();
            assert_eq!(split_annex_b_nal_headers(&raw), vec![0x41]);
        }

        // Frame 3 hits keyframe_interval = 3, so it is a keyframe again.
        assert_eq!(pkts[3].pts_ns, "120000000");
        assert!(pkts[3].keyframe);
        let raw3 = unb64(&pkts[3].payload_b64).unwrap();
        assert_eq!(split_annex_b_nal_headers(&raw3), vec![0x67, 0x68, 0x65]);
    }

    #[test]
    fn request_keyframe_forces_next_video_packet_to_idr() {
        let enc = SyntheticEncoder::new();
        let profile = EncodeProfile {
            video_codec: VideoCodec::H264,
            audio_codec: Some(AudioCodec::Opus),
            width: 320,
            height: 240,
            fps: 30,
            bitrate_kbps: 1000,
            keyframe_interval: 120,
            source_window_id: None,
        };
        let mut session = enc.start_session(&profile).unwrap();
        let initial = session.pull_packets(2).unwrap();
        assert_eq!(initial[0].track, "video");
        assert!(initial[0].keyframe);
        assert_eq!(initial[1].track, "audio");
        assert_eq!(initial[1].codec, "opus");
        let audio_bytes = unb64(&initial[1].payload_b64).unwrap();
        assert_eq!(audio_bytes[0], 0xF8);
        assert_eq!(
            u64::from_be_bytes(audio_bytes[1..9].try_into().unwrap()),
            initial[1].seq
        );

        // Next video frame would normally be inter, until request_keyframe forces IDR.
        session.request_keyframe().unwrap();
        let next = session.pull_packets(1).unwrap();
        assert_eq!(next[0].track, "video");
        assert!(next[0].keyframe);
        let raw = unb64(&next[0].payload_b64).unwrap();
        assert_eq!(split_annex_b_nal_headers(&raw), vec![0x67, 0x68, 0x65]);
    }

    #[test]
    fn stop_is_idempotent_and_rejects_subsequent_calls() {
        let enc = SyntheticEncoder::new();
        let mut session = enc.start_session(&EncodeProfile::default()).unwrap();
        assert!(session.pull_packets(1).is_ok());

        session.stop().unwrap();
        session.stop().unwrap();

        let pull_err = session.pull_packets(1).unwrap_err();
        assert_eq!(pull_err.code, ErrorCode::Stopped);
        let kf_err = session.request_keyframe().unwrap_err();
        assert_eq!(kf_err.code, ErrorCode::Stopped);
    }

    #[test]
    fn codec_wire_strings_are_camel_case() {
        assert_eq!(
            serde_json::to_value(VideoCodec::H264).unwrap(),
            serde_json::json!("h264")
        );
        assert_eq!(
            serde_json::to_value(VideoCodec::Hevc).unwrap(),
            serde_json::json!("hevc")
        );
        assert_eq!(
            serde_json::to_value(AudioCodec::Opus).unwrap(),
            serde_json::json!("opus")
        );
        assert_eq!(
            serde_json::to_value(AudioCodec::Aac).unwrap(),
            serde_json::json!("aac")
        );
    }
}
