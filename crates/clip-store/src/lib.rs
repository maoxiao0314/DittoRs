#![forbid(unsafe_code)]

#[cfg(test)]
use tempfile as _;
use {
    argon2 as _, blake3 as _, chacha20poly1305 as _, clip_core as _, getrandom as _, jiff as _,
    rusqlite as _, thiserror as _, zeroize as _, zstd as _,
};
