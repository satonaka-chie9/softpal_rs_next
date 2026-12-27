//! Script member containers of the ACPX engine.
//!
//! A `script.bin` member is one of two pooled containers, both introduced by
//! an 8-byte ASCII magic:
//!
//! * `@mess:__` — the text pool of a scene:
//!
//!   ```text
//!   offset 0 : "@mess:__"
//!   offset 8 : u32                 number of offset-table words
//!   offset 12: u32                 size of the string area
//!   offset 16: u32 * count         offsets, relative to `base` below
//!   base     : base = 16 + 4 * count, string area
//!   ```
//!
//!   Strings are Shift-JIS, NUL terminated and **xor 0x55** obfuscated.
//!   The last word of the offset table is a sentinel the compiler leaves
//!   uninitialised: it holds arbitrary values in every pool of the verified
//!   install, so entries past the end of the string area are dropped. The
//!   string area itself starts with a small binary prefix (an engine-side
//!   per-pool blob) before the first string.
//!
//! * `@code:__` — the instruction pool and its text table, built by the
//!   script compiler (`misc/script.c` in `haison.bin`):
//!
//!   ```text
//!   offset 0 : "@code:__"
//!   offset 8 : u32                 size of the instruction block
//!   offset 12: u32                 number of text-table offsets
//!   offset 16: u32                 size of the text block
//!   offset 20: u32                 number of messages the code references
//!   offset 24: code block, then text_count * u32 offsets, then text block
//!   ```
//!
//!   Each instruction is one `u8` opcode followed by that opcode's operands,
//!   each a little-endian `i32` (`CODE_TYPE`/`PARAM_TYPE` in
//!   `misc/script.inc`). The opcode set and operand counts are transcribed
//!   from the native dispatch table in the same file. Jump targets are byte
//!   offsets into the code block.
//!
//! Scene scripts store one half in the `*.bin` member and the other in the
//! `*.001` member of the same name, which is why the archive interleaves
//! them.

use anyhow::{bail, Result};

/// Magic of a text-pool member.
pub const MESS_MAGIC: &[u8; 8] = b"@mess:__";
/// Magic of an instruction-pool member.
pub const CODE_MAGIC: &[u8; 8] = b"@code:__";
/// Obfuscation applied to text-pool strings and text tables.
pub const TEXT_XOR: u8 = 0x55;

/// Header length of a text pool: magic, table count, string-area size.
const MESS_HEADER_LEN: usize = 16;
/// Header length of a code pool.
pub const CODE_HEADER_LEN: usize = 24;
/// Operand stack size of the native interpreter (`SCR_VAR_SIZE`).
pub const STACK_SIZE: usize = 512;

/// Which pooled container a script member holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolKind {
    /// `@mess:__` text pool.
    Messages,
    /// `@code:__` instruction pool.
    Code,
    /// Unrecognised member.
    Unknown,
}

/// Identify the container of a decompressed script member.
pub fn detect(data: &[u8]) -> PoolKind {
    if data.len() >= 8 && data.starts_with(MESS_MAGIC) {
        PoolKind::Messages
    } else if data.len() >= 8 && data.starts_with(CODE_MAGIC) {
        PoolKind::Code
    } else {
        PoolKind::Unknown
    }
}

/// Remove the text obfuscation.
pub fn deobfuscate_text(bytes: &[u8]) -> Vec<u8> {
    bytes.iter().map(|byte| byte ^ TEXT_XOR).collect()
}

/// Decode an obfuscated Shift-JIS string into UTF-8.
pub fn decode_text(bytes: &[u8]) -> String {
    let plain = deobfuscate_text(bytes);
    let (decoded, _, _) = encoding_rs::SHIFT_JIS.decode(&plain);
    decoded.into_owned()
}

/// Parse a `@mess:__` text pool into UTF-8 strings.
pub fn parse_message_pool(data: &[u8]) -> Result<Vec<String>> {
    if detect(data) != PoolKind::Messages {
        bail!("member is not an @mess:__ text pool");
    }
    if data.len() < MESS_HEADER_LEN {
        bail!("truncated @mess:__ header");
    }
    let count = u32::from_le_bytes([data[8], data[9], data[10], data[11]]) as usize;
    let declared_size = u32::from_le_bytes([data[12], data[13], data[14], data[15]]) as usize;
    let offsets_end = MESS_HEADER_LEN
        .checked_add(count.saturating_mul(4))
        .ok_or_else(|| anyhow::anyhow!("@mess:__ offset table overflows"))?;
    if offsets_end > data.len() {
        bail!(
            "@mess:__ declares {count} strings but the offset table needs {offsets_end} bytes \
             of a {} byte member",
            data.len()
        );
    }

    let mut area = &data[offsets_end..];
    if area.len() > declared_size {
        area = &area[..declared_size];
    }

    // Keep only the offsets that address the string area; the trailing
    // sentinel word is left uninitialised by the compiler.
    let mut offsets: Vec<usize> = Vec::with_capacity(count);
    for i in 0..count {
        let at = MESS_HEADER_LEN + i * 4;
        let offset = u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize;
        if offset > area.len() {
            break;
        }
        if offsets.last().is_some_and(|last| *last > offset) {
            bail!("@mess:__ offset table is not ascending at string {i}");
        }
        offsets.push(offset);
    }

    let mut messages = Vec::with_capacity(offsets.len());
    for (i, &start) in offsets.iter().enumerate() {
        let end = offsets.get(i + 1).copied().unwrap_or(area.len());
        let mut bytes = deobfuscate_text(&area[start..end]);
        if let Some(nul) = bytes.iter().position(|byte| *byte == 0) {
            bytes.truncate(nul);
        }
        let (decoded, _, _) = encoding_rs::SHIFT_JIS.decode(&bytes);
        messages.push(decoded.into_owned());
    }
    Ok(messages)
}

/// One instruction of a `@code:__` pool.
#[derive(Debug, Clone, PartialEq)]
pub struct Instruction {
    /// Byte offset of the opcode inside the code block; jump targets are
    /// expressed in these offsets.
    pub offset: u32,
    pub opcode: Opcode,
    pub params: Vec<i32>,
}

/// Opcodes of the native instruction set (`misc/script.inc`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Opcode {
    /// Not part of the native set; the interpreter rejects it.
    Unknown = 0,
    Pop = 1,
    PopN = 2,
    PopRet = 3,
    PushInt = 4,
    PushFloat = 5,
    PushRet = 6,
    PushText = 7,
    PushMess = 8,
    PushGlobal = 9,
    PushLocal = 10,
    StoreGlobal = 11,
    StoreLocal = 12,
    Enter = 13,
    Leave = 14,
    Jump = 15,
    JumpIfZero = 16,
    Call = 17,
    Return = 18,
    LogOr = 19,
    LogAnd = 20,
    LogNot = 21,
    BitOr = 22,
    BitXor = 23,
    BitAnd = 24,
    BitNot = 25,
    CmpEq = 26,
    CmpNe = 27,
    CmpLt = 28,
    CmpLe = 29,
    CmpGt = 30,
    CmpGe = 31,
    Shl = 32,
    Shr = 33,
    Add = 34,
    Sub = 35,
    Mul = 36,
    Div = 37,
    Mod = 38,
    Neg = 39,
    Name = 40,
    Text = 41,
    Page = 42,
    Option = 43,
    Proc = 44,
    Line = 45,
}

/// Mnemonic and operand count for each known opcode, indexed by code - 1.
const OPS: [(&str, usize); 45] = [
    ("pop", 0),
    ("pop_n", 1),
    ("pop_ret", 0),
    ("push_int", 1),
    ("push_float", 1),
    ("push_ret", 0),
    ("push_text", 1),
    ("push_mess", 1),
    ("push_gvar", 1),
    ("push_lvar", 1),
    ("store_gvar", 1),
    ("store_lvar", 1),
    ("enter", 1),
    ("leave", 0),
    ("jmp", 1),
    ("jmpz", 1),
    ("call", 1),
    ("ret", 0),
    ("log_or", 0),
    ("log_and", 0),
    ("log_not", 0),
    ("or", 0),
    ("xor", 0),
    ("and", 0),
    ("not", 0),
    ("cmp_eq", 0),
    ("cmp_ne", 0),
    ("cmp_lt", 0),
    ("cmp_le", 0),
    ("cmp_gt", 0),
    ("cmp_ge", 0),
    ("shl", 0),
    ("shr", 0),
    ("add", 0),
    ("sub", 0),
    ("mul", 0),
    ("div", 0),
    ("mod", 0),
    ("neg", 0),
    ("name", 1),
    ("text", 1),
    ("page", 0),
    ("option", 2),
    ("proc", 1),
    ("line", 1),
];

impl Opcode {
    /// Decode an opcode byte.
    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Pop,
            2 => Self::PopN,
            3 => Self::PopRet,
            4 => Self::PushInt,
            5 => Self::PushFloat,
            6 => Self::PushRet,
            7 => Self::PushText,
            8 => Self::PushMess,
            9 => Self::PushGlobal,
            10 => Self::PushLocal,
            11 => Self::StoreGlobal,
            12 => Self::StoreLocal,
            13 => Self::Enter,
            14 => Self::Leave,
            15 => Self::Jump,
            16 => Self::JumpIfZero,
            17 => Self::Call,
            18 => Self::Return,
            19 => Self::LogOr,
            20 => Self::LogAnd,
            21 => Self::LogNot,
            22 => Self::BitOr,
            23 => Self::BitXor,
            24 => Self::BitAnd,
            25 => Self::BitNot,
            26 => Self::CmpEq,
            27 => Self::CmpNe,
            28 => Self::CmpLt,
            29 => Self::CmpLe,
            30 => Self::CmpGt,
            31 => Self::CmpGe,
            32 => Self::Shl,
            33 => Self::Shr,
            34 => Self::Add,
            35 => Self::Sub,
            36 => Self::Mul,
            37 => Self::Div,
            38 => Self::Mod,
            39 => Self::Neg,
            40 => Self::Name,
            41 => Self::Text,
            42 => Self::Page,
            43 => Self::Option,
            44 => Self::Proc,
            45 => Self::Line,
            _ => Self::Unknown,
        }
    }

    /// The opcode byte, or 0 for `Unknown`.
    pub fn code(self) -> u8 {
        self as u8
    }

    /// Native mnemonic, or `"unknown"`.
    pub fn mnemonic(self) -> &'static str {
        match OPS.get(self.code().wrapping_sub(1) as usize) {
            Some((name, _)) => name,
            None => "unknown",
        }
    }

    /// Number of `i32` operands that follow the opcode.
    pub fn arity(self) -> usize {
        match OPS.get(self.code().wrapping_sub(1) as usize) {
            Some((_, arity)) => *arity,
            None => 0,
        }
    }
}

/// Decoded `@code:__` member.
#[derive(Debug, Clone)]
pub struct CodePool {
    /// Size of the instruction block declared at offset 8.
    pub code_size: u32,
    /// Strings of the pool's own text table (`push_text` indices).
    pub text_table: Vec<String>,
    /// Number of messages the code references (`push_mess` indices).
    pub mess_count: u32,
    /// Decoded instructions in execution order.
    pub instructions: Vec<Instruction>,
}

/// Decode an instruction stream. Offsets are relative to the start of the
/// code block, which is what the jump operands use.
pub fn decode_instructions(code: &[u8]) -> Result<Vec<Instruction>> {
    let mut instructions = Vec::new();
    let mut pc = 0usize;
    while pc < code.len() {
        let offset = pc;
        let opcode = Opcode::from_u8(code[pc]);
        if opcode == Opcode::Unknown {
            bail!("unknown opcode 0x{:02x} at code offset {offset}", code[pc]);
        }
        pc += 1;
        let arity = opcode.arity();
        if pc + arity * 4 > code.len() {
            bail!(
                "truncated operands for {} at code offset {offset}",
                opcode.mnemonic()
            );
        }
        let params = (0..arity)
            .map(|i| {
                let at = pc + i * 4;
                i32::from_le_bytes([code[at], code[at + 1], code[at + 2], code[at + 3]])
            })
            .collect();
        pc += arity * 4;
        instructions.push(Instruction {
            offset: offset as u32,
            opcode,
            params,
        });
    }
    Ok(instructions)
}

/// Parse a `@code:__` member.
pub fn parse_code_pool(data: &[u8]) -> Result<CodePool> {
    if detect(data) != PoolKind::Code {
        bail!("member is not a @code:__ pool");
    }
    if data.len() < CODE_HEADER_LEN {
        bail!("truncated @code:__ header");
    }
    let word = |at: usize| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    let code_size = word(8) as usize;
    let text_count = word(12) as usize;
    let text_size = word(16) as usize;
    let mess_count = word(20);

    let code_end = CODE_HEADER_LEN + code_size;
    if code_end > data.len() {
        bail!(
            "@code:__ declares {code_size} bytes of code but the member holds {}",
            data.len() - CODE_HEADER_LEN
        );
    }
    let code = &data[CODE_HEADER_LEN..code_end];
    let instructions = decode_instructions(code)?;

    // The trailing text table only exists when the compiler emitted one.
    let mut text_table = Vec::new();
    let offsets_end = code_end + text_count * 4;
    if text_count > 0 && offsets_end + text_size <= data.len() {
        let offsets: Vec<usize> = (0..text_count)
            .map(|i| {
                let at = code_end + i * 4;
                u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize
            })
            .collect();
        let area = &data[offsets_end..offsets_end + text_size];
        for (i, &start) in offsets.iter().enumerate() {
            let end = offsets.get(i + 1).copied().unwrap_or(area.len());
            if start > area.len() || end > area.len() || start > end {
                continue;
            }
            let bytes: Vec<u8> = deobfuscate_text(&area[start..end])
                .into_iter()
                .take_while(|byte| *byte != 0)
                .collect();
            let (decoded, _, _) = encoding_rs::SHIFT_JIS.decode(&bytes);
            text_table.push(decoded.into_owned());
        }
    }

    Ok(CodePool {
        code_size: code_size as u32,
        text_table,
        mess_count,
        instructions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_message_pool(strings: &[&str]) -> Vec<u8> {
        let mut blob = Vec::new();
        blob.extend_from_slice(MESS_MAGIC);
        blob.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        blob.extend_from_slice(&0u32.to_le_bytes());

        // Each string is stored obfuscated and NUL terminated; the header's
        // size field is filled in afterwards.
        let mut area = Vec::new();
        let mut offsets = Vec::new();
        for text in strings {
            offsets.push(area.len() as u32);
            area.extend(deobfuscate_text(text.as_bytes()));
            area.push(0x55); // xor 0x55 -> NUL terminator
        }
        for offset in offsets {
            blob.extend_from_slice(&offset.to_le_bytes());
        }
        blob.extend_from_slice(&area);
        let size = area.len() as u32;
        blob[12..16].copy_from_slice(&size.to_le_bytes());
        blob
    }

    #[test]
    fn message_pool_round_trip() {
        let blob = build_message_pool(&["first line", "second line"]);
        assert_eq!(detect(&blob), PoolKind::Messages);
        let messages = parse_message_pool(&blob).unwrap();
        assert_eq!(messages, vec!["first line", "second line"]);
    }

    #[test]
    fn message_pool_drops_the_uninitialised_sentinel() {
        // Observed layout: the table holds one offset per string plus a final
        // word the compiler never initialises.
        let mut blob = Vec::new();
        blob.extend_from_slice(MESS_MAGIC);
        blob.extend_from_slice(&2u32.to_le_bytes()); // table words, not strings
        blob.extend_from_slice(&5u32.to_le_bytes());
        blob.extend_from_slice(&0u32.to_le_bytes()); // first string at 0
        blob.extend_from_slice(&0xF7E4_BA40u32.to_le_bytes()); // sentinel
        blob.extend(deobfuscate_text(b"only"));
        blob.push(0x55);
        assert_eq!(parse_message_pool(&blob).unwrap(), vec!["only"]);
    }

    fn code_pool_blob(code: &[u8]) -> Vec<u8> {
        let mut blob = Vec::new();
        blob.extend_from_slice(CODE_MAGIC);
        blob.extend_from_slice(&(code.len() as u32).to_le_bytes());
        blob.extend_from_slice(&0u32.to_le_bytes());
        blob.extend_from_slice(&0u32.to_le_bytes());
        blob.extend_from_slice(&7u32.to_le_bytes());
        blob.extend_from_slice(code);
        blob
    }

    #[test]
    fn code_pool_decodes_instructions() {
        // push_int 3; push_mess 2; add; ret
        let mut code = Vec::new();
        code.push(Opcode::PushInt.code());
        code.extend_from_slice(&3i32.to_le_bytes());
        code.push(Opcode::PushMess.code());
        code.extend_from_slice(&2i32.to_le_bytes());
        code.push(Opcode::Add.code());
        code.push(Opcode::Return.code());
        let pool = parse_code_pool(&code_pool_blob(&code)).unwrap();
        assert_eq!(pool.mess_count, 7);
        assert_eq!(pool.instructions.len(), 4);
        assert_eq!(pool.instructions[0].opcode, Opcode::PushInt);
        assert_eq!(pool.instructions[0].params, vec![3]);
        assert_eq!(pool.instructions[1].offset, 5);
        assert_eq!(pool.instructions[1].params, vec![2]);
        assert_eq!(pool.instructions[3].opcode, Opcode::Return);
    }

    #[test]
    fn code_pool_rejects_unknown_opcodes() {
        let blob = code_pool_blob(&[0xEE]);
        assert!(parse_code_pool(&blob).is_err());
    }

    #[test]
    fn opcode_table_matches_the_native_dispatch() {
        for code in 1..=45u8 {
            let opcode = Opcode::from_u8(code);
            assert_ne!(opcode, Opcode::Unknown);
            assert_eq!(opcode.code(), code);
            assert_ne!(opcode.mnemonic(), "unknown");
        }
        assert_eq!(Opcode::from_u8(0), Opcode::Unknown);
        assert_eq!(Opcode::from_u8(46), Opcode::Unknown);
        assert_eq!(Opcode::Option.arity(), 2);
        assert_eq!(Opcode::Add.arity(), 0);
    }

    #[test]
    fn unknown_members_are_not_pools() {
        assert_eq!(detect(b"LSF\0\0\0\0"), PoolKind::Unknown);
    }
}
