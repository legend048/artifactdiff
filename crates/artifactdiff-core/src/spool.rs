use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::Arc;

use tempfile::NamedTempFile;

use crate::budget::{BudgetExceeded, BudgetTracker, MemoryGuard, TempGuard};
use crate::error::CompareError;

const SPOOL_CHUNK_SIZE: usize = 64 * 1024;
/// Default threshold before spooling transitions from managed memory to temp disk.
pub const DEFAULT_IN_MEMORY_SPOOL_LIMIT: u64 = 256 * 1024;

/// Combined `Read + Seek` trait object helper.
pub trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

/// In-memory bytes backed by an RAII [`MemoryGuard`].
#[derive(Debug)]
pub struct ManagedBytes {
    bytes: Vec<u8>,
    _guard: MemoryGuard,
}

impl ManagedBytes {
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

struct ManagedBytesReader {
    data: Arc<ManagedBytes>,
    pos: u64,
}

impl Read for ManagedBytesReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let slice = self.data.as_slice();
        let len = slice.len() as u64;
        if self.pos >= len {
            return Ok(0);
        }
        let start = usize::try_from(self.pos).unwrap_or(slice.len());
        let avail = &slice[start..];
        let n = avail.len().min(buf.len());
        buf[..n].copy_from_slice(&avail[..n]);
        self.pos = self.pos.saturating_add(n as u64);
        Ok(n)
    }
}

impl Seek for ManagedBytesReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let len = self.data.len() as i128;
        let target = match pos {
            SeekFrom::Start(offset) => i128::from(offset),
            SeekFrom::End(offset) => len.saturating_add(i128::from(offset)),
            SeekFrom::Current(offset) => i128::from(self.pos).saturating_add(i128::from(offset)),
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid seek to a negative position",
            ));
        }
        let new_pos = u64::try_from(target).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "seek position overflowed u64")
        })?;
        self.pos = new_pos;
        Ok(new_pos)
    }
}

/// Temporary seekable file allocated exclusively in OS temp storage.
///
/// The backing file is unlinked and its [`TempGuard`] budget reservation is
/// released automatically when the last `Arc<SpooledFile>` drops.
#[derive(Debug)]
pub struct SpooledFile {
    file: NamedTempFile,
    _guard: TempGuard,
    len: u64,
}

impl SpooledFile {
    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Open an independent read-only handle at offset 0.
    pub fn open_read(&self) -> io::Result<File> {
        self.file.reopen()
    }
}

/// Bounded seekable storage holding either managed bytes or a temp file.
#[derive(Debug, Clone)]
pub enum SpooledData {
    InMemory(Arc<ManagedBytes>),
    TempFile(Arc<SpooledFile>),
}

impl SpooledData {
    pub fn len(&self) -> u64 {
        match self {
            Self::InMemory(m) => m.len() as u64,
            Self::TempFile(t) => t.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn open_reader(&self, display_path: &str) -> Result<Box<dyn Read>, CompareError> {
        match self {
            Self::InMemory(m) => Ok(Box::new(ManagedBytesReader {
                data: Arc::clone(m),
                pos: 0,
            })),
            Self::TempFile(t) => {
                let file = t
                    .open_read()
                    .map_err(|e| CompareError::io(display_path, e))?;
                Ok(Box::new(file))
            }
        }
    }

    pub fn open_read_seek(&self, display_path: &str) -> Result<Box<dyn ReadSeek>, CompareError> {
        match self {
            Self::InMemory(m) => Ok(Box::new(ManagedBytesReader {
                data: Arc::clone(m),
                pos: 0,
            })),
            Self::TempFile(t) => {
                let file = t
                    .open_read()
                    .map_err(|e| CompareError::io(display_path, e))?;
                Ok(Box::new(file))
            }
        }
    }

    /// Read up to `max_len` leading bytes for format probing without loading all content.
    pub fn probe_prefix(
        &self,
        max_len: usize,
        display_path: &str,
    ) -> Result<Vec<u8>, CompareError> {
        match self {
            Self::InMemory(m) => {
                let slice = m.as_slice();
                let n = slice.len().min(max_len);
                Ok(slice[..n].to_vec())
            }
            Self::TempFile(t) => {
                let mut file = t
                    .open_read()
                    .map_err(|e| CompareError::io(display_path, e))?;
                let mut buf = vec![0u8; max_len];
                let mut filled = 0usize;
                while filled < max_len {
                    match file.read(&mut buf[filled..]) {
                        Ok(0) => break,
                        Ok(n) => filled += n,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => return Err(CompareError::io(display_path, e)),
                    }
                }
                buf.truncate(filled);
                Ok(buf)
            }
        }
    }
}

/// Output of [`spool_reader_bounded`].
#[derive(Debug)]
pub struct SpoolResult {
    pub data: SpooledData,
    pub blake3: String,
    pub size: u64,
}

/// Stream a reader into bounded storage while computing its BLAKE3 digest.
///
/// Data stays in managed memory up to `max_in_memory` bytes (capped by the
/// remaining managed-memory budget) and spills to an OS temporary file guarded
/// by [`TempGuard`] if larger. Budget exhaustion returns `Ok(Err(exceeded))`
/// without leaking reservations or temp files.
pub fn spool_reader_bounded(
    reader: &mut dyn Read,
    display_path: &str,
    budget: &Arc<BudgetTracker>,
    max_in_memory: u64,
    count_as_expanded: bool,
) -> Result<Result<SpoolResult, BudgetExceeded>, CompareError> {
    let mem_cap = max_in_memory.min(budget.config().max_memory_bytes);
    let mut mem_guard = match budget.reserve_memory(0) {
        Ok(g) => Some(g),
        Err(e) => return Ok(Err(e)),
    };
    let mut buf_data: Vec<u8> = Vec::new();
    let mut temp_file: Option<(NamedTempFile, TempGuard)> = None;
    let mut hasher = blake3::Hasher::new();
    let mut total_size: u64 = 0;

    let mut chunk = vec![0u8; SPOOL_CHUNK_SIZE];
    loop {
        if let Err(exceeded) = budget.check_deadline() {
            return Ok(Err(exceeded));
        }

        let n = match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(CompareError::io(display_path, e)),
        };

        let n_u64 = n as u64;
        budget.record_bytes_read(n_u64);
        if count_as_expanded {
            if let Err(exceeded) = budget.record_expanded_bytes(n_u64) {
                return Ok(Err(exceeded));
            }
        }

        let slice = &chunk[..n];
        hasher.update(slice);

        let next_total = match total_size.checked_add(n_u64) {
            Some(v) => v,
            None => {
                return Err(CompareError::InvalidInput(format!(
                    "spooled size overflowed u64 for {display_path}"
                )));
            }
        };

        if let Some((ref mut file, ref mut tguard)) = temp_file {
            if let Err(exceeded) = tguard.grow(n_u64) {
                return Ok(Err(exceeded));
            }
            file.write_all(slice)
                .map_err(|e| CompareError::io(display_path, e))?;
        } else if next_total <= mem_cap
            && mem_guard
                .as_mut()
                .is_some_and(|guard| guard.grow(n_u64).is_ok())
        {
            buf_data.extend_from_slice(slice);
        } else {
            // Spill existing in-memory bytes plus current chunk to OS temp storage.
            let tguard = match budget.reserve_temp(next_total) {
                Ok(g) => g,
                Err(exceeded) => return Ok(Err(exceeded)),
            };
            let mut file = NamedTempFile::new().map_err(|e| CompareError::io("<tempfile>", e))?;
            if !buf_data.is_empty() {
                file.write_all(&buf_data)
                    .map_err(|e| CompareError::io(display_path, e))?;
            }
            file.write_all(slice)
                .map_err(|e| CompareError::io(display_path, e))?;
            buf_data = Vec::new();
            // Release managed memory reservation immediately after spilling.
            mem_guard = None;
            temp_file = Some((file, tguard));
        }

        total_size = next_total;
    }

    let digest = hasher.finalize().to_hex().to_string();
    let data = if let Some((mut file, guard)) = temp_file {
        file.flush()
            .map_err(|e| CompareError::io(display_path, e))?;
        SpooledData::TempFile(Arc::new(SpooledFile {
            file,
            _guard: guard,
            len: total_size,
        }))
    } else {
        let guard = match mem_guard {
            Some(g) => g,
            None => match budget.reserve_memory(0) {
                Ok(g) => g,
                Err(e) => return Ok(Err(e)),
            },
        };
        buf_data.shrink_to_fit();
        SpooledData::InMemory(Arc::new(ManagedBytes {
            bytes: buf_data,
            _guard: guard,
        }))
    };

    Ok(Ok(SpoolResult {
        data,
        blake3: digest,
        size: total_size,
    }))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use crate::budget::{BudgetConfig, BudgetResource};

    use super::*;

    #[test]
    fn spools_in_memory_then_releases_on_drop() {
        let budget = BudgetTracker::new(BudgetConfig {
            max_memory_bytes: 1024 * 1024,
            ..BudgetConfig::default()
        });
        let payload = vec![b'a'; 1000];
        let mut reader = Cursor::new(payload.clone());
        let res = spool_reader_bounded(&mut reader, "test", &budget, 4096, true)
            .unwrap()
            .unwrap();
        assert!(matches!(res.data, SpooledData::InMemory(_)));
        assert_eq!(res.size, 1000);
        assert_eq!(res.blake3, blake3::hash(&payload).to_hex().to_string());
        assert_eq!(budget.live_memory_bytes(), 1000);
        assert_eq!(budget.snapshot().expanded_bytes, 1000);
        drop(res);
        assert_eq!(budget.live_memory_bytes(), 0);
    }

    #[test]
    fn spills_to_temp_file_and_releases_budget() {
        let budget = BudgetTracker::new(BudgetConfig {
            max_memory_bytes: 1024,
            max_temp_bytes: 1024 * 1024,
            ..BudgetConfig::default()
        });
        let payload = vec![b'z'; 5000];
        let mut reader = Cursor::new(payload.clone());
        let res = spool_reader_bounded(&mut reader, "big", &budget, 512, true)
            .unwrap()
            .unwrap();
        assert!(matches!(res.data, SpooledData::TempFile(_)));
        assert_eq!(res.size, 5000);
        assert_eq!(budget.live_memory_bytes(), 0);
        assert_eq!(budget.live_temp_bytes(), 5000);

        let mut read_back = Vec::new();
        res.data
            .open_reader("big")
            .unwrap()
            .read_to_end(&mut read_back)
            .unwrap();
        assert_eq!(read_back, payload);

        drop(res);
        assert_eq!(budget.live_temp_bytes(), 0);
    }

    #[test]
    fn enforces_expanded_and_temp_limits() {
        let budget = BudgetTracker::new(BudgetConfig {
            max_expanded_bytes: 100,
            ..BudgetConfig::default()
        });
        let mut reader = Cursor::new(vec![1u8; 200]);
        let err = spool_reader_bounded(&mut reader, "bomb", &budget, 1024, true)
            .unwrap()
            .unwrap_err();
        assert_eq!(err.resource, BudgetResource::ExpandedBytes);
        assert_eq!(budget.live_memory_bytes(), 0);

        let budget2 = BudgetTracker::new(BudgetConfig {
            max_memory_bytes: 10,
            max_temp_bytes: 50,
            ..BudgetConfig::default()
        });
        let mut reader2 = Cursor::new(vec![1u8; 200]);
        let err2 = spool_reader_bounded(&mut reader2, "temp", &budget2, 10, true)
            .unwrap()
            .unwrap_err();
        assert_eq!(err2.resource, BudgetResource::TempStorage);
        assert_eq!(budget2.live_temp_bytes(), 0);
    }
}
