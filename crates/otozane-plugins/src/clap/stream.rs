use clap_sys::plugin::clap_plugin;
use clap_sys::stream::{clap_istream, clap_ostream};
use std::ffi::c_void;

const MAX_STATE: usize = 256 * 1024;

pub(super) fn load(
    load: unsafe extern "C" fn(*const clap_plugin, *const clap_istream) -> bool,
    plugin: &clap_plugin,
    bytes: &[u8],
) -> Result<(), String> {
    if bytes.len() > MAX_STATE {
        return Err("CLAP state exceeds 256 KiB".into());
    }
    let mut remaining = bytes;
    let stream = clap_istream {
        ctx: std::ptr::from_mut(&mut remaining).cast(),
        read: Some(read),
    };
    // SAFETY: the plugin is on its main thread; the stream and slice outlive the call.
    if unsafe { load(plugin, &stream) } {
        Ok(())
    } else {
        Err("CLAP state restore failed".into())
    }
}

pub(super) fn save(
    save: unsafe extern "C" fn(*const clap_plugin, *const clap_ostream) -> bool,
    plugin: &clap_plugin,
) -> Result<Vec<u8>, String> {
    let mut state = StateWriter {
        bytes: Vec::new(),
        failed: false,
    };
    let stream = clap_ostream {
        ctx: std::ptr::from_mut(&mut state).cast(),
        write: Some(write),
    };
    // SAFETY: the plugin is on its main thread; the stream and writer outlive the call.
    if unsafe { save(plugin, &stream) } && !state.failed {
        Ok(state.bytes)
    } else {
        Err("CLAP state save failed or exceeds 256 KiB".into())
    }
}

struct StateWriter {
    bytes: Vec<u8>,
    failed: bool,
}

unsafe extern "C" fn read(stream: *const clap_istream, buffer: *mut c_void, len: u64) -> i64 {
    // SAFETY: load installed this cursor. The plugin may only call during load.
    let remaining = unsafe { &mut *(*stream).ctx.cast::<&[u8]>() };
    let len = len.min(remaining.len() as u64) as usize;
    if len == 0 {
        return 0;
    }
    if buffer.is_null() {
        return -1;
    }
    let (data, rest) = remaining.split_at(len);
    // SAFETY: the plugin supplies a writable destination of at least len bytes.
    unsafe { data.as_ptr().copy_to_nonoverlapping(buffer.cast(), len) };
    *remaining = rest;
    len as i64
}

unsafe extern "C" fn write(stream: *const clap_ostream, buffer: *const c_void, len: u64) -> i64 {
    // SAFETY: save installed this writer. The plugin may only call during save.
    let state = unsafe { &mut *(*stream).ctx.cast::<StateWriter>() };
    if len == 0 {
        return 0;
    }
    if buffer.is_null() || len > (MAX_STATE - state.bytes.len()) as u64 {
        state.failed = true;
        return -1;
    }
    // SAFETY: the plugin supplies a readable buffer of len bytes for this call.
    let data = unsafe { std::slice::from_raw_parts(buffer.cast(), len as usize) };
    state.bytes.extend_from_slice(data);
    len as i64
}
