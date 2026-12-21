//! Mach-O header checks for plugin executables, run before `dlopen`.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const MH_MAGIC: u32 = 0xfeed_face;
const MH_MAGIC_64: u32 = 0xfeed_facf;
const FAT_MAGIC: u32 = 0xcafe_babe;
const FAT_MAGIC_64: u32 = 0xcafe_babf;
const MH_DYLIB: u32 = 6;
const MH_BUNDLE: u32 = 8;

const CPU_ARCH_ABI64: u32 = 0x0100_0000;
const CPU_TYPE_X86: u32 = 7;
const CPU_TYPE_ARM: u32 = 12;
const CPU_TYPE_POWERPC: u32 = 18;
const CPU_SUBTYPE_MASK: u32 = 0xff00_0000;

/// Java class files share the fat magic, so a larger count is not Mach-O.
const MAX_FAT_ARCHS: u32 = 32;

/// A Mach-O CPU type and subtype.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arch {
    cputype: u32,
    cpusubtype: u32,
}

impl Arch {
    pub const ARM64: Arch = Arch {
        cputype: CPU_TYPE_ARM | CPU_ARCH_ABI64,
        cpusubtype: 0,
    };
    pub const X86_64: Arch = Arch {
        cputype: CPU_TYPE_X86 | CPU_ARCH_ABI64,
        cpusubtype: 3,
    };

    /// The architecture of this process, which a plugin executable must match.
    pub fn host() -> Option<Arch> {
        if cfg!(target_arch = "aarch64") {
            Some(Self::ARM64)
        } else if cfg!(target_arch = "x86_64") {
            Some(Self::X86_64)
        } else {
            None
        }
    }

    fn subtype(self) -> u32 {
        self.cpusubtype & !CPU_SUBTYPE_MASK
    }

    /// Whether code built for `self` loads into a process running as `host`.
    fn runs_as(self, host: Arch) -> bool {
        if self.cputype != host.cputype {
            return false;
        }
        match host.cputype {
            // arm64e has no stable ABI for third-party code in arm64 processes.
            t if t == Self::ARM64.cputype => matches!(self.subtype(), 0 | 1),
            // x86_64h is the Haswell variant of x86_64.
            t if t == Self::X86_64.cputype => matches!(self.subtype(), 3 | 8),
            _ => self.subtype() == host.subtype(),
        }
    }

    fn name(self) -> String {
        let abi64 = self.cputype & CPU_ARCH_ABI64 != 0;
        match (self.cputype & !CPU_ARCH_ABI64, abi64, self.subtype()) {
            (CPU_TYPE_ARM, true, 2) => "arm64e".into(),
            (CPU_TYPE_ARM, true, _) => "arm64".into(),
            (CPU_TYPE_ARM, false, _) => "arm".into(),
            (CPU_TYPE_X86, true, 8) => "x86_64h".into(),
            (CPU_TYPE_X86, true, _) => "x86_64".into(),
            (CPU_TYPE_X86, false, _) => "i386".into(),
            (CPU_TYPE_POWERPC, true, _) => "ppc64".into(),
            (CPU_TYPE_POWERPC, false, _) => "ppc".into(),
            _ => format!("CPU type {:#x}", self.cputype),
        }
    }
}

impl std::fmt::Display for Arch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name())
    }
}

/// Checks that the executable at `path` has a loadable slice for `host`.
pub fn check_file(path: &Path, host: Arch) -> Result<(), String> {
    host_slice_range(path, host).map(|_| ())
}

/// Validates the executable at `path` and returns the `(offset, size)` of the
/// loadable slice matching `host`.
pub fn host_slice_range(path: &Path, host: Arch) -> Result<(u64, u64), String> {
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let len = file
        .metadata()
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?
        .len();
    check_slice(&mut file, len, host)
}

/// Checks a thin or universal Mach-O image of `len` bytes for a slice that runs as `host`.
pub fn check<R: Read + Seek>(r: &mut R, len: u64, host: Arch) -> Result<(), String> {
    check_slice(r, len, host).map(|_| ())
}

fn check_slice<R: Read + Seek>(r: &mut R, len: u64, host: Arch) -> Result<(u64, u64), String> {
    let rebuild =
        |what: String| format!("{what}; install an {host} or universal build of this plugin");
    let mut magic = [0; 4];
    r.read_exact(&mut magic)
        .map_err(|_| "executable is too short to be Mach-O".to_string())?;
    match u32::from_be_bytes(magic) {
        FAT_MAGIC | FAT_MAGIC_64 => {
            let wide = u32::from_be_bytes(magic) == FAT_MAGIC_64;
            let count = read_u32(r, true)?;
            if count == 0 || count > MAX_FAT_ARCHS {
                return Err("not a Mach-O executable (invalid universal header)".into());
            }
            let mut slices = Vec::new();
            for _ in 0..count {
                let arch = Arch {
                    cputype: read_u32(r, true)?,
                    cpusubtype: read_u32(r, true)?,
                };
                let (offset, size) = if wide {
                    let o = read_u64(r)?;
                    let s = read_u64(r)?;
                    read_u64(r)?; // align and reserved
                    (o, s)
                } else {
                    let o = read_u32(r, true)? as u64;
                    let s = read_u32(r, true)? as u64;
                    read_u32(r, true)?; // align
                    (o, s)
                };
                slices.push((arch, offset, size));
            }
            let Some(&(arch, offset, size)) = slices.iter().find(|(a, ..)| a.runs_as(host)) else {
                let names: Vec<String> = slices.iter().map(|(a, ..)| a.name()).collect();
                return Err(rebuild(format!(
                    "universal executable has {} but no {host} slice",
                    names.join(", ")
                )));
            };
            if offset.checked_add(size).is_none_or(|end| end > len) {
                return Err(format!(
                    "universal executable is truncated: its {arch} slice extends past the end of the file"
                ));
            }
            r.seek(SeekFrom::Start(offset))
                .map_err(|e| format!("cannot read the {arch} slice: {e}"))?;
            let mut slice = r.take(size);
            let mut magic = [0; 4];
            slice
                .read_exact(&mut magic)
                .map_err(|_| format!("the {arch} slice is truncated"))?;
            thin(&mut slice, magic, host, Some(arch), &rebuild)?;
            Ok((offset, size))
        }
        _ => {
            thin(r, magic, host, None, &rebuild)?;
            Ok((0, len))
        }
    }
}

fn thin<R: Read>(
    r: &mut R,
    magic: [u8; 4],
    host: Arch,
    fat_arch: Option<Arch>,
    rebuild: &dyn Fn(String) -> String,
) -> Result<(), String> {
    let (is_64, big) = match (u32::from_le_bytes(magic), u32::from_be_bytes(magic)) {
        (MH_MAGIC, _) => (false, false),
        (MH_MAGIC_64, _) => (true, false),
        (_, MH_MAGIC) => (false, true),
        (_, MH_MAGIC_64) => (true, true),
        _ if magic == *b"\x7fELF" => return Err("not a Mach-O executable (ELF binary)".into()),
        _ => return Err("not a Mach-O executable".into()),
    };
    let arch = Arch {
        cputype: read_u32(r, big)?,
        cpusubtype: read_u32(r, big)?,
    };
    let filetype = read_u32(r, big)?;
    if is_64 != (arch.cputype & CPU_ARCH_ABI64 != 0) {
        return Err("Mach-O header word size does not match its CPU type".into());
    }
    if let Some(entry) = fat_arch
        && (arch.cputype != entry.cputype || arch.subtype() != entry.subtype())
    {
        return Err(format!(
            "Mach-O slice {arch} (CPU subtype {}) does not match the universal entry {entry} (CPU subtype {})",
            arch.subtype(),
            entry.subtype()
        ));
    }
    if !arch.runs_as(host) {
        return Err(rebuild(format!("executable is built for {arch} only")));
    }
    if filetype != MH_BUNDLE && filetype != MH_DYLIB {
        return Err(format!(
            "executable is not a loadable Mach-O bundle or library (file type {filetype})"
        ));
    }
    let mut remaining = [0; 16];
    let len = if is_64 { 16 } else { 12 };
    r.read_exact(&mut remaining[..len])
        .map_err(|_| "Mach-O header is truncated".to_string())
}

fn read_u32<R: Read>(r: &mut R, big: bool) -> Result<u32, String> {
    let mut b = [0; 4];
    r.read_exact(&mut b)
        .map_err(|_| "Mach-O header is truncated".to_string())?;
    Ok(if big {
        u32::from_be_bytes(b)
    } else {
        u32::from_le_bytes(b)
    })
}

fn read_u64<R: Read>(r: &mut R) -> Result<u64, String> {
    let mut b = [0; 8];
    r.read_exact(&mut b)
        .map_err(|_| "Mach-O header is truncated".to_string())?;
    Ok(u64::from_be_bytes(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const ARM64E: Arch = Arch {
        cputype: CPU_TYPE_ARM | CPU_ARCH_ABI64,
        cpusubtype: 2,
    };

    fn header(arch: Arch, filetype: u32) -> Vec<u8> {
        let mut v = MH_MAGIC_64.to_le_bytes().to_vec();
        for x in [arch.cputype, arch.cpusubtype, filetype, 0, 0, 0, 0] {
            v.extend_from_slice(&x.to_le_bytes());
        }
        v
    }

    fn fat(slices: &[(Arch, Vec<u8>)]) -> Vec<u8> {
        let mut v = FAT_MAGIC.to_be_bytes().to_vec();
        v.extend_from_slice(&(slices.len() as u32).to_be_bytes());
        let mut offset = 4096u32;
        let mut body = Vec::new();
        for (arch, image) in slices {
            for x in [
                arch.cputype,
                arch.cpusubtype,
                offset,
                image.len() as u32,
                12,
            ] {
                v.extend_from_slice(&x.to_be_bytes());
            }
            body.resize((offset - 4096) as usize, 0);
            body.extend_from_slice(image);
            offset = 4096 + body.len().next_multiple_of(4096) as u32;
        }
        v.resize(4096, 0);
        v.extend_from_slice(&body);
        v
    }

    fn run(image: &[u8], host: Arch) -> Result<(), String> {
        check(&mut Cursor::new(image), image.len() as u64, host)
    }

    #[test]
    fn thin_arm64_bundle_is_accepted() {
        assert_eq!(run(&header(Arch::ARM64, MH_BUNDLE), Arch::ARM64), Ok(()));
        assert_eq!(run(&header(Arch::ARM64, MH_DYLIB), Arch::ARM64), Ok(()));
    }

    #[test]
    fn foreign_thin_executables_name_the_architecture() {
        let e = run(&header(Arch::X86_64, MH_BUNDLE), Arch::ARM64).unwrap_err();
        assert!(e.contains("built for x86_64 only"), "{e}");
        assert!(e.contains("install an arm64 or universal build"), "{e}");
        let e = run(&header(ARM64E, MH_BUNDLE), Arch::ARM64).unwrap_err();
        assert!(e.contains("built for arm64e only"), "{e}");
    }

    #[test]
    fn universal_executable_uses_the_host_slice() {
        for subtype in [0, 1] {
            let arm = Arch {
                cpusubtype: subtype,
                ..Arch::ARM64
            };
            let image = fat(&[
                (Arch::X86_64, header(Arch::X86_64, MH_BUNDLE)),
                (arm, header(arm, MH_BUNDLE)),
            ]);
            assert_eq!(run(&image, Arch::ARM64), Ok(()));
            assert_eq!(run(&image, Arch::X86_64), Ok(()));
        }
    }

    #[test]
    fn universal_executable_without_the_host_slice_lists_its_slices() {
        let image = fat(&[
            (Arch::X86_64, header(Arch::X86_64, MH_BUNDLE)),
            (ARM64E, header(ARM64E, MH_BUNDLE)),
        ]);
        let e = run(&image, Arch::ARM64).unwrap_err();
        assert!(e.contains("has x86_64, arm64e but no arm64 slice"), "{e}");
    }

    #[test]
    fn mismatched_slice_header_is_rejected() {
        let arm64_v8 = Arch {
            cpusubtype: 1,
            ..Arch::ARM64
        };
        for slice in [arm64_v8, Arch::X86_64] {
            let image = fat(&[(Arch::ARM64, header(slice, MH_BUNDLE))]);
            let e = run(&image, Arch::ARM64).unwrap_err();
            assert!(e.contains("does not match the universal entry"), "{e}");
        }
    }

    #[test]
    fn truncated_and_foreign_files_are_rejected() {
        let mut image = fat(&[(Arch::ARM64, header(Arch::ARM64, MH_BUNDLE))]);
        image.truncate(4100);
        let e = run(&image, Arch::ARM64).unwrap_err();
        assert!(e.contains("truncated"), "{e}");
        assert!(run(b"\x7fELF\x02\x01\x01\0", Arch::ARM64).is_err());
        assert!(run(b"#!", Arch::ARM64).is_err());
        // A Java class file starts with the fat magic and a large minor/major version.
        let e = run(&[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 0x41], Arch::ARM64).unwrap_err();
        assert!(e.contains("invalid universal header"), "{e}");
    }

    #[test]
    fn executables_are_rejected() {
        let e = run(&header(Arch::ARM64, 2), Arch::ARM64).unwrap_err();
        assert!(e.contains("file type 2"), "{e}");
    }

    #[test]
    fn universal_skips_arm64e_and_picks_arm64() {
        let image = fat(&[
            (ARM64E, header(ARM64E, MH_BUNDLE)),
            (Arch::ARM64, header(Arch::ARM64, MH_BUNDLE)),
        ]);
        assert_eq!(run(&image, Arch::ARM64), Ok(()));
    }

    #[test]
    fn fat64_universal_image_is_validated() {
        let mut v = FAT_MAGIC_64.to_be_bytes().to_vec();
        v.extend_from_slice(&1u32.to_be_bytes());
        let slice = header(Arch::ARM64, MH_DYLIB);
        v.extend_from_slice(&Arch::ARM64.cputype.to_be_bytes());
        v.extend_from_slice(&Arch::ARM64.cpusubtype.to_be_bytes());
        v.extend_from_slice(&4096u64.to_be_bytes());
        v.extend_from_slice(&(slice.len() as u64).to_be_bytes());
        v.extend_from_slice(&12u32.to_be_bytes());
        v.extend_from_slice(&0u32.to_be_bytes());
        v.resize(4096, 0);
        v.extend_from_slice(&slice);
        assert_eq!(run(&v, Arch::ARM64), Ok(()));
        let e = run(&v, Arch::X86_64).unwrap_err();
        assert!(e.contains("has arm64 but no x86_64 slice"), "{e}");
    }

    #[test]
    fn slice_declared_shorter_than_header_is_rejected() {
        let mut image = fat(&[(Arch::ARM64, header(Arch::ARM64, MH_BUNDLE))]);
        // The complete header is in the file but extends beyond the declared slice.
        image[20..24].copy_from_slice(&31u32.to_be_bytes());
        let e = run(&image, Arch::ARM64).unwrap_err();
        assert!(e.contains("truncated"), "{e}");
    }

    #[test]
    fn thin_header_must_include_all_32_bytes() {
        let mut image = header(Arch::ARM64, MH_BUNDLE);
        image.truncate(31);
        let e = run(&image, Arch::ARM64).unwrap_err();
        assert!(e.contains("truncated"), "{e}");
    }

    #[test]
    fn elf_and_mismatched_magic_word_size_are_rejected() {
        let e = run(b"\x7fELF\x02\x01\x01\0", Arch::ARM64).unwrap_err();
        assert!(e.contains("ELF binary"), "{e}");
        let mut bad = MH_MAGIC.to_le_bytes().to_vec();
        for x in [Arch::ARM64.cputype, Arch::ARM64.cpusubtype, MH_BUNDLE] {
            bad.extend_from_slice(&x.to_le_bytes());
        }
        let e = run(&bad, Arch::ARM64).unwrap_err();
        assert!(e.contains("word size"), "{e}");
    }
}
