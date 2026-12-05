// Symphonia
// Copyright (c) 2019-2026 The Project Symphonia Developers.
//
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use symphonia_core::util::bits;

use crate::atoms::{Atom, AtomHeader, AtomIterator, ReadAtom, Result};
use crate::atoms::{decode_error, limits::*};

/// Edit list entry.
#[allow(dead_code)]
#[derive(Debug)]
pub struct ElstEntry {
    segment_duration: u64,
    media_time: i64,
    media_rate_int: i16,
    media_rate_frac: i16,
}

/// Edit list atom.
#[allow(dead_code)]
#[derive(Debug)]
pub struct ElstAtom {
    entries: Vec<ElstEntry>,
}

/// The part of a track's media an edit list presents, in the media's timescale.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MediaSpan {
    /// The media time of the first presented sample.
    pub start: u64,
    /// The duration presented from `start`, or `None` if the rest of the media is presented.
    pub duration: Option<u64>,
}

impl ElstAtom {
    /// Gets the part of the media presented by this edit list, as a track with a movie timescale
    /// of `movie_timescale` and a media timescale of `media_timescale`.
    ///
    /// Only an edit list of a single edit at the normal rate, optionally preceded by empty edits,
    /// is supported. This is the edit list written to signal encoder delay and padding.
    pub fn media_span(&self, movie_timescale: u32, media_timescale: u32) -> Option<MediaSpan> {
        // Empty edits (media time of -1) delay the presentation of the track. They are ignored.
        let mut edits = self.entries.iter().skip_while(|entry| entry.media_time == -1);

        let edit = edits.next()?;

        if edits.next().is_some() {
            return None;
        }

        if edit.media_rate_int != 1 || edit.media_rate_frac != 0 {
            return None;
        }

        let start = u64::try_from(edit.media_time).ok()?;

        // A segment duration of 0 presents the rest of the media, as in fragmented files whose
        // duration is not known when the movie header is written.
        let duration = match edit.segment_duration {
            0 => None,
            duration => {
                // Convert the segment duration from the movie timescale to the media timescale.
                let duration = u128::from(duration) * u128::from(media_timescale)
                    / u128::from(movie_timescale.max(1));
                Some(u64::try_from(duration).ok()?)
            }
        };

        Some(MediaSpan { start, duration })
    }
}

impl Atom for ElstAtom {
    fn read<R: ReadAtom>(it: &mut AtomIterator<R>, _header: &AtomHeader) -> Result<Self> {
        let (version, _) = it.read_extended_header()?;

        if version > 1 {
            return decode_error("isomp4 (elst): invalid tkhd version");
        }

        let entry_count = it.read_u32()?;

        // Limit the maximum initial capacity to prevent malicious files from using all the
        // available memory.
        let mut entries = Vec::with_capacity(MAX_TABLE_INITIAL_CAPACITY.min(entry_count as usize));

        for _ in 0..entry_count {
            let (segment_duration, media_time) = match version {
                0 => (
                    u64::from(it.read_u32()?),
                    i64::from(bits::sign_extend_leq32_to_i32(it.read_u32()?, 32)),
                ),
                1 => (it.read_u64()?, bits::sign_extend_leq64_to_i64(it.read_u64()?, 64)),
                _ => unreachable!(),
            };

            let media_rate_int = bits::sign_extend_leq16_to_i16(it.read_u16()?, 16);
            let media_rate_frac = bits::sign_extend_leq16_to_i16(it.read_u16()?, 16);

            entries.push(ElstEntry {
                segment_duration,
                media_time,
                media_rate_int,
                media_rate_frac,
            });
        }

        Ok(ElstAtom { entries })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn elst(entries: &[(u64, i64, i16)]) -> ElstAtom {
        ElstAtom {
            entries: entries
                .iter()
                .map(|&(segment_duration, media_time, media_rate_int)| ElstEntry {
                    segment_duration,
                    media_time,
                    media_rate_int,
                    media_rate_frac: 0,
                })
                .collect(),
        }
    }

    #[test]
    fn verify_media_span() {
        // An AAC track of 44100 samples, after 2112 samples of encoder delay, in a movie with a
        // timescale of 1000.
        assert_eq!(
            elst(&[(1000, 2112, 1)]).media_span(1000, 44_100),
            Some(MediaSpan { start: 2112, duration: Some(44_100) })
        );

        // The same track in a movie with the media's timescale.
        assert_eq!(
            elst(&[(44_100, 2112, 1)]).media_span(44_100, 44_100),
            Some(MediaSpan { start: 2112, duration: Some(44_100) })
        );

        // A segment duration of 0 presents the rest of the media.
        assert_eq!(
            elst(&[(0, 312, 1)]).media_span(1000, 48_000),
            Some(MediaSpan { start: 312, duration: None })
        );

        // Leading empty edits are ignored.
        assert_eq!(
            elst(&[(500, -1, 1), (1000, 1024, 1)]).media_span(1000, 48_000),
            Some(MediaSpan { start: 1024, duration: Some(48_000) })
        );
    }

    #[test]
    fn verify_unsupported_media_span() {
        // No edit presents the media.
        assert_eq!(elst(&[]).media_span(1000, 48_000), None);
        assert_eq!(elst(&[(500, -1, 1)]).media_span(1000, 48_000), None);
        // Multiple edits present the media.
        assert_eq!(elst(&[(500, 0, 1), (500, 1000, 1)]).media_span(1000, 48_000), None);
        // A dwell.
        assert_eq!(elst(&[(500, 0, 0)]).media_span(1000, 48_000), None);
    }
}
