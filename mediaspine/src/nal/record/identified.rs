//! Whether the parameter sets a record is to hold are told apart by their
//! identifiers, and name sets it holds.
//!
//! A decoder keeps one set of an identifier, the last it read, and reads a
//! picture by the sets its PPS leads to. A record of two sets of one
//! identifier says which of them a picture reads by their order alone, and
//! one of a set that names another it does not hold decodes nothing that
//! reads it: no record is made of either. Nothing deeper is read: a set whose
//! syntax breaks past its identifiers is a record's all the same, and a
//! decoder's to refuse.

use super::{
  super::sets::{KEYS, SLOTS, SetCodec, aps_key},
  RecordError, SetRef, UnitKind,
};

/// Whether each of `units`, the units a record of `codec` is to hold and the
/// kind of each, is told apart and names what the record holds: each
/// parameter set read to its own identifier and to the one it names — a
/// PPS's SPS, HEVC's SPS's VPS, VVC's where it names one, an H.264 SPS
/// extension's SPS — and each VVC APS to its own; two of one identifier the
/// same, byte for byte; and the set each names among them. Nothing is
/// allocated.
pub(super) fn check<'a, I>(codec: SetCodec, units: I) -> Result<(), RecordError>
where
  I: Iterator<Item = (UnitKind, &'a [u8])>,
{
  let mut sets: [Option<(SetRef, &[u8])>; SLOTS] = [None; SLOTS];
  let mut apss: [Option<&[u8]>; KEYS] = [None; KEYS];
  for (kind, unit) in units {
    let (id, first) = match kind {
      UnitKind::Vps | UnitKind::Sps | UnitKind::Pps | UnitKind::SpsExtension | UnitKind::Dci => {
        let (set, slot) = codec
          .set_of(unit)
          .and_then(|set| Some((set, codec.slot(set)?)))
          .ok_or(RecordError::Unidentified(kind))?;
        (set.id, sets[slot].get_or_insert((set, unit)).1)
      }
      UnitKind::PrefixAps => {
        let &[_, _, params, ..] = unit else {
          return Err(RecordError::Unidentified(kind));
        };
        // One of a reserved type is read by no decoder (H.266, 7.4.3.5).
        let Some(key) = aps_key(unit) else {
          continue;
        };
        (params & 0x1F, *apss[key as usize].get_or_insert(unit))
      }
      UnitKind::PrefixSei | UnitKind::SuffixSei | UnitKind::Opi => continue,
    };
    if first != unit {
      return Err(RecordError::Conflicting { kind, id });
    }
  }
  for (set, unit) in sets.iter().flatten() {
    let names = codec
      .named_by(unit)
      .map_err(|_| RecordError::Unidentified(set.kind))?;
    if let Some(names) = names
      && !codec.slot(names).is_some_and(|slot| sets[slot].is_some())
    {
      return Err(RecordError::Unresolved { set: *set, names });
    }
  }
  Ok(())
}
