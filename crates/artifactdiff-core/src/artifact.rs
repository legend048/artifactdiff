use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::CompareError;
use crate::path::{os_str_bytes, ArtifactPath};
use crate::spool::{ManagedBytes, ReadSeek, SpooledData, SpooledFile};

const FORMAT_PROBE_LEN: usize = 8192;

/// Filesystem entry classification obtained without following symlinks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Regular,
    Directory,
    Symlink,
    Fifo,
    Socket,
    CharDevice,
    BlockDevice,
    Other,
}

impl FileKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::Directory => "directory",
            Self::Symlink => "symlink",
            Self::Fifo => "fifo",
            Self::Socket => "socket",
            Self::CharDevice => "char_device",
            Self::BlockDevice => "block_device",
            Self::Other => "other",
        }
    }
}

/// Detected artifact format (v0.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Raw,
    Text,
    Directory,
    Zip,
    Tar,
    Gzip,
    Bzip2,
    Xz,
    Zstd,
    Elf,
    Pe,
    MachO,
    Ar,
}

/// Backing storage for an artifact.
#[derive(Debug, Clone)]
pub enum ArtifactSource {
    File(PathBuf),
    Bytes(Vec<u8>),
    Managed(Arc<ManagedBytes>),
    TempFile(Arc<SpooledFile>),
}

/// Metadata observed without following symlinks or opening special files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactMeta {
    pub file_kind: FileKind,
    pub size: Option<u64>,
    pub symlink_target: Option<Vec<u8>>,
}

/// An input artifact ready for inspection or comparison.
#[derive(Debug, Clone)]
pub struct Artifact {
    pub path: ArtifactPath,
    pub source: ArtifactSource,
    pub meta: ArtifactMeta,
    pub format: Format,
}

impl Artifact {
    /// Inspect a filesystem path using `symlink_metadata`.
    ///
    /// Never follows symlinks and never opens directories, symlinks, FIFOs,
    /// sockets, or device nodes.
    pub fn from_path(path: &Path) -> Result<Self, CompareError> {
        let display = path.to_string_lossy().into_owned();
        let metadata = fs::symlink_metadata(path).map_err(|e| CompareError::io(&display, e))?;
        let file_kind = classify_file_type(&metadata);
        let artifact_path = ArtifactPath::from_fs_path(path);

        match file_kind {
            FileKind::Regular => {
                let size = metadata.len();
                let format = probe_file_format(path, &display)?;
                Ok(Self {
                    path: artifact_path,
                    source: ArtifactSource::File(path.to_path_buf()),
                    meta: ArtifactMeta {
                        file_kind,
                        size: Some(size),
                        symlink_target: None,
                    },
                    format,
                })
            }
            FileKind::Directory => Ok(Self {
                path: artifact_path,
                source: ArtifactSource::File(path.to_path_buf()),
                meta: ArtifactMeta {
                    file_kind,
                    size: None,
                    symlink_target: None,
                },
                format: Format::Directory,
            }),
            FileKind::Symlink => {
                let target = fs::read_link(path).map_err(|e| CompareError::io(&display, e))?;
                Ok(Self {
                    path: artifact_path,
                    source: ArtifactSource::File(path.to_path_buf()),
                    meta: ArtifactMeta {
                        file_kind,
                        size: None,
                        symlink_target: Some(os_str_bytes(target.as_os_str()).to_vec()),
                    },
                    format: Format::Raw,
                })
            }
            other => Ok(Self {
                path: artifact_path,
                source: ArtifactSource::File(path.to_path_buf()),
                meta: ArtifactMeta {
                    file_kind: other,
                    size: None,
                    symlink_target: None,
                },
                format: Format::Raw,
            }),
        }
    }

    /// Build an in-memory artifact for testing or nested byte slices.
    pub fn from_bytes(path: ArtifactPath, bytes: Vec<u8>) -> Self {
        let probe_len = bytes.len().min(FORMAT_PROBE_LEN);
        let format = detect_format_from_sample(&bytes[..probe_len]);
        let size = u64::try_from(bytes.len()).ok();
        Self {
            path,
            source: ArtifactSource::Bytes(bytes),
            meta: ArtifactMeta {
                file_kind: FileKind::Regular,
                size,
                symlink_target: None,
            },
            format,
        }
    }

    /// Build an artifact backed by bounded [`SpooledData`] (managed memory or temp file).
    pub fn from_spooled(path: ArtifactPath, spooled: SpooledData) -> Result<Self, CompareError> {
        let display = path.display_escaped();
        let sample = spooled.probe_prefix(FORMAT_PROBE_LEN, &display)?;
        let format = detect_format_from_sample(&sample);
        let size = spooled.len();
        let source = match spooled {
            SpooledData::InMemory(m) => ArtifactSource::Managed(m),
            SpooledData::TempFile(t) => ArtifactSource::TempFile(t),
        };
        Ok(Self {
            path,
            source,
            meta: ArtifactMeta {
                file_kind: FileKind::Regular,
                size: Some(size),
                symlink_target: None,
            },
            format,
        })
    }

    /// Open a fresh sequential reader over regular file, spooled, or in-memory content.
    ///
    /// Refuses to open non-regular filesystem entries.
    pub fn open_reader(&self) -> Result<Box<dyn Read>, CompareError> {
        if self.meta.file_kind != FileKind::Regular {
            return Err(CompareError::InvalidInput(format!(
                "refusing to open non-regular artifact {} ({})",
                self.path.display_escaped(),
                self.meta.file_kind.as_str()
            )));
        }
        match &self.source {
            ArtifactSource::File(path) => {
                let file = File::open(path)
                    .map_err(|e| CompareError::io(self.path.display_escaped(), e))?;
                Ok(Box::new(file))
            }
            ArtifactSource::Bytes(bytes) => Ok(Box::new(Cursor::new(bytes.clone()))),
            ArtifactSource::Managed(m) => {
                SpooledData::InMemory(Arc::clone(m)).open_reader(&self.path.display_escaped())
            }
            ArtifactSource::TempFile(t) => {
                SpooledData::TempFile(Arc::clone(t)).open_reader(&self.path.display_escaped())
            }
        }
    }

    /// Open a fresh seekable reader over regular file, spooled, or in-memory content.
    ///
    /// Refuses to open non-regular filesystem entries.
    pub fn open_read_seek(&self) -> Result<Box<dyn ReadSeek>, CompareError> {
        if self.meta.file_kind != FileKind::Regular {
            return Err(CompareError::InvalidInput(format!(
                "refusing to open non-regular artifact {} ({})",
                self.path.display_escaped(),
                self.meta.file_kind.as_str()
            )));
        }
        match &self.source {
            ArtifactSource::File(path) => {
                let file = File::open(path)
                    .map_err(|e| CompareError::io(self.path.display_escaped(), e))?;
                Ok(Box::new(file))
            }
            ArtifactSource::Bytes(bytes) => Ok(Box::new(Cursor::new(bytes.clone()))),
            ArtifactSource::Managed(m) => {
                SpooledData::InMemory(Arc::clone(m)).open_read_seek(&self.path.display_escaped())
            }
            ArtifactSource::TempFile(t) => {
                SpooledData::TempFile(Arc::clone(t)).open_read_seek(&self.path.display_escaped())
            }
        }
    }
}

fn classify_file_type(metadata: &fs::Metadata) -> FileKind {
    let ft = metadata.file_type();
    if ft.is_symlink() {
        return FileKind::Symlink;
    }
    if ft.is_dir() {
        return FileKind::Directory;
    }
    if ft.is_file() {
        return FileKind::Regular;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if ft.is_fifo() {
            return FileKind::Fifo;
        }
        if ft.is_socket() {
            return FileKind::Socket;
        }
        if ft.is_char_device() {
            return FileKind::CharDevice;
        }
        if ft.is_block_device() {
            return FileKind::BlockDevice;
        }
    }
    FileKind::Other
}

fn probe_file_format(path: &Path, display: &str) -> Result<Format, CompareError> {
    let mut file = File::open(path).map_err(|e| CompareError::io(display, e))?;
    let mut buf = [0u8; FORMAT_PROBE_LEN];
    let mut total = 0usize;
    while total < buf.len() {
        match file.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(CompareError::io(display, e)),
        }
    }
    Ok(detect_format_from_sample(&buf[..total]))
}

/// Detect artifact format from validated leading magic bytes and structure.
///
/// Extensions are ignored; detection is strictly content-based.
pub fn detect_format_from_sample(sample: &[u8]) -> Format {
    if sample.is_empty() {
        return Format::Raw;
    }

    // ELF magic bytes: 0x7f 'E' 'L' 'F'.
    if sample.len() >= 4 && &sample[..4] == b"\x7fELF" {
        return Format::Elf;
    }

    // PE/COFF: DOS "MZ" header with e_lfanew pointing to "PE\0\0" signature.
    if sample.len() >= 64 && &sample[..2] == b"MZ" {
        let e_lfanew =
            u32::from_le_bytes([sample[60], sample[61], sample[62], sample[63]]) as usize;
        if e_lfanew
            .checked_add(4)
            .is_some_and(|end| end <= sample.len() && &sample[e_lfanew..e_lfanew + 4] == b"PE\0\0")
        {
            return Format::Pe;
        }
    }

    // Mach-O 32/64-bit magic (both endiannesses). Does not claim 0xcafebabe
    // because that collides with Java class files.
    if sample.len() >= 28
        && matches!(
            &sample[..4],
            [0xfe, 0xed, 0xfa, 0xce]
                | [0xce, 0xfa, 0xed, 0xfe]
                | [0xfe, 0xed, 0xfa, 0xcf]
                | [0xcf, 0xfa, 0xed, 0xfe]
        )
    {
        return Format::MachO;
    }

    // Unix ar archive / Debian .deb magic: "!<arch>\n".
    if sample.len() >= 8 && &sample[..8] == b"!<arch>\n" {
        return Format::Ar;
    }

    // Gzip header magic (RFC 1952): ID1=0x1f, ID2=0x8b, CM=0x08 (deflate).
    if sample.len() >= 3 && sample[0] == 0x1f && sample[1] == 0x8b && sample[2] == 0x08 {
        return Format::Gzip;
    }

    // Bzip2 header magic: "BZh" followed by block size digit '1'..='9'.
    if sample.len() >= 4 && &sample[..3] == b"BZh" && (b'1'..=b'9').contains(&sample[3]) {
        return Format::Bzip2;
    }

    // XZ stream magic (RFC-less specification): 0xFD '7' 'z' 'X' 'Z' 0x00.
    if sample.len() >= 6 && &sample[..6] == b"\xfd7zXZ\x00" {
        return Format::Xz;
    }

    // Zstandard frame magic (RFC 8878): 0xFD2FB528 little-endian.
    if sample.len() >= 4 && &sample[..4] == b"\x28\xb5\x2f\xfd" {
        return Format::Zstd;
    }

    // ZIP local file header, empty archive EOCD, or spanned archive marker.
    if sample.len() >= 4
        && matches!(
            &sample[..4],
            [b'P', b'K', 0x03, 0x04] | [b'P', b'K', 0x05, 0x06] | [b'P', b'K', 0x07, 0x08]
        )
    {
        return Format::Zip;
    }

    // POSIX ustar / GNU tar header magic at offset 257 with header checksum validation.
    if is_tar_header(sample) {
        return Format::Tar;
    }

    let valid_text = match std::str::from_utf8(sample) {
        Ok(s) => s,
        Err(err) => {
            if err.error_len().is_some() {
                return Format::Raw;
            }
            match std::str::from_utf8(&sample[..err.valid_up_to()]) {
                Ok(s) => s,
                Err(_) => return Format::Raw,
            }
        }
    };
    if valid_text.bytes().any(is_binary_control_byte) {
        Format::Raw
    } else {
        Format::Text
    }
}

fn is_tar_header(sample: &[u8]) -> bool {
    if sample.len() < 265 {
        return false;
    }
    let magic = &sample[257..263];
    let has_ustar = magic == b"ustar\0" || &sample[257..265] == b"ustar  \0";
    if !has_ustar {
        return false;
    }
    if sample.len() < 512 {
        return true;
    }
    let header = &sample[..512];
    let Some(expected) = parse_tar_octal(&header[148..156]) else {
        return false;
    };
    let mut unsigned_sum: u64 = 0;
    let mut signed_sum: i64 = 0;
    for (idx, &byte) in header.iter().enumerate() {
        let effective = if (148..156).contains(&idx) {
            b' '
        } else {
            byte
        };
        unsigned_sum += u64::from(effective);
        signed_sum += i64::from(effective as i8);
    }
    expected == unsigned_sum || (signed_sum >= 0 && expected == signed_sum as u64)
}

fn parse_tar_octal(field: &[u8]) -> Option<u64> {
    let mut value: u64 = 0;
    let mut saw_digit = false;
    for &b in field {
        if b == 0 || b == b' ' {
            if saw_digit {
                break;
            }
            continue;
        }
        if !(b'0'..=b'7').contains(&b) {
            return None;
        }
        saw_digit = true;
        value = value.checked_mul(8)?.checked_add(u64::from(b - b'0'))?;
    }
    if saw_digit {
        Some(value)
    } else {
        None
    }
}

fn is_binary_control_byte(b: u8) -> bool {
    matches!(b, 0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x1A | 0x1C..=0x1F)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_detection_distinguishes_text_binary_and_archives() {
        assert_eq!(detect_format_from_sample(b""), Format::Raw);
        assert_eq!(detect_format_from_sample(b"hello\r\nworld\n"), Format::Text);
        assert_eq!(detect_format_from_sample(b"hello\x00world"), Format::Raw);
        assert_eq!(detect_format_from_sample(b"\xff\xfe\x00\x00"), Format::Raw);
        assert_eq!(
            detect_format_from_sample("héllo\n".as_bytes()),
            Format::Text
        );
        assert_eq!(
            detect_format_from_sample(b"\x1b[31mred\x1b[0m"),
            Format::Text
        );
        assert_eq!(
            detect_format_from_sample(b"\x1f\x8b\x08\x00\x00\x00\x00\x00"),
            Format::Gzip
        );
        assert_eq!(
            detect_format_from_sample(b"PK\x03\x04\x14\x00\x00\x00"),
            Format::Zip
        );
        assert_eq!(
            detect_format_from_sample(b"PK\x05\x06\x00\x00\x00\x00"),
            Format::Zip
        );

        let mut tar_hdr = [0u8; 512];
        tar_hdr[0..5].copy_from_slice(b"hello");
        tar_hdr[257..263].copy_from_slice(b"ustar\0");
        tar_hdr[263..265].copy_from_slice(b"00");
        tar_hdr[148..156].fill(b' ');
        let sum: u64 = tar_hdr.iter().map(|&b| u64::from(b)).sum();
        let chk = format!("{sum:06o}\0 ");
        tar_hdr[148..156].copy_from_slice(chk.as_bytes());
        assert_eq!(detect_format_from_sample(&tar_hdr), Format::Tar);

        // Corrupted checksum should fall back to raw.
        tar_hdr[148] = b'9';
        assert_eq!(detect_format_from_sample(&tar_hdr), Format::Raw);

        assert_eq!(
            detect_format_from_sample(b"\x7fELF\x02\x01\x01\x00"),
            Format::Elf
        );
        assert_eq!(
            detect_format_from_sample(b"!<arch>\ndebian-binary/"),
            Format::Ar
        );
        assert_eq!(
            detect_format_from_sample(b"\xfd7zXZ\x00\x00\x04"),
            Format::Xz
        );
        assert_eq!(
            detect_format_from_sample(b"\x28\xb5\x2f\xfd\x00\x58"),
            Format::Zstd
        );
        assert_eq!(
            detect_format_from_sample(b"BZh9\x31\x41\x59\x26"),
            Format::Bzip2
        );

        // PE binary: MZ + e_lfanew=0x40 + "PE\0\0".
        let mut pe = vec![0u8; 68];
        pe[0..2].copy_from_slice(b"MZ");
        pe[60..64].copy_from_slice(&64u32.to_le_bytes());
        pe[64..68].copy_from_slice(b"PE\0\0");
        assert_eq!(detect_format_from_sample(&pe), Format::Pe);

        // Plain text starting with "MZ" must still detect as Text.
        assert_eq!(
            detect_format_from_sample(b"MZ hello world this is plain text"),
            Format::Text
        );

        // Mach-O 64-bit little-endian header magic.
        let mut macho = vec![0u8; 32];
        macho[0..4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
        assert_eq!(detect_format_from_sample(&macho), Format::MachO);
    }
}
