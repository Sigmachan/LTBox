//! Install an English translator into `ltbox_core::i18n` so backend `tr(key)`
//! calls emit readable log lines instead of raw keys. The table is the same
//! `en.json` the GUI ships, vendored into this crate so the TUI has no
//! dependency on `ltbox-gui`.

use std::collections::HashMap;
use std::sync::OnceLock;

static EN: OnceLock<HashMap<String, String>> = OnceLock::new();

pub fn install() {
    let map = EN.get_or_init(|| {
        serde_json::from_str::<HashMap<String, String>>(include_str!("../lang/en.json"))
            .unwrap_or_default()
    });
    // `{placeholder}` substitution is the caller's job (via `tr_args!`); plain
    // `tr()` returns the template verbatim, which is what the backend expects.
    ltbox_core::i18n::set_translator(move |k| map.get(k).cloned().unwrap_or_else(|| k.to_string()));
}
