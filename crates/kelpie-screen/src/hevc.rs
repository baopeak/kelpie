//! H.265 made ready for the phone: each keyframe carries its parameter sets, delimiters are dropped. Used only for a phone that said it decodes
//! it (`sc_view {hevc: true}`): it gives the same text for about two thirds of H.264's bitrate. The encoder is asked for no B-frames, so there
//! is nothing to rewrite in the SPS as there is for H.264 (`sps`).

use crate::sps::nal_units;

const VPS: u8 = 32;
const SPS: u8 = 33;
const PPS: u8 = 34;
const AUD: u8 = 35;
const START: [u8; 4] = [0, 0, 0, 1];

fn nal_type(nal: &[u8]) -> u8 {
    nal.first().map_or(0, |b| (b >> 1) & 0x3f)
}

/// Whether an access unit holds a picture decoding can start at (IRAP: BLA, IDR, CRA).
pub fn is_keyframe(au: &[u8]) -> bool {
    nal_units(au).iter().any(|n| (16..=21).contains(&nal_type(n)))
}

/// The parameter sets seen so far: VPS, SPS, PPS.
#[derive(Debug, Default)]
pub struct Params {
    sets: [Vec<u8>; 3],
}

impl Params {
    /// The encoder's sequence header, when it has one before its first output.
    pub fn seed(&mut self, header: &[u8]) {
        for nal in nal_units(header) {
            self.learn(nal);
        }
    }

    fn learn(&mut self, nal: &[u8]) -> bool {
        let set = matches!(nal_type(nal), VPS | SPS | PPS);
        if set {
            self.sets[usize::from(nal_type(nal) - VPS)] = nal.to_vec();
        }
        set
    }

    /// An access unit as the phone gets it. None for a keyframe whose parameter sets were never seen: it could not be decoded.
    pub fn fix(&mut self, au: &[u8]) -> Option<Vec<u8>> {
        let nals = nal_units(au);
        let mut rest = Vec::with_capacity(nals.len());
        let mut learned = false;
        for n in nals {
            if self.learn(n) {
                learned = true;
            } else if nal_type(n) != AUD {
                rest.push(n);
            }
        }
        let mut out = Vec::with_capacity(au.len() + 128);
        if learned || rest.iter().any(|n| (16..=21).contains(&nal_type(n))) {
            if self.sets.iter().any(Vec::is_empty) {
                return None;
            }
            for s in &self.sets {
                out.extend_from_slice(&START);
                out.extend_from_slice(s);
            }
        }
        for n in rest {
            out.extend_from_slice(&START);
            out.extend_from_slice(n);
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn au(nals: &[&[u8]]) -> Vec<u8> {
        nals.iter().flat_map(|n| START.iter().copied().chain(n.iter().copied())).collect()
    }

    #[test]
    fn a_keyframe_carries_its_parameter_sets_and_no_delimiter() {
        let (vps, sps, pps, idr, p): (&[u8], &[u8], &[u8], &[u8], &[u8]) = (&[0x40, 1, 7], &[0x42, 1, 8], &[0x44, 1, 9], &[0x26, 1, 5], &[0x02, 1, 6]);
        let mut ps = Params::default();
        assert_eq!(ps.fix(&au(&[idr])), None, "nothing to decode it with");
        ps.seed(&au(&[vps, sps, pps]));
        assert_eq!(ps.fix(&au(&[&[0x46, 1, 1], idr])), Some(au(&[vps, sps, pps, idr])));
        assert_eq!(ps.fix(&au(&[vps, sps, pps, idr])), Some(au(&[vps, sps, pps, idr])), "once each");
        assert_eq!(ps.fix(&au(&[p])), Some(au(&[p])));
        assert!(is_keyframe(&au(&[vps, idr])) && !is_keyframe(&au(&[p])));
    }
}
