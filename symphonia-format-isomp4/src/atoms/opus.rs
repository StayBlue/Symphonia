// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use symphonia_common::xiph::audio::opus;
use symphonia_core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia_core::errors::Error;
use symphonia_core::io::BufReader;

use crate::atoms::stsd::AudioSampleEntry;
use crate::atoms::{
    Atom, AtomHeader, AtomIterator, ReadAtom, Result, decode_error, unsupported_error,
};

const OPUS_MAGIC: &[u8] = b"OpusHead";
const OPUS_MAGIC_LEN: usize = OPUS_MAGIC.len();

/// The Ogg encapsulation version of the identification header made from an Opus atom.
const OPUS_HEAD_VERSION: u8 = 1;

/// The size of the fields of an Opus atom that precede the channel mapping table.
const DOPS_FIXED_SIZE: usize = 11;

/// Opus atom.
#[allow(dead_code)]
#[derive(Debug)]
pub struct OpusAtom {
    /// Opus extra data (identification header).
    extra_data: Box<[u8]>,
}

impl Atom for OpusAtom {
    fn read<R: ReadAtom>(reader: &mut AtomIterator<R>, header: &AtomHeader) -> Result<Self> {
        const MAX_DOPS_SIZE: usize = DOPS_FIXED_SIZE + 257;

        let data_len = header
            .data_size()
            .ok_or(Error::DecodeError("isomp4 (opus): expected atom size to be known"))?
            as usize;

        if data_len < DOPS_FIXED_SIZE {
            return decode_error("isomp4 (opus): opus specific box too short");
        }

        if data_len > MAX_DOPS_SIZE {
            return decode_error("isomp4 (opus): opus specific box too large");
        }

        let dops = reader.read_boxed_slice_exact(data_len)?;

        Ok(OpusAtom { extra_data: opus_head_from_dops(&dops)? })
    }
}

/// Converts the payload of an Opus Specific Box (dOps) to an Ogg Opus identification header, the
/// form of extra data an Opus decoder takes.
///
/// The box holds the fields of the identification header without its magic signature, but with a
/// version of 0 and its multi-byte fields big-endian, where the header has a version of 1 and its
/// fields little-endian. See "Encapsulation of Opus in ISO Base Media File Format", section
/// 4.3.2, and RFC 7845, section 5.1.
fn opus_head_from_dops(dops: &[u8]) -> Result<Box<[u8]>> {
    let version = dops[0];

    if version != 0 {
        return unsupported_error("isomp4 (opus): unsupported opus version");
    }

    let channel_count = dops[1];
    let pre_skip = u16::from_be_bytes([dops[2], dops[3]]);
    let input_sample_rate = u32::from_be_bytes([dops[4], dops[5], dops[6], dops[7]]);
    let output_gain = i16::from_be_bytes([dops[8], dops[9]]);

    let mut head = Vec::with_capacity(OPUS_MAGIC_LEN + dops.len());
    head.extend_from_slice(OPUS_MAGIC);
    head.push(OPUS_HEAD_VERSION);
    head.push(channel_count);
    head.extend_from_slice(&pre_skip.to_le_bytes());
    head.extend_from_slice(&input_sample_rate.to_le_bytes());
    head.extend_from_slice(&output_gain.to_le_bytes());
    // The channel mapping family and table hold no multi-byte fields.
    head.extend_from_slice(&dops[DOPS_FIXED_SIZE - 1..]);

    Ok(head.into_boxed_slice())
}

impl OpusAtom {
    pub fn fill_audio_sample_entry(self, entry: &mut AudioSampleEntry) {
        let mut reader = BufReader::new(&self.extra_data);

        if let Ok(opus_head) = opus::OpusHead::read(&mut reader, OPUS_HEAD_VERSION) {
            entry.channels = Some(opus_head.channels);
            entry.sample_rate = 48_000.0;
        }

        entry.codec_id = CODEC_ID_OPUS;
        entry.extra_data = Some(self.extra_data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_opus_head_from_dops() {
        let dops = [
            0, // Version
            2, // Output channel count
            0x01, 0x38, // Pre-skip (312)
            0x00, 0x00, 0xac, 0x44, // Input sample rate (44100)
            0xff, 0x00, // Output gain (-256)
            0,    // Channel mapping family
        ];

        let Ok(head) = opus_head_from_dops(&dops)
        else {
            panic!("a valid opus specific box")
        };

        assert_eq!(
            &*head,
            &[
                b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd', // Magic signature
                1,    // Version
                2,    // Channel count
                0x38, 0x01, // Pre-skip
                0x44, 0xac, 0x00, 0x00, // Input sample rate
                0x00, 0xff, // Output gain
                0,    // Channel mapping family
            ]
        );

        let opus_head =
            opus::OpusHead::read(&mut BufReader::new(&head), OPUS_HEAD_VERSION).unwrap();

        assert_eq!(opus_head.pre_skip, 312);
        assert_eq!(opus_head.original_sample_rate, 44_100);
        assert_eq!(opus_head.gain, -256);
    }

    #[test]
    fn verify_opus_head_from_dops_keeps_the_channel_mapping_table() {
        let dops = [
            0, 6, 0x01, 0x38, 0x00, 0x00, 0xbb, 0x80, 0x00, 0x00, // Fixed fields
            1,    // Channel mapping family
            4, 2, 0, 4, 1, 2, 3, 5, // Stream count, coupled count, channel mapping
        ];

        let Ok(head) = opus_head_from_dops(&dops)
        else {
            panic!("a valid opus specific box")
        };

        assert_eq!(head.len(), OPUS_MAGIC_LEN + dops.len());
        assert_eq!(&head[OPUS_MAGIC_LEN + 10..], &dops[10..]);
    }

    #[test]
    fn verify_opus_head_from_dops_rejects_other_versions() {
        assert!(opus_head_from_dops(&[1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]).is_err());
    }
}
