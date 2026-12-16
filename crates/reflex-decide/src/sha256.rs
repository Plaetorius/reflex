//! SHA-256 through the operating system: CommonCrypto's streaming
//! `CC_SHA256_Init`, `CC_SHA256_Update` and `CC_SHA256_Final` from
//! libSystem, which every macOS process already links.
//!
//! A vetted system implementation rather than our own, and no new crate (an
//! offline crate addition re-resolved unrelated packages in the shared lock
//! file). It is used only to verify model files against pinned checksums.
//!
//! macOS is the only target (D1). Elsewhere the crate still compiles, but
//! hashing fails closed: [`Sha256::finish`] returns no digest, so a model
//! file can never pass verification there.

use std::io::Read;
use std::path::Path;

#[cfg(target_os = "macos")]
mod sys {
    use std::os::raw::{c_int, c_void};

    /// `CC_SHA256_CTX` from `<CommonCrypto/CommonDigest.h>`: `CC_LONG
    /// count[2]; CC_LONG hash[8]; CC_LONG wbuf[16];` with `CC_LONG` a
    /// 32-bit unsigned integer.
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct CcSha256Ctx {
        count: [u32; 2],
        hash: [u32; 8],
        wbuf: [u32; 16],
    }

    impl CcSha256Ctx {
        pub const ZERO: CcSha256Ctx = CcSha256Ctx {
            count: [0; 2],
            hash: [0; 8],
            wbuf: [0; 16],
        };
    }

    #[link(name = "System", kind = "dylib")]
    extern "C" {
        pub fn CC_SHA256_Init(c: *mut CcSha256Ctx) -> c_int;
        pub fn CC_SHA256_Update(c: *mut CcSha256Ctx, data: *const c_void, len: u32) -> c_int;
        pub fn CC_SHA256_Final(md: *mut u8, c: *mut CcSha256Ctx) -> c_int;
    }
}

/// A streaming SHA-256 hasher.
#[derive(Clone)]
pub struct Sha256 {
    #[cfg(target_os = "macos")]
    ctx: sys::CcSha256Ctx,
}

impl std::fmt::Debug for Sha256 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sha256")
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_os = "macos")]
impl Sha256 {
    /// A fresh hasher.
    pub fn new() -> Self {
        let mut ctx = sys::CcSha256Ctx::ZERO;
        // SAFETY: `ctx` is a live, properly aligned `CC_SHA256_CTX` with the
        // C layout (`repr(C)`, 26 32-bit words); Init only writes into it.
        // It always returns 1.
        unsafe { sys::CC_SHA256_Init(&mut ctx) };
        Sha256 { ctx }
    }

    /// Feeds `data`.
    pub fn update(&mut self, data: &[u8]) {
        // The length parameter is 32-bit: feed at most 1 GiB per call.
        for chunk in data.chunks(1 << 30) {
            // SAFETY: `self.ctx` was initialized by Init in `new`; `chunk`
            // is a valid slice of `chunk.len()` readable bytes, and that
            // length fits in a u32 (at most 2^30). Update reads the bytes
            // and writes only into the context.
            unsafe {
                sys::CC_SHA256_Update(&mut self.ctx, chunk.as_ptr().cast(), chunk.len() as u32)
            };
        }
    }

    /// The digest. `None` only where no system implementation exists.
    pub fn finish(mut self) -> Option<[u8; 32]> {
        let mut out = [0u8; 32];
        // SAFETY: `out` is 32 writable bytes, `CC_SHA256_DIGEST_LENGTH`;
        // `self.ctx` is initialized and owned, and is not used afterwards.
        unsafe { sys::CC_SHA256_Final(out.as_mut_ptr(), &mut self.ctx) };
        Some(out)
    }
}

#[cfg(not(target_os = "macos"))]
impl Sha256 {
    /// A hasher that fails closed: there is no system implementation here.
    pub fn new() -> Self {
        Sha256 {}
    }

    /// Ignores `data`.
    pub fn update(&mut self, _data: &[u8]) {}

    /// Always `None`: no digest without a system implementation.
    pub fn finish(self) -> Option<[u8; 32]> {
        None
    }
}

/// Lower-case hexadecimal of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unsupported() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "no system SHA-256 on this platform",
    )
}

/// SHA-256 of `data`, as lower-case hexadecimal. `None` where no system
/// implementation exists.
pub fn sha256_hex(data: &[u8]) -> Option<String> {
    let mut h = Sha256::new();
    h.update(data);
    h.finish().map(|d| hex(&d))
}

/// SHA-256 of a file and its length in bytes, read in 4 MiB chunks.
pub fn sha256_file(path: &Path) -> std::io::Result<(String, u64)> {
    let mut file = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 4 << 20];
    let mut len = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        len += n as u64;
        h.update(&buf[..n]);
    }
    let digest = h.finish().ok_or_else(unsupported)?;
    Ok((hex(&digest), len))
}

#[cfg(test)]
#[cfg(target_os = "macos")]
mod tests {
    use super::*;

    fn sha256_hex(data: &[u8]) -> String {
        super::sha256_hex(data).unwrap()
    }

    #[test]
    fn fips_180_4_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            sha256_hex(&vec![b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn streaming_matches_one_shot_at_every_split() {
        let data: Vec<u8> = (0..300u32).map(|i| (i * 7 + 3) as u8).collect();
        let want = sha256_hex(&data);
        for split in 0..data.len() {
            let mut h = Sha256::new();
            h.update(&data[..split]);
            h.update(&data[split..]);
            assert_eq!(hex(&h.finish().unwrap()), want, "split {split}");
        }
        // Lengths around the padding boundary.
        for n in 50..=70 {
            let mut h = Sha256::new();
            for b in &data[..n] {
                h.update(std::slice::from_ref(b));
            }
            assert_eq!(hex(&h.finish().unwrap()), sha256_hex(&data[..n]), "len {n}");
        }
    }

    #[test]
    fn a_file_hashes_like_its_bytes() {
        let path = std::env::temp_dir().join(format!("reflex-decide-sha-{}", std::process::id()));
        let data: Vec<u8> = (0..(5u32 << 20)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        let (sha, len) = sha256_file(&path).unwrap();
        assert_eq!(len, data.len() as u64);
        assert_eq!(sha, sha256_hex(&data));
        std::fs::remove_file(path).unwrap();
    }
}
