//! The sound log: one line per spoken request with the speech encoder's
//! pooled vectors, for the deferred sound cache (D34). Vectors only: no
//! audio and no transcript. [`SoundRecord`] has no field for either, and
//! nothing here adds one.
//!
//! A line has exactly the fields of [`SoundRecord`]. Each vector is written
//! as `{"dim": N, "f32le": "<base64>"}`: the base64 (standard alphabet,
//! padded) of the N values as little-endian `f32`. A 1024-dimension vector
//! takes 5,464 bytes this way, against an estimated 10 to 12 bytes per
//! value (not measured) as a JSON number array.

use crate::error::Result;
use crate::hash::Hasher;
use crate::store::{describe, Store};
use reflex_types::{EntitySound, RoutineId, SoundRecord};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Successful samples a routine or an entity needs before the sound cache
/// may use it (D34).
pub const ELIGIBLE_AT: usize = 10;

#[derive(Debug, Serialize, Deserialize)]
struct PackedVec {
    dim: usize,
    f32le: String,
}

impl PackedVec {
    fn pack(v: &[f32]) -> Self {
        let mut bytes = Vec::with_capacity(v.len() * 4);
        for x in v {
            bytes.extend_from_slice(&x.to_le_bytes());
        }
        PackedVec {
            dim: v.len(),
            f32le: base64_encode(&bytes),
        }
    }

    fn unpack(&self) -> std::result::Result<Vec<f32>, &'static str> {
        let bytes = base64_decode(&self.f32le).ok_or("vector is not valid base64")?;
        if bytes.len() != self.dim * 4 {
            return Err("vector length does not match its dim");
        }
        Ok(bytes
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect())
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct EntityLine {
    slot: String,
    entity: String,
    vector: PackedVec,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SoundLine {
    request_id: String,
    encoder: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    routine: Option<RoutineId>,
    ok: bool,
    utterance: PackedVec,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    entities: Vec<EntityLine>,
}

/// The line written for `record`, without its newline. With `hasher`, each
/// entity name is replaced by its salted hash (the same salt as the
/// request log).
pub fn encode(record: &SoundRecord, hasher: Option<&Hasher>) -> String {
    let line = SoundLine {
        request_id: record.request_id.clone(),
        encoder: record.encoder.clone(),
        routine: record.routine.clone(),
        ok: record.ok,
        utterance: PackedVec::pack(&record.utterance),
        entities: record
            .entities
            .iter()
            .map(|e| EntityLine {
                slot: e.slot.clone(),
                entity: hasher.map_or_else(|| e.entity.clone(), |h| h.hash(&e.entity)),
                vector: PackedVec::pack(&e.vector),
            })
            .collect(),
    };
    // Plain strings, bools and maps: encoding cannot fail.
    serde_json::to_string(&line).unwrap_or_default()
}

/// Reads one line back into a [`SoundRecord`]. The error names what is
/// wrong without quoting the line.
pub fn decode(line: &str) -> std::result::Result<SoundRecord, String> {
    let l: SoundLine = serde_json::from_str(line).map_err(|e| describe(&e))?;
    let mut entities = Vec::with_capacity(l.entities.len());
    for e in l.entities {
        entities.push(EntitySound {
            slot: e.slot,
            entity: e.entity,
            vector: e.vector.unpack()?,
        });
    }
    Ok(SoundRecord {
        request_id: l.request_id,
        encoder: l.encoder,
        routine: l.routine,
        ok: l.ok,
        utterance: l.utterance.unpack()?,
        entities,
    })
}

/// How many samples one routine or entity has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
pub struct SampleCount {
    /// All samples.
    pub samples: usize,
    /// Samples from requests that succeeded.
    pub successful: usize,
}

/// Counts for one encoder. Vectors of different encoders are never
/// compared, so eligibility is per encoder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct EncoderCounts {
    /// Requests with a sound line.
    pub samples: usize,
    /// Of those, requests that succeeded.
    pub successful: usize,
    /// Per routine id.
    pub routines: BTreeMap<String, SampleCount>,
    /// Per entity name (or its hash in hashed mode).
    pub entities: BTreeMap<String, SampleCount>,
    /// Routines with at least [`ELIGIBLE_AT`] successful samples.
    pub eligible_routines: usize,
    /// Entities with at least [`ELIGIBLE_AT`] successful samples.
    pub eligible_entities: usize,
}

/// Counts over the whole sound log. Holds no vector and no text beyond
/// routine ids and entity names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct SoundCounts {
    /// Valid lines.
    pub samples: usize,
    /// Valid lines of requests that succeeded.
    pub successful: usize,
    /// Lines that could not be read: (line number, reason).
    pub corrupt: Vec<(usize, String)>,
    /// Per encoder.
    pub encoders: BTreeMap<String, EncoderCounts>,
}

/// Reads the sound log in `store` (under its shared lock) and counts it.
pub fn count(store: &Store) -> Result<SoundCounts> {
    let raw = store.read_locked()?;
    let mut c = SoundCounts::default();
    for (i, line) in raw.split(|b| *b == b'\n').enumerate() {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let rec = match std::str::from_utf8(line) {
            Err(_) => Err("not valid UTF-8".to_owned()),
            Ok(s) => decode(s),
        };
        let rec = match rec {
            Ok(r) => r,
            Err(reason) => {
                c.corrupt.push((i + 1, reason));
                continue;
            }
        };
        c.samples += 1;
        c.successful += usize::from(rec.ok);
        let enc = c.encoders.entry(rec.encoder.clone()).or_default();
        enc.samples += 1;
        enc.successful += usize::from(rec.ok);
        let bump = |m: &mut BTreeMap<String, SampleCount>, k: &str| {
            let e = m.entry(k.to_owned()).or_default();
            e.samples += 1;
            e.successful += usize::from(rec.ok);
        };
        if let Some(r) = &rec.routine {
            bump(&mut enc.routines, r.as_str());
        }
        for e in &rec.entities {
            bump(&mut enc.entities, &e.entity);
        }
    }
    for enc in c.encoders.values_mut() {
        let eligible = |m: &BTreeMap<String, SampleCount>| {
            m.values().filter(|s| s.successful >= ELIGIBLE_AT).count()
        };
        enc.eligible_routines = eligible(&enc.routines);
        enc.eligible_entities = eligible(&enc.entities);
    }
    Ok(c)
}

/// The counts as a plain-text table.
pub fn render_counts(c: &SoundCounts) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "sound samples      {} (successful {}, unreadable lines {})",
        c.samples,
        c.successful,
        c.corrupt.len()
    );
    let _ = writeln!(
        s,
        "eligible at        {ELIGIBLE_AT} successful samples, per encoder"
    );
    for (name, enc) in &c.encoders {
        let _ = writeln!(s);
        let _ = writeln!(
            s,
            "encoder {name}: {} samples, {} successful",
            enc.samples, enc.successful
        );
        let width = enc
            .routines
            .keys()
            .chain(enc.entities.keys())
            .map(|k| k.chars().count())
            .max()
            .unwrap_or(0)
            .max(18);
        for (title, plural, map, eligible) in [
            ("routine", "routines", &enc.routines, enc.eligible_routines),
            ("entity", "entities", &enc.entities, enc.eligible_entities),
        ] {
            let _ = writeln!(s, "{title:<width$} {:>8} {:>10}", "samples", "successful");
            for (k, v) in map {
                let mark = if v.successful >= ELIGIBLE_AT {
                    "  eligible"
                } else {
                    ""
                };
                let _ = writeln!(s, "{k:<width$} {:>8} {:>10}{mark}", v.samples, v.successful);
            }
            let _ = writeln!(
                s,
                "{plural} at or above {ELIGIBLE_AT}: {eligible} of {}",
                map.len()
            );
        }
    }
    s
}

/// Default of `sounds --prune`: samples kept per routine and per entity.
pub const DEFAULT_KEEP: usize = 200;

/// What a prune did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PruneSummary {
    /// Lines kept, unreadable ones included.
    pub kept: usize,
    /// Lines removed.
    pub removed: usize,
}

/// Keeps, per encoder, the newest `keep` samples of each routine and of each
/// entity, and removes the rest. A sample stays when it is among the newest
/// `keep` of its routine or of any of its entities. Samples with no routine
/// and no entity form one group of their own. Unreadable lines are kept
/// as they are. Newest means latest in the file.
///
/// Runs only when asked (`reflex-log sounds --prune`), never by itself.
/// Rewrites through a temp file and a rename under the exclusive lock, so
/// samples appended meanwhile wait and are kept.
pub fn prune(store: &Store, keep: usize) -> Result<PruneSummary> {
    let mut summary = PruneSummary::default();
    store.rewrite_with(|raw| {
        let lines: Vec<&[u8]> = raw
            .split(|b| *b == b'\n')
            .filter(|l| !l.iter().all(u8::is_ascii_whitespace))
            .collect();
        let mut seen: BTreeMap<(String, String), usize> = BTreeMap::new();
        let mut keep_line = vec![true; lines.len()];
        for (i, line) in lines.iter().enumerate().rev() {
            let Some(rec) = std::str::from_utf8(line).ok().and_then(|s| decode(s).ok()) else {
                continue;
            };
            let mut groups: Vec<String> = rec
                .entities
                .iter()
                .map(|e| format!("e:{}", e.entity))
                .collect();
            match &rec.routine {
                Some(r) => groups.push(format!("r:{r}")),
                None if groups.is_empty() => groups.push("r:".to_owned()),
                None => {}
            }
            let mut wanted = false;
            for g in groups {
                let n = seen.entry((rec.encoder.clone(), g)).or_default();
                wanted |= *n < keep;
                *n += 1;
            }
            keep_line[i] = wanted;
        }
        let mut out = Vec::with_capacity(raw.len());
        for (line, k) in lines.iter().zip(&keep_line) {
            if *k {
                out.extend_from_slice(line);
                out.push(b'\n');
                summary.kept += 1;
            } else {
                summary.removed += 1;
            }
        }
        if summary.removed == 0 {
            // Unchanged content: leave the file as it is.
            return raw.to_vec();
        }
        out
    })?;
    Ok(summary)
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.as_bytes();
    if s.len() % 4 != 0 {
        return None;
    }
    let val = |c: u8| B64.iter().position(|&x| x == c).map(|p| p as u32);
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    for (i, q) in s.chunks(4).enumerate() {
        let last = i == s.len() / 4 - 1;
        let pad = q.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && !last) {
            return None;
        }
        let mut n = 0u32;
        for &c in &q[..4 - pad] {
            n = (n << 6) | val(c)?;
        }
        n <<= 6 * pad as u32;
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&bytes[..3 - pad]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_rfc4648_vectors() {
        for (plain, enc) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64_encode(plain.as_bytes()), enc);
            assert_eq!(base64_decode(enc).unwrap(), plain.as_bytes());
        }
        assert!(base64_decode("Zg=").is_none());
        assert!(base64_decode("Zg==Zg==").is_none());
        assert!(base64_decode("Z!==").is_none());
    }

    #[test]
    fn vectors_round_trip_bit_for_bit() {
        let v = vec![0.0, -0.0, 1.5, f32::MIN_POSITIVE, f32::MAX, -3.25e-7];
        let p = PackedVec::pack(&v);
        assert_eq!(p.dim, 6);
        let back = p.unpack().unwrap();
        assert_eq!(
            back.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
            v.iter().map(|x| x.to_bits()).collect::<Vec<_>>()
        );
        assert_eq!(PackedVec::pack(&vec![0.5; 1024]).f32le.len(), 5464);
    }
}
