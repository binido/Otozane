//! Native macOS Audio Unit (AUv2) audio effect hosting.
//!
//! Supported AU variants:
//! - AUv2 audio effects (`kAudioUnitType_Effect`, FourCC `aufx`) registered in
//!   the macOS `AudioComponent` registry that support 48 kHz mono or stereo
//!   in-place/render-callback audio I/O and report at most 1 second of latency.
//!
//! Explicitly excluded variants:
//! - AUv3 app extensions (`kAudioComponentFlag_IsV3AudioUnit`) and components
//!   requiring asynchronous instantiation (`kAudioComponentFlag_RequiresAsyncInstantiation`).
//! - Instruments (`aumu`), music effects requiring MIDI (`aumf`), generators
//!   (`augn`), mixers (`aumx`), output units (`auou`), format converters (`aufc`),
//!   panners (`aupn`), offline effects (`auol`), and remote units (`aur*`).
//! - Non-macOS targets: discovery returns no components and instantiation
//!   returns an error, while `PluginFormat::Au` profiles remain serializable.

#[cfg(target_os = "macos")]
mod audio;
#[cfg(target_os = "macos")]
mod macos;

use crate::Instance;
use otozane_core::config::PluginRef;
use otozane_core::protocol::PluginInfo;
use std::collections::BTreeMap;

/// Maximum latency accepted from an Audio Unit (1 second at 48 kHz).
pub(crate) const MAX_LATENCY_FRAMES: usize = 48_000;

/// Encodes an `(type, subType, manufacturer)` `AudioComponentDescription` tuple
/// as a canonical lowercase hex string `tttttttt:ssssssss:mmmmmmmm`.
pub fn format_component_uid(component_type: u32, sub_type: u32, manufacturer: u32) -> String {
    format!("{component_type:08x}:{sub_type:08x}:{manufacturer:08x}")
}

/// Parses a component UID encoded as `tttttttt:ssssssss:mmmmmmmm` (8 hex digits
/// per field) or `type:subType:manu` (4-byte ASCII FourCC per field).
pub fn parse_component_uid(uid: &str) -> Result<(u32, u32, u32), String> {
    let mut parts = uid.split(':');
    let (Some(a), Some(b), Some(c), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(format!("invalid Audio Unit component UID '{uid}'"));
    };
    Ok((
        parse_fourcc_or_hex(a).ok_or_else(|| format!("invalid AU component type '{a}'"))?,
        parse_fourcc_or_hex(b).ok_or_else(|| format!("invalid AU component subtype '{b}'"))?,
        parse_fourcc_or_hex(c)
            .ok_or_else(|| format!("invalid AU component manufacturer '{c}'"))?,
    ))
}

fn parse_fourcc_or_hex(part: &str) -> Option<u32> {
    if part.len() == 8 && part.bytes().all(|b| b.is_ascii_hexdigit()) {
        return u32::from_str_radix(part, 16).ok();
    }
    let bytes = part.as_bytes();
    if bytes.len() == 4 {
        return Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
    }
    None
}

/// Enumerates registered AUv2 effect component UIDs from the system registry
/// without instantiating plugin code.
pub fn enumerate_components() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        macos::enumerate_components()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

/// Validates a single AU component UID in the isolated scanner helper process.
pub fn scan(target: &str) -> Result<Vec<PluginInfo>, String> {
    #[cfg(target_os = "macos")]
    {
        macos::scan(target)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = target;
        Err("Audio Unit plugins are only supported on macOS".into())
    }
}

pub fn instantiate(
    plugin: &PluginRef,
    state: Option<&[u8]>,
    params: &BTreeMap<String, f32>,
    sample_rate: f32,
    channels: usize,
    max_block: usize,
) -> Result<Instance, String> {
    #[cfg(target_os = "macos")]
    {
        macos::instantiate(plugin, state, params, sample_rate, channels, max_block)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (plugin, state, params, sample_rate, channels, max_block);
        Err("Audio Unit plugins are only supported on macOS".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_uid_roundtrips_hex_and_accepts_fourcc() {
        let aufx = u32::from_be_bytes(*b"aufx");
        let dely = u32::from_be_bytes(*b"dely");
        let appl = u32::from_be_bytes(*b"appl");
        let encoded = format_component_uid(aufx, dely, appl);
        assert_eq!(encoded, "61756678:64656c79:6170706c");
        assert_eq!(parse_component_uid(&encoded).unwrap(), (aufx, dely, appl));
        assert_eq!(
            parse_component_uid("aufx:dely:appl").unwrap(),
            (aufx, dely, appl)
        );
        assert!(parse_component_uid("bad").is_err());
        assert!(parse_component_uid("aufx:dely").is_err());
        assert!(parse_component_uid("aufx:dely:appl:extra").is_err());
    }
}
