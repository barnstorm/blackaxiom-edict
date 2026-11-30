//! Versioned C ABI for EDICT (Addendum 01 §E12.1 ED-A024, ED-AT-34).
//! Opaque handles, fixed-width status codes, library-owned output buffers, panic-safe boundary.

use crate::{Content, World, WorldConfig};
use nexus::{json, ErrorCode, Intent, NexusError, Result};
use std::panic::{catch_unwind, AssertUnwindSafe};

pub const EDICT_ABI_VERSION: u32 = 1;
pub const EDICT_OK: i32 = 0;
pub const EDICT_INVALID_ARGUMENT: i32 = 1;
pub const EDICT_INTERNAL_ERROR: i32 = 99;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EdictView {
    pub data: *const u8,
    pub len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct EdictBuffer {
    pub data: *mut u8,
    pub len: usize,
}

impl EdictBuffer {
    fn empty() -> Self {
        EdictBuffer { data: std::ptr::null_mut(), len: 0 }
    }
    fn from_string(s: String) -> Self {
        let mut b = s.into_bytes().into_boxed_slice();
        let len = b.len();
        let data = b.as_mut_ptr();
        std::mem::forget(b);
        EdictBuffer { data, len }
    }
}

pub struct EdictWorld {
    pub inner: World,
}

unsafe fn view_bytes<'a>(v: EdictView) -> std::result::Result<&'a [u8], i32> {
    if v.data.is_null() && v.len != 0 {
        return Err(EDICT_INVALID_ARGUMENT);
    }
    Ok(if v.len == 0 { &[] } else { std::slice::from_raw_parts(v.data, v.len) })
}

#[no_mangle]
pub extern "C" fn edict_abi_version() -> u32 {
    EDICT_ABI_VERSION
}

#[no_mangle]
pub unsafe extern "C" fn edict_create(config: EdictView, out: *mut *mut EdictWorld) -> i32 {
    if out.is_null() {
        return EDICT_INVALID_ARGUMENT;
    }
    *out = std::ptr::null_mut();
    let bytes = match view_bytes(config) {
        Ok(b) => b,
        Err(c) => return c,
    };
    match catch_unwind(AssertUnwindSafe(|| -> Result<EdictWorld> {
        let v = if bytes.is_empty() { nexus::Value::map([]) } else { json::parse_bytes(bytes)? };
        let id = v.get("world_id").and_then(nexus::Value::as_str).unwrap_or("world");
        let seed = v.get("seed").and_then(nexus::Value::as_int).unwrap_or(1) as u64;
        let mut content = Content::new();
        if let Some(res_list) = v.get("resources").and_then(nexus::Value::as_list) {
            for r in res_list {
                if let Some(s) = r.as_str() {
                    content.add_resource(s)?;
                }
            }
        }
        Ok(EdictWorld { inner: World::create(WorldConfig::new(id, seed), content)? })
    })) {
        Ok(Ok(w)) => {
            *out = Box::into_raw(Box::new(w));
            EDICT_OK
        }
        Ok(Err(e)) => e.code.abi_status(),
        Err(_) => EDICT_INTERNAL_ERROR,
    }
}

#[no_mangle]
pub unsafe extern "C" fn edict_submit(w: *mut EdictWorld, command: EdictView, receipt_out: *mut EdictBuffer) -> i32 {
    if w.is_null() || receipt_out.is_null() {
        return EDICT_INVALID_ARGUMENT;
    }
    *receipt_out = EdictBuffer::empty();
    let bytes = match view_bytes(command) {
        Ok(b) => b,
        Err(c) => return c,
    };
    match catch_unwind(AssertUnwindSafe(|| -> Result<String> {
        let v = json::parse_bytes(bytes)?;
        let intent = Intent::from_value(&v)?;
        let rec = (*w).inner.submit_command(&intent)?;
        Ok(json::encode(&rec.to_value()))
    })) {
        Ok(Ok(s)) => {
            *receipt_out = EdictBuffer::from_string(s);
            EDICT_OK
        }
        Ok(Err(e)) => e.code.abi_status(),
        Err(_) => EDICT_INTERNAL_ERROR,
    }
}

#[no_mangle]
pub unsafe extern "C" fn edict_step(w: *mut EdictWorld) -> i32 {
    if w.is_null() {
        return EDICT_INVALID_ARGUMENT;
    }
    match catch_unwind(AssertUnwindSafe(|| (*w).inner.step())) {
        Ok(Ok(_)) => EDICT_OK,
        Ok(Err(e)) => e.code.abi_status(),
        Err(_) => EDICT_INTERNAL_ERROR,
    }
}

#[no_mangle]
pub unsafe extern "C" fn edict_state_hash(w: *mut EdictWorld, out: *mut EdictBuffer) -> i32 {
    if w.is_null() || out.is_null() {
        return EDICT_INVALID_ARGUMENT;
    }
    *out = EdictBuffer::empty();
    match catch_unwind(AssertUnwindSafe(|| (*w).inner.state_hash())) {
        Ok(h) => {
            *out = EdictBuffer::from_string(h);
            EDICT_OK
        }
        Err(_) => EDICT_INTERNAL_ERROR,
    }
}

#[no_mangle]
pub unsafe extern "C" fn edict_checkpoint(w: *mut EdictWorld, out: *mut EdictBuffer) -> i32 {
    if w.is_null() || out.is_null() {
        return EDICT_INVALID_ARGUMENT;
    }
    *out = EdictBuffer::empty();
    match catch_unwind(AssertUnwindSafe(|| json::encode(&(*w).inner.export_checkpoint()))) {
        Ok(s) => {
            *out = EdictBuffer::from_string(s);
            EDICT_OK
        }
        Err(_) => EDICT_INTERNAL_ERROR,
    }
}

#[no_mangle]
pub unsafe extern "C" fn edict_restore(checkpoint: EdictView, out: *mut *mut EdictWorld) -> i32 {
    if out.is_null() {
        return EDICT_INVALID_ARGUMENT;
    }
    *out = std::ptr::null_mut();
    let bytes = match view_bytes(checkpoint) {
        Ok(b) => b,
        Err(c) => return c,
    };
    match catch_unwind(AssertUnwindSafe(|| -> Result<EdictWorld> {
        let cp = json::parse_bytes(bytes)?;
        let wid = cp
            .get("world_id")
            .and_then(nexus::Value::as_str)
            .ok_or_else(|| NexusError::new(ErrorCode::InvalidSchema, "missing world_id"))?;
        let seed = cp
            .get("state")
            .and_then(|s| s.get("seed"))
            .and_then(nexus::Value::as_int)
            .unwrap_or(1) as u64;
        let w = World::restore(WorldConfig::new(wid, seed), Content::new(), &cp)?;
        Ok(EdictWorld { inner: w })
    })) {
        Ok(Ok(w)) => {
            *out = Box::into_raw(Box::new(w));
            EDICT_OK
        }
        Ok(Err(e)) => e.code.abi_status(),
        Err(_) => EDICT_INTERNAL_ERROR,
    }
}

#[no_mangle]
pub unsafe extern "C" fn edict_destroy(w: *mut EdictWorld) {
    if !w.is_null() {
        drop(Box::from_raw(w));
    }
}

#[no_mangle]
pub unsafe extern "C" fn edict_buffer_free(buffer: EdictBuffer) {
    if !buffer.data.is_null() {
        let slice = std::ptr::slice_from_raw_parts_mut(buffer.data, buffer.len);
        drop(Box::from_raw(slice));
    }
}
