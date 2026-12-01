// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (c) The Audiform2 contributors.

//! Stand-ins: a native plug-in that declares it replaces a third-party
//! VST3, VST 2 or CLAP plug-in (`af2_plugin::Info::stands_in_for`) takes
//! that plug-in's place wherever a session, a preset or the user asks for
//! it. See docs/native-plugins.md, "Stand-ins".
//!
//! - [`find`]: the stand-in for a third-party slot (by id, then by name
//!   and maker).
//! - [`translate`]: the original's settings as the stand-in's, through
//!   the plug-in's `import_foreign`.
//! - [`resolve`]: one pass over a session: third-party slots with an
//!   enabled stand-in take it, and stand-in slots whose plug-in is
//!   missing or turned off get their original back.
//!
//! The slot keeps the original as it was (`PluginData::stands_in`), so
//! saving to another program's format writes the original, the user can
//! switch back, and a session opened where the stand-in is missing opens
//! with the original.

use std::collections::BTreeMap;
use std::sync::Arc;

use af2_core::plugin::{PluginData, PREFIX};
use af2_core::{EffectSlot, Session};
use af2_plugin::host::StandsIn;
use af2_plugin::Foreign;

use crate::Lib;

/// Whether the user lets native plug-in `lib` stand in for `original`
/// (its entry in the plug-in's list). The app answers from its settings.
pub type Allowed<'a> = &'a dyn Fn(&Lib, &StandsIn) -> bool;

/// The class id (32 hex digits) of the CLAP plug-in with id `id`, as
/// AudiForm 2's plug-in host names CLAP plug-ins (`af2_vst3::clap`).
pub fn clap_cid(id: &str) -> String {
    let mut h64: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h32: u32 = 0x811c_9dc5;
    for b in id.bytes() {
        h64 ^= u64::from(b);
        h64 = h64.wrapping_mul(0x0000_0100_0000_01b3);
        h32 ^= u32::from(b);
        h32 = h32.wrapping_mul(0x0100_0193);
    }
    format!("434C4150{h64:016X}{h32:08X}")
}

/// A class id's other byte order (Windows COM order and the plain one).
fn other_order(hex: &str) -> Option<String> {
    if hex.len() != 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let b = |i: usize| &hex[2 * i..2 * i + 2];
    let order = [3, 2, 1, 0, 5, 4, 7, 6];
    let mut out: String = order.iter().map(|&i| b(i)).collect();
    out.push_str(&hex[16..]);
    Some(out)
}

/// Whether the entry's id names the slot's plug-in (`effect`: the slot's
/// `vst3:<32 hex>`).
pub fn id_matches(entry_id: &str, effect: &str) -> bool {
    let Some(hex) = effect.strip_prefix(PREFIX) else {
        return false;
    };
    let id = entry_id.trim();
    if let Some(want) = id.strip_prefix("vst3:") {
        let want = want.trim().replace(['-', ' '], "");
        return want.eq_ignore_ascii_case(hex)
            || other_order(&want).is_some_and(|o| o.eq_ignore_ascii_case(hex));
    }
    if let Some(v2) = id.strip_prefix("vst2:") {
        let v2 = v2.trim();
        // Four characters, or the same as 8 hex digits.
        let uid = if v2.len() == 4 && v2.is_ascii() {
            v2.bytes().map(|b| format!("{b:02X}")).collect::<String>()
        } else if v2.len() == 8 && v2.bytes().all(|b| b.is_ascii_hexdigit()) {
            v2.to_string()
        } else {
            return false;
        };
        return hex.len() == 32
            && hex[..8].eq_ignore_ascii_case("56535432")
            && hex[8..16].eq_ignore_ascii_case(&uid);
    }
    if let Some(c) = id.strip_prefix("clap:") {
        return !c.trim().is_empty() && clap_cid(c.trim()).eq_ignore_ascii_case(hex);
    }
    false
}

/// Whether the entry's name (and maker) names the slot's plug-in: case
/// blind; an unknown maker on either side matches any.
pub fn name_matches(e: &StandsIn, name: &str, vendor: &str) -> bool {
    let (name, vendor) = (name.trim(), vendor.trim());
    !e.name.is_empty()
        && e.name.eq_ignore_ascii_case(name)
        && (e.vendor.is_empty() || vendor.is_empty() || e.vendor.eq_ignore_ascii_case(vendor))
}

/// The entry of `lib`'s list that names a slot's plug-in (`effect`, with
/// its name and maker), if any: an id match first, then a name match.
pub fn entry_for<'a>(lib: &'a Lib, effect: &str, name: &str, vendor: &str) -> Option<&'a StandsIn> {
    let list = &lib.info().stands_in;
    list.iter()
        .find(|e| !e.id.is_empty() && id_matches(&e.id, effect))
        .or_else(|| list.iter().find(|e| name_matches(e, name, vendor)))
}

/// The stand-in for a third-party slot of plug-in `effect` (with its name
/// and maker) among `libs`, that the user allows: one that names it by id
/// wins over one that names it by name.
pub fn find(
    effect: &str,
    name: &str,
    vendor: &str,
    libs: &[Arc<Lib>],
    allowed: Allowed<'_>,
) -> Option<(Arc<Lib>, StandsIn)> {
    if !effect.starts_with(PREFIX) {
        return None;
    }
    let by_id = libs.iter().find_map(|l| {
        l.info()
            .stands_in
            .iter()
            .find(|e| !e.id.is_empty() && id_matches(&e.id, effect) && allowed(l, e))
            .map(|e| (l.clone(), e.clone()))
    });
    by_id.or_else(|| {
        libs.iter().find_map(|l| {
            l.info()
                .stands_in
                .iter()
                .find(|e| name_matches(e, name, vendor) && allowed(l, e))
                .map(|e| (l.clone(), e.clone()))
        })
    })
}

/// The original's settings (`d`, of plug-in `effect`) as stand-in
/// `lib`'s slot settings, through its `import_foreign`. None when it
/// declines (the original then stays).
pub fn translate(lib: &Lib, effect: &str, d: &PluginData) -> Option<PluginData> {
    let params: BTreeMap<u32, f64> = d.pairs().into_iter().collect();
    let state = d
        .state
        .as_deref()
        .map(|s| crate::base64::decode(s).unwrap_or_default());
    let imported = lib.loaded.import_foreign(&Foreign {
        id: effect,
        name: &d.name,
        vendor: &d.vendor,
        state: state.as_deref(),
        params: &params,
    })?;
    let mut out = crate::fresh_data(lib);
    for (id, v) in imported.params {
        if let Some(p) = lib.info().param(id) {
            out.set_param(id, p.normalize(v));
        }
    }
    out.state = imported.state.map(|s| crate::base64::encode(&s));
    Some(out)
}

/// Gives a third-party slot its stand-in, when one is loaded, allowed and
/// takes the original's settings. True when it did.
pub fn swap(slot: &mut EffectSlot, libs: &[Arc<Lib>], allowed: Allowed<'_>) -> bool {
    if !slot.may_take_stand_in() {
        return false;
    }
    let d = slot.plugin_data();
    let Some((lib, _)) = find(&slot.effect, &d.name, &d.vendor, libs, allowed) else {
        return false;
    };
    let Some(mine) = translate(&lib, &slot.effect, &d) else {
        return false;
    };
    slot.use_stand_in(&crate::effect_id(lib.id()), mine);
    true
}

/// Gives a stand-in's slot its original back when its plug-in is not
/// loaded, or the user turned this stand-in off. True when it did.
pub fn restore_if_unavailable(
    slot: &mut EffectSlot,
    libs: &[Arc<Lib>],
    allowed: Allowed<'_>,
) -> bool {
    let Some(o) = slot.stand_in_original() else {
        return false;
    };
    let id = crate::id_of(&slot.effect).unwrap_or_default();
    let keep = libs.iter().find(|l| l.id() == id).is_some_and(|l| {
        // A plug-in that no longer lists the original keeps its slot (the
        // user's settings in it are worth more than a guess).
        entry_for(l, &o.effect, &o.name, &o.vendor).is_none_or(|e| allowed(l, e))
    });
    !keep && slot.use_original(false)
}

/// What [`resolve`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    /// Third-party slots that took their stand-in.
    pub swapped: usize,
    /// Stand-in slots that got their original back.
    pub restored: usize,
}

impl Resolved {
    pub fn any(&self) -> bool {
        self.swapped + self.restored > 0
    }
}

/// One slot: its original back if its stand-in is unavailable, else its
/// stand-in if it has one now.
pub fn resolve_slot(
    slot: &mut EffectSlot,
    libs: &[Arc<Lib>],
    allowed: Allowed<'_>,
    r: &mut Resolved,
) {
    if restore_if_unavailable(slot, libs, allowed) {
        r.restored += 1;
    } else if swap(slot, libs, allowed) {
        r.swapped += 1;
    }
}

/// Every slot of a chain (see [`resolve_slot`]).
pub fn resolve_chain(
    chain: &mut [EffectSlot],
    libs: &[Arc<Lib>],
    allowed: Allowed<'_>,
) -> Resolved {
    let mut r = Resolved::default();
    for s in chain {
        resolve_slot(s, libs, allowed, &mut r);
    }
    r
}

/// Every slot of a session (see [`resolve_slot`]). Cheap when nothing
/// needs doing: slots that are neither third-party nor stand-ins are not
/// read.
pub fn resolve(session: &mut Session, libs: &[Arc<Lib>], allowed: Allowed<'_>) -> Resolved {
    let mut r = Resolved::default();
    let any_stand_in = libs.iter().any(|l| !l.info().stands_in.is_empty());
    session.for_each_slot_mut(|s| {
        if s.effect.starts_with(PREFIX) && !any_stand_in {
            return;
        }
        if s.effect.starts_with(PREFIX) || crate::is_native(&s.effect) {
            resolve_slot(s, libs, allowed, &mut r);
        }
    });
    r
}

/// Allows every stand-in (no settings).
pub fn allow_all(_: &Lib, _: &StandsIn) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_match_in_every_form() {
        let fx = "vst3:00112233445566778899AABBCCDDEEFF";
        assert!(id_matches("vst3:00112233445566778899aabbccddeeff", fx));
        // The other byte order (COM on Windows).
        assert!(id_matches("vst3:33221100554477668899AABBCCDDEEFF", fx));
        assert!(!id_matches("vst3:00112233445566778899AABBCCDDEE00", fx));
        // VST 2: "56535432", then the unique id.
        let v2 = "vst3:565354324142434400000000DEADBEEF";
        assert!(id_matches("vst2:ABCD", v2));
        assert!(id_matches("vst2:41424344", v2));
        assert!(!id_matches("vst2:ABCE", v2));
        let c = format!("vst3:{}", clap_cid("org.example.verb"));
        assert!(id_matches("clap:org.example.verb", &c));
        assert!(!id_matches("clap:org.example.verb2", &c));
        assert!(!id_matches(
            "clap:org.example.verb",
            "native:org.example.verb"
        ));
        assert!(!id_matches("", fx));
        let e = StandsIn {
            id: String::new(),
            name: "Old Echo".into(),
            vendor: "Nobody Audio".into(),
        };
        assert!(name_matches(&e, " old echo ", "NOBODY AUDIO"));
        assert!(name_matches(&e, "Old Echo", ""));
        assert!(!name_matches(&e, "Old Echo", "Someone Else"));
        assert!(!name_matches(&e, "Old Echo 2", "Nobody Audio"));
    }
}
