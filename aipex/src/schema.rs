//! Extract bonzo skill schemas from RISC-V ELF binaries.
//!
//! The `#[bonzo::messages]` macro embeds a `SkillSchema` struct (repr(C)) in
//! the `.bonzo_schema` ELF section. This module reads that section and resolves
//! the riscv32 fat pointers back into strings and sub-structs.

/// Extracted skill schema — owned data, no lifetime ties to the ELF.
#[derive(Debug, Clone)]
pub struct SkillInfo {
    pub name: String,
    pub version: String,
    pub messages: Vec<MessageInfo>,
}

/// A message (method) the skill can handle.
#[derive(Debug, Clone)]
pub struct MessageInfo {
    pub name: String,
    pub params: Vec<ParamInfo>,
    pub returns: String,
}

/// A parameter of a message.
#[derive(Debug, Clone)]
pub struct ParamInfo {
    pub name: String,
    pub ty: String,
}

/// Extract the skill schema from a RISC-V ELF binary.
///
/// Parses the `.bonzo_schema` section and resolves pointers into `.rodata`.
pub fn extract_schema(elf_data: &[u8]) -> Option<SkillInfo> {
    let elf = Elf32::parse(elf_data)?;
    let schema_section = elf.find_section(".bonzo_schema")?;

    if schema_section.size < 24 {
        return None;
    }

    let data = &elf_data[schema_section.offset..schema_section.offset + schema_section.size];

    // SkillSchema layout (repr(C), riscv32):
    //   name:     (ptr: u32, len: u32)
    //   version:  (ptr: u32, len: u32)
    //   messages: (ptr: u32, len: u32)
    let name = elf.read_str(data, 0)?;
    let version = elf.read_str(data, 8)?;
    let (msg_ptr, msg_count) = read_fat_ptr(data, 16)?;

    let mut messages = Vec::with_capacity(msg_count);

    // Each MessageSchema is 24 bytes (3 fat pointers):
    //   name:       (ptr: u32, len: u32)
    //   fields:     (ptr: u32, len: u32)
    //   reply_type: (ptr: u32, len: u32)
    for i in 0..msg_count {
        let msg_offset = elf.vaddr_to_offset(msg_ptr + (i * 24) as u32)?;
        let msg_data = elf_data.get(msg_offset..msg_offset + 24)?;

        let msg_name = elf.read_str(msg_data, 0)?;
        let (fields_ptr, field_count) = read_fat_ptr(msg_data, 8)?;
        let reply_type = elf.read_str(msg_data, 16)?;

        let mut params = Vec::with_capacity(field_count);

        // Each FieldSchema is 16 bytes (2 fat pointers):
        //   name: (ptr: u32, len: u32)
        //   ty:   (ptr: u32, len: u32)
        for j in 0..field_count {
            let field_offset = elf.vaddr_to_offset(fields_ptr + (j * 16) as u32)?;
            let field_data = elf_data.get(field_offset..field_offset + 16)?;

            let field_name = elf.read_str(field_data, 0)?;
            let field_ty = elf.read_str(field_data, 8)?;

            params.push(ParamInfo {
                name: field_name,
                ty: field_ty,
            });
        }

        messages.push(MessageInfo {
            name: msg_name,
            params,
            returns: reply_type,
        });
    }

    Some(SkillInfo {
        name,
        version,
        messages,
    })
}

// -- Minimal ELF32 parser --

struct Elf32<'a> {
    data: &'a [u8],
    sections: Vec<Section>,
    /// Program headers for vaddr → file offset mapping.
    segments: Vec<Segment>,
}

struct Section {
    name_offset: usize,
    offset: usize,
    size: usize,
}

struct Segment {
    vaddr: u32,
    offset: usize,
    filesz: usize,
}

impl<'a> Elf32<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        // Verify ELF magic.
        if data.get(0..4)? != b"\x7fELF" {
            return None;
        }
        // Verify 32-bit.
        if *data.get(4)? != 1 {
            return None;
        }

        let e_shoff = u32_le(data, 0x20)? as usize;
        let e_shentsize = u16_le(data, 0x2e)? as usize;
        let e_shnum = u16_le(data, 0x30)? as usize;
        let e_shstrndx = u16_le(data, 0x32)? as usize;

        let e_phoff = u32_le(data, 0x1c)? as usize;
        let e_phentsize = u16_le(data, 0x2a)? as usize;
        let e_phnum = u16_le(data, 0x2c)? as usize;

        // Parse sections.
        let mut sections = Vec::with_capacity(e_shnum);
        for i in 0..e_shnum {
            let base = e_shoff + i * e_shentsize;
            sections.push(Section {
                name_offset: u32_le(data, base)? as usize,
                offset: u32_le(data, base + 0x10)? as usize,
                size: u32_le(data, base + 0x14)? as usize,
                // skip sh_addr at 0x0c — we use program headers for vaddr mapping
            });
        }

        // Parse program headers (for vaddr mapping).
        let mut segments = Vec::with_capacity(e_phnum);
        for i in 0..e_phnum {
            let base = e_phoff + i * e_phentsize;
            let p_type = u32_le(data, base)?;
            if p_type == 1 {
                // PT_LOAD
                segments.push(Segment {
                    offset: u32_le(data, base + 0x04)? as usize,
                    vaddr: u32_le(data, base + 0x08)?,
                    filesz: u32_le(data, base + 0x10)? as usize,
                });
            }
        }

        // Resolve section name string table.
        let shstrtab = &sections[e_shstrndx];
        let shstrtab_offset = shstrtab.offset;

        // Patch name_offset to be absolute file offset into shstrtab.
        let mut elf = Elf32 {
            data,
            sections,
            segments,
        };
        // Store shstrtab offset for name resolution.
        for s in &mut elf.sections {
            s.name_offset += shstrtab_offset;
        }

        Some(elf)
    }

    fn find_section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| {
            let name_bytes = name.as_bytes();
            let start = s.name_offset;
            self.data
                .get(start..start + name_bytes.len() + 1)
                .is_some_and(|slice| {
                    &slice[..name_bytes.len()] == name_bytes && slice[name_bytes.len()] == 0
                })
        })
    }

    /// Map a virtual address to a file offset using PT_LOAD segments.
    fn vaddr_to_offset(&self, vaddr: u32) -> Option<usize> {
        for seg in &self.segments {
            if vaddr >= seg.vaddr && (vaddr - seg.vaddr) < seg.filesz as u32 {
                return Some(seg.offset + (vaddr - seg.vaddr) as usize);
            }
        }
        None
    }

    /// Read a `&str` fat pointer at the given offset in `data` and resolve it.
    fn read_str(&self, data: &[u8], offset: usize) -> Option<String> {
        let (ptr, len) = read_fat_ptr(data, offset)?;
        let file_offset = self.vaddr_to_offset(ptr)?;
        let bytes = self.data.get(file_offset..file_offset + len)?;
        Some(String::from_utf8_lossy(bytes).into_owned())
    }
}

fn read_fat_ptr(data: &[u8], offset: usize) -> Option<(u32, usize)> {
    let ptr = u32::from_le_bytes(data.get(offset..offset + 4)?.try_into().ok()?);
    let len = u32::from_le_bytes(data.get(offset + 4..offset + 8)?.try_into().ok()?) as usize;
    Some((ptr, len))
}

fn u32_le(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn u16_le(data: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        data.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_counter_schema() {
        let elf_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../skills/counter/target/riscv32em-unknown-none-elf/debug/skill-counter"
        );
        let Ok(elf_data) = std::fs::read(elf_path) else {
            eprintln!("skipping: counter skill not built");
            return;
        };

        let info = extract_schema(&elf_data).expect("failed to extract schema");
        assert_eq!(info.name, "Counter");
        assert_eq!(info.version, "0.1.0");
        assert_eq!(info.messages.len(), 3);

        assert_eq!(info.messages[0].name, "increment");
        assert_eq!(info.messages[0].params.len(), 1);
        assert_eq!(info.messages[0].params[0].name, "amount");
        assert_eq!(info.messages[0].params[0].ty, "u32");
        assert_eq!(info.messages[0].returns, "u32");

        assert_eq!(info.messages[1].name, "get_count");
        assert_eq!(info.messages[1].params.len(), 0);

        assert_eq!(info.messages[2].name, "reset");
    }
}
