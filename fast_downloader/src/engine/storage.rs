use std::fs::OpenOptions;
use std::path::Path;
use anyhow::Result;

/// Manages zero-cost in-place pre-allocation and concurrent positional writes
pub struct StorageWriter;

impl StorageWriter {
    /// Pre-allocates destination file to expected Content-Length.
    ///
    /// On NTFS the file is marked sparse first. A plain `set_len` leaves the
    /// file's "valid data length" at 0, so the first write near the end of the
    /// file (where a split connection starts) makes Windows write zeros over
    /// the whole gap before it — hundreds of MB of extra disk I/O that slowed
    /// segmented downloads and the ffmpeg merge right after them.
    pub fn preallocate(path: &Path, total_size: u64) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        mark_sparse(&file);
        file.set_len(total_size)?;
        Ok(())
    }
}

#[cfg(windows)]
fn mark_sparse(file: &std::fs::File) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::FSCTL_SET_SPARSE;
    let mut returned = 0u32;
    // Best effort: FAT32 / exFAT have no sparse files (they still work, just slower).
    let _ = unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            FSCTL_SET_SPARSE,
            None,
            0,
            None,
            0,
            Some(&mut returned),
            None,
        )
    };
}

#[cfg(not(windows))]
fn mark_sparse(_file: &std::fs::File) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preallocate_sets_length_and_keeps_written_data() {
        let dir = std::env::temp_dir().join(format!("fd_st_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.bin");
        std::fs::write(&p, b"hello").unwrap();
        StorageWriter::preallocate(&p, 4096).unwrap();
        let got = std::fs::read(&p).unwrap();
        assert_eq!(got.len(), 4096);
        assert_eq!(&got[..5], b"hello", "resume keeps bytes already written");
        assert!(got[5..].iter().all(|b| *b == 0), "unwritten ranges read as zeros");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
