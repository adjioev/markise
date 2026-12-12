//! Linux/FreeBSD system fonts without fontconfig (ADR 0005 §4.6, T6): the platform font folders
//! are scanned by fontique's path loader (each file memory-mapped when a face of it is first
//! used, as fontique's platform backends do), and the generic families and per-script fallbacks
//! that fontconfig would answer come from explicit tables ([`crate::script_fallback`]).
//!
//! The `fontconfig` crate feature replaces this with fontique's fontconfig backend.

use std::path::PathBuf;

use parley::fontique::{Collection, FallbackKey, FamilyId, GenericFamily, Script};

use crate::script_fallback::{self, LINUX_EMOJI, LINUX_MATH, LINUX_MONO, LINUX_SANS, LINUX_SERIF};

/// Loads the fonts of `dirs` into `collection` and sets its generic families and script
/// fallbacks from the tables.
pub(crate) fn load(collection: &mut Collection, dirs: &[PathBuf]) {
    collection.load_fonts_from_paths(dirs);
    set_generic_families(collection);
    set_script_fallbacks(collection);
}

/// Ids of the families of `names` present in `collection`, in order.
fn installed(collection: &mut Collection, names: &[&str]) -> Vec<FamilyId> {
    names.iter().filter_map(|n| collection.family_id(n)).collect()
}

fn set_generic_families(collection: &mut Collection) {
    let sans = installed(collection, LINUX_SANS);
    let table: [(GenericFamily, Vec<FamilyId>); 9] = [
        (GenericFamily::SansSerif, sans.clone()),
        (GenericFamily::SystemUi, sans.clone()),
        (GenericFamily::UiSansSerif, sans),
        (GenericFamily::Serif, installed(collection, LINUX_SERIF)),
        (GenericFamily::UiSerif, installed(collection, LINUX_SERIF)),
        (GenericFamily::Monospace, installed(collection, LINUX_MONO)),
        (GenericFamily::UiMonospace, installed(collection, LINUX_MONO)),
        (GenericFamily::Emoji, installed(collection, LINUX_EMOJI)),
        (GenericFamily::Math, installed(collection, LINUX_MATH)),
    ];
    for (generic, ids) in table {
        if !ids.is_empty() {
            collection.set_generic_families(generic, ids.into_iter());
        }
    }
}

fn set_script_fallbacks(collection: &mut Collection) {
    for row in script_fallback::linux_table() {
        let ids = installed(collection, row.families);
        if !ids.is_empty() {
            let key = FallbackKey::from(Script::from_bytes(row.script));
            collection.set_fallbacks(key, ids.into_iter());
        }
    }
}
