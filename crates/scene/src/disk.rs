use crate::budget::{Budget, BudgetError, Reservation};
use serde::Deserialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::{
    ffi::c_int,
    fs::{self, File, FileTimes, OpenOptions},
    io::{self, Read, Write},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant, SystemTime},
};

const MAGIC: &[u8] = b"LWESCN01";
const HEADER_LEN: usize = MAGIC.len() + 32;
const MAX_JSON_BYTES: usize = 32 * 1024 * 1024;
const SUFFIX: &str = ".lwe-conversion";
const TEMP_PREFIX: &str = ".lwe-conversion.pending.";
const LOCK_EX: c_int = 2;
const LOCK_NB: c_int = 4;
const LOCK_TIMEOUT: Duration = Duration::from_secs(2);

unsafe extern "C" {
    fn flock(fd: c_int, operation: c_int) -> c_int;
}

/// Cache operations hold an exclusive advisory lock on the directory inode.
pub(crate) struct DiskCache {
    directory: PathBuf,
    limit: u64,
    initialized: bool,
}

#[derive(Debug)]
pub(crate) enum DiskLoadError {
    Io(io::Error),
    Budget(BudgetError),
}

impl From<io::Error> for DiskLoadError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl DiskCache {
    pub(crate) fn new(directory: PathBuf, limit: u64) -> Self {
        Self {
            directory,
            limit,
            initialized: false,
        }
    }

    pub(crate) fn load_reserved(
        &mut self,
        key: &str,
        compiler: &str,
        variant: &str,
        budget: &Budget,
    ) -> Result<Option<(String, Reservation)>, DiskLoadError> {
        let path = self.entry_path(key)?;
        let Some(_directory_lock) = self.lock_directory()? else {
            self.initialized = false;
            return Ok(None);
        };
        if !self.initialized {
            self.trim(0)?;
            self.initialized = true;
        }
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let max_bytes = self.limit.min((HEADER_LEN + MAX_JSON_BYTES) as u64);
        if !metadata.is_file() || metadata.len() <= HEADER_LEN as u64 || metadata.len() > max_bytes
        {
            return Ok(None);
        }
        let mut file = File::open(path)?;
        let mut header = [0; HEADER_LEN];
        if let Err(error) = file.read_exact(&mut header) {
            return match error.kind() {
                io::ErrorKind::UnexpectedEof => Ok(None),
                _ => Err(error.into()),
            };
        }
        if &header[..MAGIC.len()] != MAGIC {
            return Ok(None);
        }
        let payload_bytes = (metadata.len() - HEADER_LEN as u64) as usize;
        let reservation = budget
            .reserve(payload_bytes)
            .map_err(DiskLoadError::Budget)?;
        let mut payload = vec![0; payload_bytes];
        // Detect truncation and growth, including a file changed after the size check.
        if let Err(error) = file.read_exact(&mut payload) {
            return match error.kind() {
                io::ErrorKind::UnexpectedEof => Ok(None),
                _ => Err(error.into()),
            };
        }
        if file.read(&mut [0])? != 0 || header[MAGIC.len()..] != checksum(key, &payload) {
            return Ok(None);
        }
        let Ok(json) = String::from_utf8(payload) else {
            return Ok(None);
        };
        if !validate_conversion(&json, compiler, variant) {
            return Ok(None);
        }
        file.set_times(FileTimes::new().set_modified(SystemTime::now()))?;
        Ok(Some((json, reservation)))
    }

    #[cfg(test)]
    fn load(&mut self, key: &str, compiler: &str, variant: &str) -> io::Result<Option<String>> {
        let budget = Budget::new(usize::MAX).unwrap();
        match self.load_reserved(key, compiler, variant, &budget) {
            Ok(entry) => Ok(entry.map(|(json, _)| json)),
            Err(DiskLoadError::Io(error)) => Err(error),
            Err(DiskLoadError::Budget(error)) => panic!("{error}"),
        }
    }

    pub(crate) fn store(&mut self, key: &str, json: &str) -> io::Result<()> {
        let path = self.entry_path(key)?;
        if json.is_empty() || json.len() > MAX_JSON_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "conversion JSON exceeds cache entry size bounds",
            ));
        }
        let bytes = (HEADER_LEN + json.len()) as u64;
        if bytes > self.limit {
            if !self.initialized {
                self.set_limit(self.limit)?;
            }
            return Ok(());
        }
        fs::create_dir_all(&self.directory)?;
        let _directory_lock = self
            .lock_directory()?
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        // Reserve space for the temporary file before writing any payload.
        self.trim(bytes)?;
        self.initialized = true;

        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        let temporary = self.directory.join(format!(
            "{TEMP_PREFIX}{}.{}",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        let result = (|| {
            file.write_all(MAGIC)?;
            file.write_all(&checksum(key, json.as_bytes()))?;
            file.write_all(json.as_bytes())?;
            file.sync_all()?;
            fs::rename(&temporary, path)
        })();
        if result.is_err() {
            let _ = remove_if_present(&temporary);
        }
        result
    }

    pub(crate) fn set_limit(&mut self, limit: u64) -> io::Result<()> {
        self.limit = limit;
        self.initialized = false;
        if let Some(_directory_lock) = self.lock_directory()? {
            self.trim(0)?;
            self.initialized = true;
        }
        Ok(())
    }

    fn lock_directory(&self) -> io::Result<Option<File>> {
        match fs::metadata(&self.directory) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Err(io::Error::from(io::ErrorKind::NotADirectory)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
        let directory = File::open(&self.directory)?;
        let deadline = Instant::now() + LOCK_TIMEOUT;
        loop {
            // SAFETY: The File owns this descriptor and releases the lock on drop.
            if unsafe { flock(directory.as_raw_fd(), LOCK_EX | LOCK_NB) } == 0 {
                return Ok(Some(directory));
            }
            let error = io::Error::last_os_error();
            match error.kind() {
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => {
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            format!(
                                "shader cache directory lock timed out: {}",
                                self.directory.display()
                            ),
                        ));
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                _ => return Err(error),
            }
        }
    }

    fn entry_path(&self, key: &str) -> io::Result<PathBuf> {
        if !valid_key(key) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid shader cache key",
            ));
        }
        Ok(self.directory.join(format!("{key}{SUFFIX}")))
    }

    // The caller holds the directory lock through trimming and any subsequent write.
    fn trim(&self, reserve: u64) -> io::Result<()> {
        let directory = match fs::read_dir(&self.directory) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        let remaining = self.limit - reserve;
        let mut bytes = 0u64;
        let mut entries = Vec::new();
        for entry in directory {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            // All cooperating writers hold the same lock. A temporary file
            // found under the lock belongs to an interrupted write.
            if is_temporary_name(name) && entry.file_type()?.is_file() {
                remove_if_present(&entry.path())?;
                continue;
            }
            let Some(key) = name.strip_suffix(SUFFIX) else {
                continue;
            };
            if !valid_key(key) || !entry.file_type()?.is_file() {
                continue;
            }
            let metadata = entry.metadata()?;
            let size = metadata.len();
            if size <= HEADER_LEN as u64 || size > (HEADER_LEN + MAX_JSON_BYTES) as u64 {
                remove_if_present(&entry.path())?;
                continue;
            }
            bytes = bytes.saturating_add(size);
            entries.push((metadata.modified()?, entry.path(), size));
        }
        if bytes <= remaining {
            return Ok(());
        }
        entries.sort_unstable();
        for (_, path, size) in entries {
            remove_if_present(&path)?;
            bytes -= size;
            if bytes <= remaining {
                return Ok(());
            }
        }
        Ok(())
    }
}

fn is_temporary_name(name: &str) -> bool {
    name.strip_prefix(TEMP_PREFIX)
        .and_then(|suffix| suffix.split_once('.'))
        .is_some_and(|(pid, counter)| pid.parse::<u32>().is_ok() && counter.parse::<u64>().is_ok())
}

fn valid_key(key: &str) -> bool {
    key.len() == 64
        && key
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn checksum(key: &str, json: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(MAGIC);
    hash.update(key.as_bytes());
    hash.update(json);
    hash.finalize().into()
}

#[derive(Deserialize)]
struct ConversionEnvelope<'a> {
    version: u32,
    compiler_identity: &'a str,
    variant_id: &'a str,
    source_id: &'a str,
    connection_id: &'a str,
    #[serde(borrow)]
    vertex: &'a RawValue,
    #[serde(borrow)]
    fragment: &'a RawValue,
    #[serde(borrow)]
    connections: &'a RawValue,
    #[serde(borrow)]
    output: &'a RawValue,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConversionOutput<'a> {
    language: &'a str,
    version: u32,
    profile: &'a str,
}

pub(crate) fn validate_conversion(json: &str, compiler: &str, variant: &str) -> bool {
    if json.len() > MAX_JSON_BYTES || !json.trim_start().starts_with('{') {
        return false;
    }
    // Borrow the sources and reflection from the original JSON. Serde skips
    // unknown fields without materializing their values.
    let Ok(fields) = serde_json::from_str::<ConversionEnvelope<'_>>(json) else {
        return false;
    };
    let digest = |value: &str| value.strip_prefix("sha256:").is_some_and(valid_key);
    let shader = |value: &RawValue| value.get().starts_with('"') && value.get().len() > 2;
    let output = fields.output.get();
    fields.version == 1
        && fields.compiler_identity == compiler
        && fields.variant_id == variant
        && shader(fields.vertex)
        && shader(fields.fragment)
        && digest(fields.source_id)
        && digest(fields.connection_id)
        && fields.connections.get().starts_with('[')
        && output.starts_with('{')
        && serde_json::from_str::<ConversionOutput<'_>>(output).is_ok_and(|output| {
            output.language == "GLSL" && output.version == 330 && output.profile == "core"
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        path::Path,
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = loop {
                let path = std::env::temp_dir().join(format!(
                    "lwe-scene-disk-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&path) {
                    Ok(()) => break path,
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("{e}"),
                }
            };
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.path());
        }
    }

    const KEY: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OTHER_KEY: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const ID: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const COMPILER: &str = "compiler-a";

    fn conversion() -> String {
        serde_json::json!({
            "version": 1,
            "variant_id": ID,
            "compiler_identity": COMPILER,
            "vertex": "#version 330 core\nvoid main(){}\n",
            "fragment": "#version 330 core\nvoid main(){}\n",
            "source_id": ID,
            "connection_id": ID,
            "connections": [],
            "output": {"language": "GLSL", "version": 330, "profile": "core"},
        })
        .to_string()
    }

    #[test]
    fn restores_complete_conversion_after_reopen() {
        let dir = TempDir::new();
        let json = conversion();
        DiskCache::new(dir.path().to_owned(), 4096)
            .store(KEY, &json)
            .unwrap();
        let mut reopened = DiskCache::new(dir.path().to_owned(), 4096);
        assert_eq!(reopened.load(KEY, COMPILER, ID).unwrap(), Some(json));
    }

    fn entry(dir: &TempDir, key: &str) -> PathBuf {
        dir.path().join(format!("{key}{SUFFIX}"))
    }

    #[test]
    fn rejects_old_compiler_wrong_variant_and_renamed_entry() {
        let dir = TempDir::new();
        let mut cache = DiskCache::new(dir.path().to_owned(), 4096);
        cache.store(KEY, &conversion()).unwrap();
        fs::copy(entry(&dir, KEY), entry(&dir, OTHER_KEY)).unwrap();

        assert_eq!(cache.load(KEY, "compiler-b", ID).unwrap(), None);
        assert_eq!(
            cache.load(KEY, COMPILER, "different-variant").unwrap(),
            None
        );
        assert_eq!(cache.load(OTHER_KEY, COMPILER, ID).unwrap(), None);
        assert!(cache.load(KEY, COMPILER, ID).unwrap().is_some());
    }

    #[test]
    fn rejects_corruption_that_preserves_json_and_length() {
        let dir = TempDir::new();
        let mut cache = DiskCache::new(dir.path().to_owned(), 4096);
        let json = conversion();
        cache.store(KEY, &json).unwrap();

        let path = entry(&dir, KEY);
        let mut bytes = fs::read(&path).unwrap();
        let index = bytes
            .windows(b"void main".len())
            .position(|part| part == b"void main")
            .unwrap();
        bytes[index] = b'x';
        fs::write(&path, bytes).unwrap();

        assert_eq!(cache.load(KEY, COMPILER, ID).unwrap(), None);
        cache.store(KEY, &json).unwrap();
        assert_eq!(cache.load(KEY, COMPILER, ID).unwrap(), Some(json));
    }

    #[test]
    fn rejects_wrong_conversion_shape_even_with_matching_checksum() {
        let dir = TempDir::new();
        let mut cache = DiskCache::new(dir.path().to_owned(), 4096);
        let mut payload: serde_json::Value = serde_json::from_str(&conversion()).unwrap();
        payload["output"]["version"] = 450.into();
        cache.store(KEY, &payload.to_string()).unwrap();
        assert_eq!(cache.load(KEY, COMPILER, ID).unwrap(), None);

        payload["output"] = serde_json::json!(["GLSL", 330, "core"]);
        cache.store(KEY, &payload.to_string()).unwrap();
        assert_eq!(cache.load(KEY, COMPILER, ID).unwrap(), None);

        cache.store(KEY, "not JSON").unwrap();
        assert_eq!(cache.load(KEY, COMPILER, ID).unwrap(), None);
    }

    #[test]
    fn rejects_duplicate_conversion_fields() {
        let dir = TempDir::new();
        let mut cache = DiskCache::new(dir.path().to_owned(), 4096);
        let json = conversion();
        let duplicate = format!(r#"{{"version":1,{}"#, &json[1..]);

        cache.store(KEY, &duplicate).unwrap();

        assert_eq!(cache.load(KEY, COMPILER, ID).unwrap(), None);
    }

    #[test]
    fn retains_conversion_with_unknown_envelope_fields() {
        let dir = TempDir::new();
        let mut cache = DiskCache::new(dir.path().to_owned(), 4096);
        let json = conversion();
        let extended = format!(r#"{{"future_field":{{"items":[1,2,3]}},{}"#, &json[1..]);

        cache.store(KEY, &extended).unwrap();

        assert_eq!(cache.load(KEY, COMPILER, ID).unwrap(), Some(extended));
    }

    #[test]
    fn rejects_oversized_file_without_reading_payload() {
        let dir = TempDir::new();
        let mut cache = DiskCache::new(dir.path().to_owned(), u64::MAX);
        let json = conversion();
        cache.store(KEY, &json).unwrap();
        // Finish first-use trimming before enlarging the file.
        assert!(cache.load(KEY, COMPILER, ID).unwrap().is_some());

        OpenOptions::new()
            .write(true)
            .open(entry(&dir, KEY))
            .unwrap()
            .set_len((HEADER_LEN + MAX_JSON_BYTES + 1) as u64)
            .unwrap();
        assert_eq!(cache.load(KEY, COMPILER, ID).unwrap(), None);
        assert_eq!(
            fs::metadata(entry(&dir, KEY)).unwrap().len(),
            (HEADER_LEN + MAX_JSON_BYTES + 1) as u64
        );
    }

    #[test]
    fn shrink_evicts_the_least_recently_used_entry() {
        use std::time::{Duration, UNIX_EPOCH};

        let dir = TempDir::new();
        let json = conversion();
        let mut cache = DiskCache::new(dir.path().to_owned(), 4096);
        cache.store(KEY, &json).unwrap();
        cache.store(OTHER_KEY, &json).unwrap();
        let unrelated = dir.path().join("unrelated");
        fs::write(&unrelated, "keep").unwrap();
        for (key, seconds) in [(KEY, 1), (OTHER_KEY, 2)] {
            File::open(entry(&dir, key))
                .unwrap()
                .set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(seconds)))
                .unwrap();
        }

        assert!(cache.load(KEY, COMPILER, ID).unwrap().is_some());
        let one_entry = fs::metadata(entry(&dir, KEY)).unwrap().len();
        cache.set_limit(one_entry).unwrap();

        assert!(cache.load(KEY, COMPILER, ID).unwrap().is_some());
        assert_eq!(cache.load(OTHER_KEY, COMPILER, ID).unwrap(), None);
        assert_eq!(fs::read_to_string(unrelated).unwrap(), "keep");
    }

    #[test]
    fn directory_io_error_is_distinct_from_cache_miss() {
        let dir = TempDir::new();
        let invalid_dir = dir.path().join("file");
        fs::write(&invalid_dir, "").unwrap();
        let mut cache = DiskCache::new(invalid_dir, 4096);
        assert!(cache.load(KEY, COMPILER, ID).is_err());
        assert!(cache.store(KEY, &conversion()).is_err());
    }

    #[test]
    fn failed_publication_removes_temporary_file_and_allows_retry() {
        let dir = TempDir::new();
        let mut cache = DiskCache::new(dir.path().to_owned(), 4096);
        let blocked_path = entry(&dir, KEY);
        fs::create_dir(&blocked_path).unwrap();

        assert!(cache.store(KEY, &conversion()).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        fs::remove_dir(blocked_path).unwrap();
        cache.store(KEY, &conversion()).unwrap();
        assert!(cache.load(KEY, COMPILER, ID).unwrap().is_some());
    }

    #[test]
    fn trimming_clears_abandoned_temporary_files() {
        let dir = TempDir::new();
        let abandoned = dir.path().join(format!("{TEMP_PREFIX}123.4"));
        let unrelated = dir.path().join(format!("{TEMP_PREFIX}notes"));
        fs::write(&abandoned, "interrupted write").unwrap();
        fs::write(&unrelated, "keep").unwrap();

        let mut cache = DiskCache::new(dir.path().to_owned(), 4096);
        cache.set_limit(2048).unwrap();

        assert!(!abandoned.exists());
        assert_eq!(fs::read_to_string(unrelated).unwrap(), "keep");
    }

    #[test]
    fn disk_hit_requires_and_retains_exact_payload_budget() {
        let dir = TempDir::new();
        let json = conversion();
        let mut cache = DiskCache::new(dir.path().to_owned(), 4096);
        cache.store(KEY, &json).unwrap();
        let budget = Budget::new(json.len()).unwrap();
        let other = budget.reserve(1).unwrap();

        assert!(matches!(
            cache.load_reserved(KEY, COMPILER, ID, &budget),
            Err(DiskLoadError::Budget(BudgetError::Capacity))
        ));
        assert_eq!(budget.used(), 1);
        drop(other);

        let (restored, charge) = cache
            .load_reserved(KEY, COMPILER, ID, &budget)
            .unwrap()
            .unwrap();
        assert_eq!(restored, json);
        assert_eq!(budget.used(), restored.capacity());
        drop(restored);
        drop(charge);
        assert_eq!(budget.used(), 0);

        assert!(
            cache
                .load_reserved(KEY, "old-compiler", ID, &budget)
                .unwrap()
                .is_none()
        );
        assert_eq!(budget.used(), 0);
    }

    #[test]
    #[ignore = "subprocess entry point for the directory lock test"]
    fn disk_cache_child() {
        let Some(dir) = std::env::var_os("LWE_TEST_DISK_CACHE_DIR").map(PathBuf::from) else {
            return;
        };
        let key = std::env::var("LWE_TEST_DISK_CACHE_KEY").unwrap();
        let json = conversion();
        let limit = (HEADER_LEN + json.len()) as u64;
        fs::write(dir.join(format!("{key}.ready")), "").unwrap();
        let deadline = Instant::now() + Duration::from_secs(6);
        while !dir.join("start").exists() {
            assert!(
                Instant::now() < deadline,
                "parent must release the start barrier"
            );
            thread::sleep(Duration::from_millis(5));
        }
        DiskCache::new(dir, limit).store(&key, &json).unwrap();
    }

    #[test]
    fn concurrent_processes_wait_for_directory_lock_and_share_disk_limit() {
        let dir = TempDir::new();
        let lock = File::open(dir.path()).unwrap();
        // SAFETY: The open directory owns the descriptor for the whole lock lifetime.
        assert_eq!(unsafe { flock(lock.as_raw_fd(), LOCK_EX) }, 0);
        let mut children = [KEY, OTHER_KEY].map(|key| {
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--ignored",
                    "--exact",
                    "disk::tests::disk_cache_child",
                    "--nocapture",
                ])
                .env("LWE_TEST_DISK_CACHE_DIR", dir.path())
                .env("LWE_TEST_DISK_CACHE_KEY", key)
                .stdout(Stdio::null())
                .spawn()
                .unwrap()
        });
        let ready = || {
            [KEY, OTHER_KEY]
                .iter()
                .all(|key| dir.path().join(format!("{key}.ready")).exists())
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        let both_ready = ready();
        fs::write(dir.path().join("start"), "").unwrap();
        let deadline = Instant::now() + Duration::from_millis(250);
        let published = loop {
            if [KEY, OTHER_KEY].iter().any(|key| entry(&dir, key).exists()) {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            thread::sleep(Duration::from_millis(5));
        };
        drop(lock);

        let completed = children.each_mut().map(|child| {
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status.success();
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
                thread::sleep(Duration::from_millis(5));
            }
        });
        assert!(both_ready, "both subprocesses must reach the cache");
        assert!(
            !published,
            "cache publication bypassed the held directory lock"
        );
        assert_eq!(completed, [true, true]);
        let json = conversion();
        let mut cache = DiskCache::new(dir.path().to_owned(), (HEADER_LEN + json.len()) as u64);
        assert_eq!(
            [KEY, OTHER_KEY]
                .iter()
                .filter(|key| entry(&dir, key).exists())
                .count(),
            1
        );
        assert!(
            [KEY, OTHER_KEY]
                .iter()
                .any(|key| cache.load(key, COMPILER, ID).unwrap().as_ref() == Some(&json))
        );
    }

    #[test]
    fn an_unreleased_lock_times_out_and_does_not_publish() {
        let dir = TempDir::new();
        let lock = File::open(dir.path()).unwrap();
        assert_eq!(unsafe { flock(lock.as_raw_fd(), LOCK_EX) }, 0);
        let path = dir.path().to_owned();
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            let result = DiskCache::new(path, u64::MAX).store(KEY, &conversion());
            sender.send(result).unwrap();
        });
        let result = receiver.recv_timeout(Duration::from_secs(5));
        drop(lock);
        worker.join().unwrap();
        assert_eq!(result.unwrap().unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(!entry(&dir, KEY).exists());
    }
}
