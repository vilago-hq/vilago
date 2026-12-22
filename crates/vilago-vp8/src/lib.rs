//! Fixed 384×384 I420 in, one VP8 frame per tick at 10 Hz out.
//! Only tests need to decode the locally generated fixtures.
use anyhow::{ensure, Context as _, Result};
use std::{ffi::c_void, ptr::NonNull};

unsafe extern "C" {
    fn call_vp8_encoder() -> *mut c_void;
    fn call_vp8_free(ctx: *mut c_void);
    fn call_vp8_encode(
        ctx: *mut c_void,
        pixels: *mut u8,
        size: usize,
        tick: u32,
        out: *mut u8,
        capacity: usize,
    ) -> usize;
    #[cfg(feature = "decode-tests")]
    fn call_vp8_decoder() -> *mut c_void;
    #[cfg(feature = "decode-tests")]
    fn call_vp8_decode(
        ctx: *mut c_void,
        packet: *const u8,
        len: usize,
        out: *mut u8,
        capacity: usize,
    ) -> i32;
}

struct Codec(NonNull<c_void>);

impl Drop for Codec {
    fn drop(&mut self) {
        // SAFETY: Only constructed from a successful init, uniquely owned.
        unsafe { call_vp8_free(self.0.as_ptr()) }
    }
}

pub struct Encoder {
    codec: Codec,
    tick: u32,
}

impl Encoder {
    pub fn new() -> Result<Self> {
        // SAFETY: The shim returns an owned context or null.
        let ptr = NonNull::new(unsafe { call_vp8_encoder() }).context("initializing VP8")?;
        Ok(Self {
            codec: Codec(ptr),
            tick: 0,
        })
    }

    /// Start with a keyframe and force another every ten frames.
    pub fn encode(&mut self, pixels: &mut [u8]) -> Result<Vec<u8>> {
        let mut out = vec![0; 256 * 1024];
        // SAFETY: Both buffers are exclusively borrowed for this call.
        // The shim checks the lengths and copies before either borrow ends.
        let len = unsafe {
            call_vp8_encode(
                self.codec.0.as_ptr(),
                pixels.as_mut_ptr(),
                pixels.len(),
                self.tick,
                out.as_mut_ptr(),
                out.len(),
            )
        };
        ensure!(len != 0, "encoding VP8 frame {}", self.tick);
        self.tick += 1;
        out.truncate(len);
        Ok(out)
    }
}

#[cfg(feature = "decode-tests")]
pub struct Decoder {
    codec: Codec,
}

#[cfg(feature = "decode-tests")]
impl Decoder {
    pub fn new() -> Result<Self> {
        // SAFETY: As for the encoder.
        let ptr =
            NonNull::new(unsafe { call_vp8_decoder() }).context("initializing VP8 decoder")?;
        Ok(Self { codec: Codec(ptr) })
    }
    pub fn decode(&mut self, packet: &[u8]) -> Result<Vec<u8>> {
        let mut out = vec![0; 384 * 384 * 3 / 2];
        // SAFETY: The shim checks capacity and copies the three decoded
        // planes into the provided buffer before returning.
        let ok = unsafe {
            call_vp8_decode(
                self.codec.0.as_ptr(),
                packet.as_ptr(),
                packet.len(),
                out.as_mut_ptr(),
                out.len(),
            )
        };
        ensure!(ok == 1, "decoding VP8");
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
