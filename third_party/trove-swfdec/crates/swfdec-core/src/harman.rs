//! Harman AIR SWF encryption (`fWS`/`cWS`/`zWS` signatures).
//!
//! The file layout is: `[8-byte header with lowercase sig][u32 encrypted
//! length][AES-256-CBC ciphertext (padded to 32 bytes)][32-byte wrapped
//! key]`. The AES key/IV are derived from the header and a fixed global
//! key string, matching FFDec's `HarmanSwfEncrypt`.

use aes::Aes256;
use cbc::cipher::{BlockDecryptMut, KeyIvInit};

use crate::error::{Error, Result};

const GLOBAL_KEY: &[u8] =
    b"Adobe AIR SDK (c) 2021 HARMAN Internation Industries Incorporated";

fn header_sum(header: &[u8; 8]) -> u32 {
    header.iter().map(|b| *b as u32).sum()
}

/// The wrapped 32-bit key derived from the (uppercased) header.
fn derive_key(header: &[u8; 8]) -> u32 {
    let dsum = header_sum(header);
    let dmod = (dsum as usize) % GLOBAL_KEY.len();
    let mut s = Vec::with_capacity(GLOBAL_KEY.len() + 32);
    s.extend_from_slice(&GLOBAL_KEY[dmod..]);
    s.extend_from_slice(&GLOBAL_KEY[..dmod]);
    s.extend_from_slice(b" EncryptSWF ");
    s.extend_from_slice(dsum.to_string().as_bytes());

    let mut ret: u64 = 0;
    for &c in &s {
        ret = ret.wrapping_mul(31).wrapping_add(c as u64);
    }
    (ret & 0xffff_ffff) as u32
}

/// Recovers the AES-256 key stored (obfuscated) at the end of the file.
fn unwrap_key(stored: &[u8; 32], key: u32) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, chunk) in stored.chunks_exact(4).enumerate() {
        let off = i * 4;
        let v = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let v = if off & 4 == 4 {
            v.wrapping_sub(key)
        } else {
            v.wrapping_add(key)
        };
        out[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

/// Decrypts a full Harman-encrypted SWF file into a plain SWF file
/// (uppercase signature header + original body).
pub fn decrypt_file(data: &[u8]) -> Result<Vec<u8>> {
    if data.len() < 8 + 4 + 16 + 32 {
        return Err(Error::BadData("harman file too short".into()));
    }
    let mut header = [0u8; 8];
    header.copy_from_slice(&data[..8]);
    header[0] = header[0].to_ascii_uppercase();

    let key = derive_key(&header);
    let encrypted_length = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
    let decrypted_length = encrypted_length ^ key;
    let padded_length = (decrypted_length + 0x1f) & !0x1f;

    let body_end = 12 + padded_length as usize;
    if body_end + 32 > data.len() {
        return Err(Error::BadData(format!(
            "harman body truncated: need {} bytes, have {}",
            body_end + 32,
            data.len()
        )));
    }
    let ciphertext = &data[12..body_end];
    let mut stored_key = [0u8; 32];
    stored_key.copy_from_slice(&data[body_end..body_end + 32]);
    let aes_key = unwrap_key(&stored_key, key);

    // IV = uppercase header[0..8] + encrypted length[4] + key[4], XOR the global key
    let mut iv = [0u8; 16];
    iv[..8].copy_from_slice(&header);
    iv[8..12].copy_from_slice(&encrypted_length.to_le_bytes());
    iv[12..16].copy_from_slice(&key.to_le_bytes());
    for (i, b) in iv.iter_mut().enumerate() {
        *b ^= GLOBAL_KEY[i];
    }

    let mut dec = cbc::Decryptor::<Aes256>::new((&aes_key).into(), (&iv).into());
    let mut plain = ciphertext.to_vec();
    for block in plain.chunks_exact_mut(16) {
        let blk: &mut cbc::cipher::Block<Aes256> = block.try_into().expect("16-byte block");
        dec.decrypt_block_mut(blk);
    }

    let mut out = Vec::with_capacity(8 + decrypted_length as usize);
    out.extend_from_slice(&header);
    out.extend_from_slice(&plain[..decrypted_length as usize]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbc::cipher::BlockEncryptMut;

    /// FFDec's own encrypt path re-implemented here so the round-trip can
    /// be verified without external fixtures.
    fn encrypt_file(plain: &[u8]) -> Vec<u8> {
        let header: [u8; 8] = plain[..8].try_into().unwrap();
        // FFDec derives the key from the *original* (uppercase) header,
        // then lowercases the stored signature.
        let key = derive_key(&header);
        let mut out_header = header;
        out_header[0] = out_header[0].to_ascii_lowercase();
        let body = &plain[8..];
        let decrypted_length = body.len() as u32;
        let encrypted_length = decrypted_length ^ key;
        let padded_length = ((decrypted_length + 0x1f) & !0x1f) as usize;

        let mut iv = [0u8; 16];
        iv[..8].copy_from_slice(&plain[..8]);
        iv[8..12].copy_from_slice(&encrypted_length.to_le_bytes());
        iv[12..16].copy_from_slice(&key.to_le_bytes());
        for (i, b) in iv.iter_mut().enumerate() {
            *b ^= GLOBAL_KEY[i];
        }

        // random-ish key (deterministic for the test)
        let mut aes_key = [0u8; 32];
        for (i, b) in aes_key.iter_mut().enumerate() {
            *b = (i * 37 + 11) as u8;
        }
        let mut wrapped = [0u8; 32];
        for (i, chunk) in aes_key.chunks_exact(4).enumerate() {
            let off = i * 4;
            let v = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            let v = if off & 4 == 4 {
                v.wrapping_add(key)
            } else {
                v.wrapping_sub(key)
            };
            wrapped[off..off + 4].copy_from_slice(&v.to_le_bytes());
        }

        let mut padded = body.to_vec();
        padded.resize(padded_length, 0);
        // PKCS5-style padding bytes for realism (ignored by our decryptor)
        let pad = (padded_length - body.len()) as u8;
        for b in padded[body.len()..].iter_mut() {
            *b = pad;
        }

        let mut enc = cbc::Encryptor::<Aes256>::new((&aes_key).into(), (&iv).into());
        for block in padded.chunks_exact_mut(16) {
            let blk: &mut cbc::cipher::Block<Aes256> = block.try_into().expect("16-byte block");
            enc.encrypt_block_mut(blk);
        }

        let mut out = Vec::new();
        out.extend_from_slice(&out_header);
        out.extend_from_slice(&encrypted_length.to_le_bytes());
        out.extend_from_slice(&padded);
        out.extend_from_slice(&wrapped);
        out
    }

    #[test]
    fn harman_roundtrip() {
        // a plausible CWS header + zlib-ish body
        let mut plain = vec![b'C', b'W', b'S', 32];
        plain.extend_from_slice(&1000u32.to_le_bytes());
        plain.extend(std::iter::repeat_n(0x5au8, 1234));

        let encrypted = encrypt_file(&plain);
        assert_eq!(encrypted[0], b'c');
        let decrypted = decrypt_file(&encrypted).unwrap();
        assert_eq!(decrypted, plain);
    }

    #[test]
    fn derive_key_is_stable() {
        let header = [b'F', b'W', b'S', 32, 0x12, 0x34, 0x56, 0x78];
        let k1 = derive_key(&header);
        let k2 = derive_key(&header);
        assert_eq!(k1, k2);
    }
}
