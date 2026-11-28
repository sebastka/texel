//! EE programs as ELF files, for diagnostics: a test program run in place
//! of the one the BIOS starts (see `Ee::exec_elf`).

/// Copies an ELF's loadable segments into EE memory (zeroing what they
/// leave of their size in memory); returns its entry point.
pub fn load(ram: &mut [u8], image: &[u8]) -> Result<u32, String> {
    let u16_at = |o: usize| image.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |o: usize| {
        image
            .get(o..o + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let short = || "a short ELF".to_string();
    if image.get(..4) != Some(b"\x7FELF") {
        return Err("not an ELF".into());
    }
    let entry = u32_at(24).ok_or_else(short)?;
    let phoff = u32_at(28).ok_or_else(short)? as usize;
    let (phentsize, phnum) = (
        u16_at(42).ok_or_else(short)? as usize,
        u16_at(44).ok_or_else(short)? as usize,
    );
    for k in 0..phnum {
        let ph = phoff + k * phentsize;
        // PT_LOAD only.
        if u32_at(ph) != Some(1) {
            continue;
        }
        let offset = u32_at(ph + 4).ok_or_else(short)? as usize;
        let paddr = u32_at(ph + 12).ok_or_else(short)?;
        let filesz = u32_at(ph + 16).ok_or_else(short)? as usize;
        let memsz = u32_at(ph + 20).ok_or_else(short)? as usize;
        let at = (paddr & 0x01FF_FFFF) as usize;
        let data = image
            .get(offset..offset + filesz)
            .ok_or("a segment past the ELF's end")?;
        let room = ram.get_mut(at..at + memsz.max(filesz)).ok_or("a segment past memory")?;
        room[..filesz].copy_from_slice(data);
        room[filesz..].fill(0);
    }
    Ok(entry)
}

#[cfg(test)]
mod tests {
    /// A one-segment ELF: its bytes land at its address, the rest of its
    /// size in memory zeroed; its entry comes back.
    #[test]
    fn loads_a_segment() {
        let mut image = vec![0u8; 0x60];
        image[..4].copy_from_slice(b"\x7FELF");
        image[24..28].copy_from_slice(&0x0010_0008u32.to_le_bytes());
        image[28..32].copy_from_slice(&0x34u32.to_le_bytes());
        image[42..44].copy_from_slice(&32u16.to_le_bytes());
        image[44..46].copy_from_slice(&1u16.to_le_bytes());
        let ph = 0x34;
        for (k, v) in [1u32, 0x58, 0, 0x0010_0000, 4, 8].iter().enumerate() {
            image[ph + 4 * k..ph + 4 * k + 4].copy_from_slice(&v.to_le_bytes());
        }
        // p_vaddr is at +8, p_paddr at +12: the loop above wrote them in
        // order (type, offset, vaddr, paddr, filesz, memsz).
        image[0x58..0x5C].copy_from_slice(&[1, 2, 3, 4]);
        let mut ram = vec![0xFFu8; 0x0020_0000];
        assert_eq!(super::load(&mut ram, &image), Ok(0x0010_0008));
        assert_eq!(&ram[0x10_0000..0x10_0009], &[1, 2, 3, 4, 0, 0, 0, 0, 0xFF]);
    }
}
