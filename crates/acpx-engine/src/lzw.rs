//! `acp` payload decompression for ACPX (Escude) archives.
//!
//! Every *non-image* member of an `ESC-ARC2` archive (scripts, `LSF` sprite
//! descriptions, CSV/text tables) is stored as a small header followed by a
//! byte-oriented LZW code stream. Images (PNG) and audio (OGG) are stored
//! verbatim, so a member is only compressed when it starts with the `acp`
//! magic:
//!
//! ```text
//! offset 0  : "acp\0"                  magic
//! offset 4  : u32 big-endian           decompressed length in bytes
//! offset 8  : bit stream               LZW tokens, MSB first
//! ```
//!
//! The token stream is the arcade-era "LZW with in-stream control tokens"
//! dialect, *not* GIF/TIFF LZW:
//!
//! * tokens are `9` bits wide and the width grows by one per `0x101` token,
//! * `0x100` = end of stream, `0x101` = widen token, `0x102` = reset,
//! * `0x000..=0x0FF` = literal byte,
//! * `0x103..` = back reference: index `token - 0x103` into the dictionary.
//!
//! The dictionary does *not* store strings. Each entry stores the output
//! offset at which the corresponding sequence started, and the length of
//! entry `i` is `dict[i + 1] - dict[i] + 1` — i.e. the length is implied by
//! where the *next* entry began. Because of that, a reference is decoded by
//! copying already produced output, which also makes overlapping
//! (run-length) references work.
//!
//! Evidence: `haison.exe` reads tables with the `ESC-ARC2` key stream but
//! contains no decompressor for member payloads; the payload format is
//! documented by the CRASS `ESCARC` notes (per-member `acp` header,
//! "lzw code stream, bit stream"), by the Bincude format notes (big-endian
//! bit stream) and by the reference decoder shipped with EscudeEditor
//! (token semantics above). Verified against this install: `haison.bin`
//! decompresses to the engine's own C sources, `bg.bin` `*.lsf` members to
//! `LSF\0` sprite tables and `script.bin` members to `@mess:__` / `@code:__`
//! script pools.

use anyhow::{bail, Result};

/// Magic of a compressed archive member.
pub const ACP_MAGIC: &[u8; 4] = b"acp\0";

/// End-of-stream token.
const TOKEN_END: u32 = 0x100;
/// "Increase token width" token.
const TOKEN_WIDEN: u32 = 0x101;
/// "Reset the dictionary" token.
const TOKEN_RESET: u32 = 0x102;
/// First back-reference token.
const TOKEN_FIRST_REF: u32 = 0x103;
/// Initial token width in bits.
const INITIAL_WIDTH: u32 = 9;
/// Highest token width the engine accepts.
const MAX_WIDTH: u32 = 24;
/// Size of the offset dictionary used by the reference decoder.
const DICT_LEN: usize = 0x8900;

/// True when `data` is an `acp` compressed payload rather than a raw member.
pub fn is_acp_payload(data: &[u8]) -> bool {
    data.len() >= 8 && data.starts_with(ACP_MAGIC)
}

/// Decompressed size declared by an `acp` header.
pub fn declared_size(data: &[u8]) -> Option<usize> {
    if !is_acp_payload(data) {
        return None;
    }
    Some(u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize)
}

/// MSB-first bit reader matching the reference implementation.
///
/// Bytes are shifted into a 32-bit cache and bits are taken from the top of
/// the cached window, so a token may span up to four input bytes.
struct MsbBitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bits: u32,
    cached: u32,
}

impl<'a> MsbBitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            bits: 0,
            cached: 0,
        }
    }

    /// Read `count` bits. Returns `None` once the input is exhausted.
    fn get_bits(&mut self, count: u32) -> Option<u32> {
        if count == 0 || count > 32 {
            return None;
        }
        while self.cached < count {
            let byte = *self.data.get(self.pos)?;
            self.pos += 1;
            // Value overflow is intentional: the reference keeps a 32-bit
            // cache as well.
            self.bits = (self.bits << 8) | u32::from(byte);
            self.cached += 8;
        }
        self.cached -= count;
        let mask = u32::MAX >> (32 - count);
        Some((self.bits >> self.cached) & mask)
    }
}

/// Decompress an `acp` member payload (header included).
pub fn decompress_acp(payload: &[u8]) -> Result<Vec<u8>> {
    if !is_acp_payload(payload) {
        bail!("member does not start with the acp magic");
    }
    let out_len = declared_size(payload).unwrap_or(0);
    if out_len == 0 {
        return Ok(Vec::new());
    }
    let mut out: Vec<u8> = Vec::with_capacity(out_len);
    let mut dict = vec![0usize; DICT_LEN];
    let mut dict_pos = 0usize;
    let mut width = INITIAL_WIDTH;
    let mut reader = MsbBitReader::new(&payload[8..]);

    while out.len() < out_len {
        let token = match reader.get_bits(width) {
            Some(token) => token,
            // Truncated stream: keep the bytes produced so far.
            None => break,
        };
        match token {
            TOKEN_END => break,
            TOKEN_WIDEN => {
                width += 1;
                if width > MAX_WIDTH {
                    bail!("acp stream widened past {MAX_WIDTH} bits");
                }
            }
            TOKEN_RESET => {
                width = INITIAL_WIDTH;
                dict_pos = 0;
            }
            _ => {
                if dict_pos >= dict.len() {
                    bail!("acp dictionary overflow at output offset {}", out.len());
                }
                dict[dict_pos] = out.len();
                dict_pos += 1;

                if token < 0x100 {
                    out.push(token as u8);
                } else {
                    let index = (token - TOKEN_FIRST_REF) as usize;
                    if index >= dict_pos {
                        bail!(
                            "acp back reference {index} exceeds dictionary ({dict_pos} entries) \
                             at output offset {}",
                            out.len()
                        );
                    }
                    let src = dict[index];
                    if src > out.len() {
                        bail!("acp back reference points past produced output");
                    }
                    // Length is implied by the next entry's start offset.
                    let end = dict[index + 1];
                    if end < src {
                        bail!("acp dictionary entry {index} has a negative length");
                    }
                    let count = (out_len - out.len()).min(end - src + 1);
                    for i in 0..count {
                        let byte = out[src + i];
                        out.push(byte);
                    }
                }
            }
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pack 9-bit-plus tokens into an MSB-first bit stream.
    fn encode_tokens(tokens: &[u32], widths: &[u32]) -> Vec<u8> {
        let mut bits: Vec<bool> = Vec::new();
        for (token, width) in tokens.iter().zip(widths.iter().copied()) {
            for shift in (0..width).rev() {
                bits.push((token >> shift) & 1 == 1);
            }
        }
        let mut out = Vec::new();
        for chunk in bits.chunks(8) {
            let mut byte = 0u8;
            for (i, bit) in chunk.iter().enumerate() {
                if *bit {
                    byte |= 0x80 >> i;
                }
            }
            out.push(byte);
        }
        out
    }

    fn acp_blob(out_len: u32, stream: &[u8]) -> Vec<u8> {
        let mut blob = Vec::new();
        blob.extend_from_slice(ACP_MAGIC);
        blob.extend_from_slice(&out_len.to_be_bytes());
        blob.extend_from_slice(stream);
        blob
    }

    #[test]
    fn literals_only() {
        let stream = encode_tokens(&[b'A' as u32, b'B' as u32, TOKEN_END], &[9, 9, 9]);
        let payload = acp_blob(2, &stream);
        assert_eq!(decompress_acp(&payload).unwrap(), b"AB");
    }

    #[test]
    fn back_reference_copies_produced_output() {
        // 'A', 'A', then the reference to dictionary entry 0 which spans both
        // literals, so "AA" is copied again.
        let stream = encode_tokens(
            &[b'A' as u32, b'A' as u32, TOKEN_FIRST_REF, TOKEN_END],
            &[9, 9, 9, 9],
        );
        let payload = acp_blob(4, &stream);
        assert_eq!(decompress_acp(&payload).unwrap(), b"AAAA");
    }

    #[test]
    fn widen_token_changes_the_token_width() {
        let stream = encode_tokens(
            &[b'x' as u32, TOKEN_WIDEN, 0x1FF, TOKEN_END],
            &[9, 9, 10, 10],
        );
        // 0x1FF is a back reference past the dictionary: rejected.
        let payload = acp_blob(8, &stream);
        assert!(decompress_acp(&payload).is_err());
    }

    #[test]
    fn reset_token_restarts_the_dictionary() {
        let stream = encode_tokens(
            &[
                b'A' as u32,
                TOKEN_WIDEN,
                TOKEN_RESET,
                b'B' as u32,
                TOKEN_END,
            ],
            // The widen token takes effect for the following token, so the
            // reset token itself is read at 10 bits and drops back to 9.
            &[9, 9, 10, 9, 9],
        );
        let payload = acp_blob(2, &stream);
        assert_eq!(decompress_acp(&payload).unwrap(), b"AB");
    }

    #[test]
    fn raw_member_is_not_an_acp_payload() {
        assert!(!is_acp_payload(b"\x89PNG\r\n\x1a\n"));
        assert!(is_acp_payload(b"acp\0\x00\x00\x00\x02"));
    }
}
