//! Minimal C ABI definitions for LV2 core, URID, State, and Options.

use std::ffi::{c_char, c_void};

pub type Lv2Handle = *mut c_void;
pub type Lv2Urid = u32;
pub type Lv2UridMapHandle = *mut c_void;
pub type Lv2UridUnmapHandle = *mut c_void;
pub type Lv2StateHandle = *mut c_void;
pub type Lv2StateStatus = i32;

pub const LV2_STATE_SUCCESS: Lv2StateStatus = 0;
pub const LV2_STATE_ERR_BAD_FLAGS: Lv2StateStatus = 3;
pub const LV2_STATE_ERR_NO_PROPERTY: Lv2StateStatus = 5;

pub const LV2_STATE_IS_POD: u32 = 1;
pub const LV2_STATE_IS_PORTABLE: u32 = 2;

pub const LV2_OPTIONS_INSTANCE: u32 = 0;

#[repr(C)]
pub struct Lv2Feature {
    pub uri: *const c_char,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct Lv2Descriptor {
    pub uri: *const c_char,
    pub instantiate: Option<
        unsafe extern "C" fn(
            descriptor: *const Lv2Descriptor,
            sample_rate: f64,
            bundle_path: *const c_char,
            features: *const *const Lv2Feature,
        ) -> Lv2Handle,
    >,
    pub connect_port:
        Option<unsafe extern "C" fn(instance: Lv2Handle, port: u32, data: *mut c_void)>,
    pub activate: Option<unsafe extern "C" fn(instance: Lv2Handle)>,
    pub run: Option<unsafe extern "C" fn(instance: Lv2Handle, sample_count: u32)>,
    pub deactivate: Option<unsafe extern "C" fn(instance: Lv2Handle)>,
    pub cleanup: Option<unsafe extern "C" fn(instance: Lv2Handle)>,
    pub extension_data: Option<unsafe extern "C" fn(uri: *const c_char) -> *const c_void>,
}

#[repr(C)]
pub struct Lv2UridMap {
    pub handle: Lv2UridMapHandle,
    pub map: unsafe extern "C" fn(handle: Lv2UridMapHandle, uri: *const c_char) -> Lv2Urid,
}

#[repr(C)]
pub struct Lv2UridUnmap {
    pub handle: Lv2UridUnmapHandle,
    pub unmap: unsafe extern "C" fn(handle: Lv2UridUnmapHandle, urid: Lv2Urid) -> *const c_char,
}

pub type Lv2StateStoreFn = unsafe extern "C" fn(
    handle: Lv2StateHandle,
    key: u32,
    value: *const c_void,
    size: usize,
    type_: u32,
    flags: u32,
) -> Lv2StateStatus;

pub type Lv2StateRetrieveFn = unsafe extern "C" fn(
    handle: Lv2StateHandle,
    key: u32,
    size: *mut usize,
    type_: *mut u32,
    flags: *mut u32,
) -> *const c_void;

#[repr(C)]
pub struct Lv2StateInterface {
    pub save: Option<
        unsafe extern "C" fn(
            instance: Lv2Handle,
            store: Lv2StateStoreFn,
            handle: Lv2StateHandle,
            flags: u32,
            features: *const *const Lv2Feature,
        ) -> Lv2StateStatus,
    >,
    pub restore: Option<
        unsafe extern "C" fn(
            instance: Lv2Handle,
            retrieve: Lv2StateRetrieveFn,
            handle: Lv2StateHandle,
            flags: u32,
            features: *const *const Lv2Feature,
        ) -> Lv2StateStatus,
    >,
}

#[repr(C)]
pub struct Lv2OptionsOption {
    pub context: u32,
    pub subject: u32,
    pub key: u32,
    pub size: u32,
    pub type_: u32,
    pub value: *const c_void,
}
