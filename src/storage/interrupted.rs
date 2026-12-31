//! A SIGKILL can leave a short physical write even with Immediate durability.
//! The WAL alone cannot tell that apart from damage to an acknowledged batch.
//! Only a live writer can leave an intent for its exact pre-commit boundary.
use std::error::Error;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::OFlags;

use super::{StorageError, hash, layout};

const INTENT: &str = ".pending-wal";
const BLOCK: usize = 32 * 1024;

pub(super) fn latest(root: &Path) -> io::Result<(usize, File)> {
    let dir = root.join("kv/wal");
    if !fs::symlink_metadata(&dir)?.is_dir() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut last = None;
    for entry in fs::read_dir(&dir)? {
        let name = entry?.file_name();
        if let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".wal")) {
            let n = id
                .parse::<usize>()
                .map_err(|_| io::ErrorKind::InvalidData)?;
            last = last.max(Some(n));
        }
    }
    let id = last.ok_or(io::ErrorKind::NotFound)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(dir.join(format!("{id:020}.wal")))?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((id, file))
}

fn witness(id: usize, wal: &Metadata, offset: u64) -> io::Result<String> {
    // The marker is deliberately not a second durability log. Never trust it
    // across a reboot, a restored checkpoint or a replacement segment.
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    Ok(hash(
        format!("{boot}/{id}/{}/{}/{offset}", wal.dev(), wal.ino()).as_bytes(),
    ))
}

#[derive(Default)]
pub(super) struct Intent {
    file: Option<File>,
    pub(super) sequence: Option<u64>,
}

impl Intent {
    pub(super) fn arm(&mut self, root: &Path, seq: u64) -> io::Result<()> {
        let (id, wal) = latest(root)?;
        let meta = wal.metadata()?;
        let proof = witness(id, &meta, meta.len())?;
        // One private inode per open writer. A short write can be overwritten
        // on retry, and a late cleanup cannot unlink a successor's marker.
        if self.file.is_none() {
            self.file = Some(
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(root.join(INTENT))?,
            );
        }
        #[cfg(test)]
        super::crash_tests::native_open::checkpoint(&root.join(INTENT));
        self.file
            .as_ref()
            .unwrap()
            .write_all_at(proof.as_bytes(), 0)?;
        self.sequence = Some(seq);
        Ok(())
    }

    pub(super) fn clear(&mut self) -> super::Result<()> {
        if self.sequence.is_some() {
            self.file
                .as_ref()
                .unwrap()
                .set_len(0)
                .map_err(|_| StorageError::new("COMMIT_RESULT_UNKNOWN"))?;
            self.sequence = None;
        }
        Ok(())
    }
}

fn pending(root: &Path) -> io::Result<Option<File>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(root.join(INTENT))
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.nlink() != 1
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o777 != 0o600
        || meta.len() > 64
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(file))
}

pub(super) fn clear_stale(root: &Path) -> io::Result<()> {
    if pending(root)?.is_some() {
        fs::remove_file(root.join(INTENT))?;
    }
    Ok(())
}

pub(super) fn recover(root: &Path, failure: &StorageError) -> super::Result<bool> {
    let Some(surrealkv::Error::WalCorruption {
        segment_id, offset, ..
    }) = failure.source().and_then(|e| e.downcast_ref())
    else {
        return Ok(false);
    };
    // Strict replay has released the native flock. Exclude every other
    // opener, including older binaries, before checking any recovery state.
    layout::directory(&root.join("kv"))?;
    let lock = layout::LockedFile(
        OpenOptions::new()
            .read(true)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
            .open(root.join("kv/LOCK"))?,
    );
    let lock_meta = lock.metadata()?;
    if !lock_meta.is_file()
        || lock_meta.nlink() != 1
        || lock_meta.uid() != rustix::process::geteuid().as_raw()
    {
        return Ok(false);
    }
    lock.try_lock()
        .map_err(|_| StorageError::new("STORAGE_BUSY"))?;
    let Some(marker) = pending(root)? else {
        return Ok(false);
    };
    if marker.metadata()?.len() != 64 {
        return Ok(false);
    }
    let mut intent = [0; 64];
    marker.read_exact_at(&mut intent, 0)?;
    let (id, wal) = latest(root)?;
    let meta = wal.metadata()?;
    let start = *offset as u64;
    // All supported native revisions rotate after successful replay, even
    // if the opener does not know about our marker. Never repair older logs.
    if *segment_id != id || intent != witness(id, &meta, start)?.as_bytes() {
        return Ok(false);
    }
    // Only consider one Full fragment with a seven-byte header. Decline
    // complete records (including checksum errors) and cross-block batches.
    let room = BLOCK - offset % BLOCK;
    let size = meta.len().saturating_sub(start);
    if size < 7 || size >= room as u64 {
        return Ok(false);
    }
    let mut tail = vec![0; size as usize];
    wal.read_exact_at(&mut tail, start)?;
    let expected = 7 + u16::from_be_bytes([tail[4], tail[5]]) as usize;
    if tail[6] != 1 || expected <= tail.len() || expected > room {
        return Ok(false);
    }
    // The native CRC covers type and payload, excluding the length. A valid
    // prefix can be a complete record whose length alone was damaged.
    let mut crc = crc32fast::Hasher::new();
    for byte in &tail[6..] {
        crc.update(std::slice::from_ref(byte));
        if crc.clone().finalize().to_be_bytes() == tail[..4] {
            return Ok(false);
        }
    }
    // Persist only the unacknowledged suffix, never duplicate the whole WAL.
    static COPY_ID: AtomicU64 = AtomicU64::new(0);
    let saved = root.join(format!(
        "interrupted-{id}-{start}-{}-{}-{}",
        std::process::id(),
        COPY_ID.fetch_add(1, Ordering::Relaxed),
        hash(&tail)
    ));
    layout::write_new(&saved, &tail)?;
    layout::sync_dir(root)?;
    wal.set_len(start)?;
    wal.sync_all()?;
    fs::remove_file(root.join(INTENT))?;
    Ok(true)
}
