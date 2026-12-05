// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use symphonia_core::{
    audio::{Channels, Position},
    errors::{Result, decode_error, unsupported_error},
    io::ReadBytes,
};

const OPUS_MAGIC_SIGNATURE: &[u8] = b"OpusHead";

#[derive(Debug, Default)]
pub struct OpusHead {
    pub version: u8,
    pub channels: Channels,
    pub original_sample_rate: u32,
    pub gain: i16,
    pub pre_skip: u16,
    /// The channel mapping family.
    pub mapping_family: u8,
    /// The number of Opus streams in each packet.
    pub stream_count: u8,
    /// The number of streams, of `stream_count`, that are coupled (stereo) streams.
    pub coupled_stream_count: u8,
    /// For each output channel, the decoded channel it takes, or 255 for silence. Empty for
    /// mapping family 3, which mixes the decoded channels by a demixing matrix instead.
    pub channel_mapping: Box<[u8]>,
    /// For mapping family 3, the demixing matrix: for each decoded channel, a little-endian
    /// signed 16-bit gain for each output channel, in units of 1/32768.
    pub demixing_matrix: Box<[u8]>,
}

impl OpusHead {
    pub fn read<B: ReadBytes>(reader: &mut B, max_version: u8) -> Result<Self> {
        // The first 8 bytes are the magic signature ASCII bytes.
        let mut magic = [0; 8];
        reader.read_buf_exact(&mut magic)?;

        if magic != *OPUS_MAGIC_SIGNATURE {
            return unsupported_error("common (opus): invalid magic signature");
        }

        // The next byte is the encapsulation version. The max version is specified by the caller
        // since it depends on the container format used.
        let version = reader.read_byte()?;
        if version > max_version {
            return decode_error("common (opus): invalid version");
        }

        // The next byte is the number of channels and must not be 0.
        let channel_count = reader.read_byte()?;

        if channel_count == 0 {
            return decode_error("common (opus): invalid channel count");
        }

        // The next 16-bit integer is the pre-skip padding (# of samples at 48kHz to subtract from
        // the OGG granule position to obtain the PCM sample position).
        let pre_skip = reader.read_u16()?;

        // The next 32-bit integer is the sample rate of the original audio.
        let original_sample_rate = reader.read_u32()?;

        // Next, the 16-bit gain value.
        let gain = reader.read_i16()?;

        // The next byte indicates the channel mapping family.
        let mapping_family = reader.read_byte()?;

        // Mapping family 0 has no channel mapping table: one stream, coupled if stereo.
        if mapping_family == 0 {
            let positions = match channel_count {
                1 => Position::FRONT_LEFT,
                2 => Position::FRONT_LEFT | Position::FRONT_RIGHT,
                _ => return decode_error("common (opus): invalid rtp channel mapping"),
            };

            return Ok(Self {
                version,
                channels: Channels::Positioned(positions),
                gain,
                original_sample_rate,
                pre_skip,
                mapping_family,
                stream_count: 1,
                coupled_stream_count: channel_count - 1,
                channel_mapping: Box::from(&[0, 1][..usize::from(channel_count)]),
                demixing_matrix: Box::default(),
            });
        }

        let channels = match mapping_family {
            // Vorbis Mapping
            1 => Channels::Positioned(match channel_count {
                1 => Position::FRONT_LEFT,
                2 => Position::FRONT_LEFT | Position::FRONT_RIGHT,
                3 => Position::FRONT_LEFT | Position::FRONT_CENTER | Position::FRONT_RIGHT,
                4 => {
                    Position::FRONT_LEFT
                        | Position::FRONT_RIGHT
                        | Position::REAR_LEFT
                        | Position::REAR_RIGHT
                }
                5 => {
                    Position::FRONT_LEFT
                        | Position::FRONT_CENTER
                        | Position::FRONT_RIGHT
                        | Position::REAR_LEFT
                        | Position::REAR_RIGHT
                }
                6 => {
                    Position::FRONT_LEFT
                        | Position::FRONT_CENTER
                        | Position::FRONT_RIGHT
                        | Position::REAR_LEFT
                        | Position::REAR_RIGHT
                        | Position::LFE1
                }
                7 => {
                    Position::FRONT_LEFT
                        | Position::FRONT_CENTER
                        | Position::FRONT_RIGHT
                        | Position::SIDE_LEFT
                        | Position::SIDE_RIGHT
                        | Position::REAR_CENTER
                        | Position::LFE1
                }
                8 => {
                    Position::FRONT_LEFT
                        | Position::FRONT_CENTER
                        | Position::FRONT_RIGHT
                        | Position::SIDE_LEFT
                        | Position::SIDE_RIGHT
                        | Position::REAR_LEFT
                        | Position::REAR_RIGHT
                        | Position::LFE1
                }
                _ => return decode_error("common (opus): invalid vorbis channel mapping"),
            }),
            // Ambisonics (RFC 8486): a full set of (1 + n)^2 ambisonic channels of order n, plus
            // optionally a non-diegetic stereo pair.
            2 | 3 => {
                let order = (0..=14u8).find(|n| {
                    let full = (u16::from(*n) + 1).pow(2);
                    u16::from(channel_count) == full || u16::from(channel_count) == full + 2
                });

                match order {
                    Some(n) if u16::from(channel_count) == (u16::from(n) + 1).pow(2) => {
                        Channels::Ambisonic(n)
                    }
                    Some(_) => Channels::Discrete(u16::from(channel_count)),
                    None => return decode_error("common (opus): invalid ambisonic channel count"),
                }
            }
            // Discrete channels without a defined meaning.
            255 => Channels::Discrete(u16::from(channel_count)),
            // Reserved, and should NOT be supported for playback.
            _ => return unsupported_error("common (opus): unsupported channel mapping family"),
        };

        // The channel mapping table.
        let stream_count = reader.read_byte()?;
        let coupled_stream_count = reader.read_byte()?;

        if stream_count == 0 {
            return decode_error("common (opus): invalid stream count");
        }

        if coupled_stream_count > stream_count {
            return decode_error("common (opus): invalid coupled stream count");
        }

        // Each coupled stream decodes to two channels, every other stream to one.
        let decoded_channels = u16::from(stream_count) + u16::from(coupled_stream_count);

        if decoded_channels > 255 {
            return decode_error("common (opus): too many decoded channels");
        }

        let (channel_mapping, demixing_matrix) = if mapping_family == 3 {
            let matrix_len = 2 * usize::from(channel_count) * usize::from(decoded_channels);
            (Box::default(), reader.read_boxed_slice_exact(matrix_len)?)
        }
        else {
            let channel_mapping = reader.read_boxed_slice_exact(usize::from(channel_count))?;

            if channel_mapping.iter().any(|&c| c != 255 && u16::from(c) >= decoded_channels) {
                return decode_error("common (opus): invalid channel mapping");
            }

            (channel_mapping, Box::default())
        };

        Ok(Self {
            version,
            channels,
            gain,
            original_sample_rate,
            pre_skip,
            mapping_family,
            stream_count,
            coupled_stream_count,
            channel_mapping,
            demixing_matrix,
        })
    }
}

#[cfg(test)]
mod tests {
    use symphonia_core::audio::{Channels, Position};
    use symphonia_core::io::BufReader;

    use super::OpusHead;

    /// An identification header of `channels` channels in `mapping_family`, followed by `table`.
    fn ident(channels: u8, mapping_family: u8, table: &[u8]) -> Vec<u8> {
        let mut head = b"OpusHead".to_vec();
        head.extend([1, channels]);
        head.extend(312u16.to_le_bytes());
        head.extend(44_100u32.to_le_bytes());
        head.extend((-256i16).to_le_bytes());
        head.push(mapping_family);
        head.extend(table);
        head
    }

    fn read(buf: &[u8]) -> symphonia_core::errors::Result<OpusHead> {
        OpusHead::read(&mut BufReader::new(buf), 15)
    }

    #[test]
    fn verify_rtp_mapping() {
        let head = read(&ident(2, 0, &[])).unwrap();

        assert_eq!(head.pre_skip, 312);
        assert_eq!(head.original_sample_rate, 44_100);
        assert_eq!(head.gain, -256);
        assert_eq!(
            head.channels,
            Channels::Positioned(Position::FRONT_LEFT | Position::FRONT_RIGHT)
        );
        assert_eq!((head.stream_count, head.coupled_stream_count), (1, 1));
        assert_eq!(&*head.channel_mapping, &[0, 1]);

        assert!(read(&ident(3, 0, &[])).is_err());
    }

    #[test]
    fn verify_vorbis_mapping() {
        // 5.1: two coupled streams (FL+FR, BL+BR) and two mono streams (C, LFE).
        let head = read(&ident(6, 1, &[4, 2, 0, 4, 1, 2, 3, 5])).unwrap();

        assert_eq!(head.channels.count(), 6);
        assert_eq!((head.stream_count, head.coupled_stream_count), (4, 2));
        assert_eq!(&*head.channel_mapping, &[0, 4, 1, 2, 3, 5]);

        assert!(read(&ident(9, 1, &[9, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8])).is_err());
    }

    #[test]
    fn verify_discrete_mapping() {
        // Three channels from three mono streams, the last channel silent.
        let head = read(&ident(3, 255, &[3, 0, 0, 1, 255])).unwrap();

        assert_eq!(head.mapping_family, 255);
        assert_eq!(head.channels, Channels::Discrete(3));
        assert_eq!(&*head.channel_mapping, &[0, 1, 255]);
    }

    #[test]
    fn verify_ambisonic_mapping() {
        // First order ambisonics.
        let head = read(&ident(4, 2, &[4, 0, 0, 1, 2, 3])).unwrap();
        assert_eq!(head.channels, Channels::Ambisonic(1));

        // First order ambisonics with a non-diegetic stereo pair.
        let head = read(&ident(6, 2, &[5, 1, 2, 3, 4, 5, 0, 1])).unwrap();
        assert_eq!(head.channels, Channels::Discrete(6));

        // Not a valid number of ambisonic channels.
        assert!(read(&ident(5, 2, &[5, 0, 0, 1, 2, 3, 4])).is_err());
    }

    #[test]
    fn verify_projection_mapping() {
        // First order ambisonics from two coupled streams, mixed by a 4x4 demixing matrix.
        let matrix = [0u8; 2 * 4 * 4];
        let mut table = vec![2, 2];
        table.extend(matrix);

        let head = read(&ident(4, 3, &table)).unwrap();

        assert_eq!(head.channels, Channels::Ambisonic(1));
        assert!(head.channel_mapping.is_empty());
        assert_eq!(head.demixing_matrix.len(), matrix.len());

        // The matrix is truncated.
        assert!(read(&ident(4, 3, &table[..table.len() - 1])).is_err());
    }

    #[test]
    fn verify_invalid_mapping_tables() {
        // No streams.
        assert!(read(&ident(2, 255, &[0, 0, 0, 0])).is_err());
        // More coupled streams than streams.
        assert!(read(&ident(2, 255, &[1, 2, 0, 1])).is_err());
        // A channel mapped to a decoded channel that does not exist.
        assert!(read(&ident(2, 255, &[1, 0, 0, 1])).is_err());
        // A reserved mapping family.
        assert!(read(&ident(2, 4, &[1, 1, 0, 1])).is_err());
    }
}
