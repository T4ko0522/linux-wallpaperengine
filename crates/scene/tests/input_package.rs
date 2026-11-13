use std::{io::Cursor, sync::atomic::AtomicBool};
use wallpaperengine_scene::input::{CheckedReader, ErrorKind, ReadBudget};

#[test]
fn checked_reader_reports_the_start_of_an_out_of_bounds_request() {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(16, &cancel);
    let mut reader = CheckedReader::new(Cursor::new([1, 2, 3]), &mut budget).unwrap();
    let error = reader.u32().unwrap_err();
    assert_eq!(error.kind, ErrorKind::OutOfBounds);
    assert_eq!(error.offset, 0);
}

use wallpaperengine_scene::input::{AssetName, InputLimits, PackageAssets};
fn limits() -> InputLimits {
    InputLimits {
        max_entries: 16,
        max_string_bytes: 256,
        max_table_bytes: 4096,
        max_index_bytes: 4096,
        max_asset_bytes: 1024,
    }
}
fn package() -> Vec<u8> {
    include_bytes!("fixtures/input_package/minimal.pkg").to_vec()
}
#[test]
fn package_offsets_start_after_table_and_first_duplicate_wins() {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1024, &cancel);
    let mut source = PackageAssets::new(Cursor::new(package()), limits(), &mut budget).unwrap();
    assert_eq!(source.index().data_offset(), 59);
    assert_eq!(source.index().entries().len(), 3);
    assert_eq!(
        source
            .read(&AssetName::new("a").unwrap(), &mut budget)
            .unwrap(),
        b"one"
    );
    assert_eq!(
        source
            .read(&AssetName::new("dir/b").unwrap(), &mut budget)
            .unwrap(),
        b"BC"
    );
    assert_eq!(budget.remaining(), 1024 - 59 - 5);
}

use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
use wallpaperengine_scene::input::DirectoryAssets;
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "lwe-input-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn directory_is_anchored_and_allows_only_in_root_symlinks() {
    use std::os::unix::fs::symlink;
    let temp = Temp::new();
    let root = temp.0.join("root");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a"), b"inside").unwrap();
    fs::write(temp.0.join("outside"), b"outside").unwrap();
    symlink("a", root.join("alias")).unwrap();
    symlink("../outside", root.join("escape")).unwrap();
    let source = DirectoryAssets::open(&root, limits()).unwrap();
    fs::rename(&root, temp.0.join("moved")).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a"), b"replacement").unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1024, &cancel);
    assert_eq!(
        source
            .read(&AssetName::new("a").unwrap(), &mut budget)
            .unwrap(),
        b"inside"
    );
    assert_eq!(
        source
            .read(&AssetName::new("alias").unwrap(), &mut budget)
            .unwrap(),
        b"inside"
    );
    assert!(
        source
            .read(&AssetName::new("escape").unwrap(), &mut budget)
            .is_err()
    );
}

#[test]
fn tiny_read_budget_rejects_index_allocation_before_reading_entries() {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(16, &cancel);
    let mut restricted = limits();
    restricted.max_index_bytes = 0;
    let error = wallpaperengine_scene::input::PackageIndex::parse(
        Cursor::new(package()),
        restricted,
        &mut budget,
    )
    .unwrap_err();
    assert_eq!(error.kind, ErrorKind::LimitExceeded);
    assert_eq!(error.offset, 16);
}

use wallpaperengine_scene::input::{PackageIndex, checked_range};
#[test]
fn rust_index_and_payloads_match_the_legacy_cpp_oracle() {
    use std::fmt::Write;
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(4096, &cancel);
    let bytes = package();
    let index = PackageIndex::parse(Cursor::new(&bytes), limits(), &mut budget).unwrap();
    let mut actual = format!("base {}\n", index.data_offset());
    for entry in index.entries() {
        write!(
            actual,
            "{} {} {} ",
            std::str::from_utf8(entry.name()).unwrap(),
            entry.offset(),
            entry.length()
        )
        .unwrap();
        let mut reader = CheckedReader::new(Cursor::new(&bytes), &mut budget).unwrap();
        reader.seek(entry.offset()).unwrap();
        for byte in reader.bytes(entry.length(), 1024).unwrap() {
            write!(actual, "{byte:02x}").unwrap();
        }
        actual.push('\n');
    }
    let mut assets = PackageAssets::new(Cursor::new(&bytes), limits(), &mut budget).unwrap();
    actual.push_str("lookup a ");
    for byte in assets
        .read(&AssetName::new("a").unwrap(), &mut budget)
        .unwrap()
    {
        write!(actual, "{byte:02x}").unwrap();
    }
    actual.push('\n');
    assert_eq!(actual, include_str!("fixtures/input_package/expected.txt"));
}
fn parse_error(bytes: &[u8], limits: InputLimits) -> wallpaperengine_scene::input::ParseError {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(4096, &cancel);
    PackageIndex::parse(Cursor::new(bytes), limits, &mut budget).unwrap_err()
}
#[test]
fn every_truncation_is_rejected_without_payload_reads() {
    let bytes = package();
    for end in 0..bytes.len() {
        assert!(
            std::panic::catch_unwind(|| parse_error(&bytes[..end], limits())).is_ok(),
            "end {end}"
        );
    }
}
#[test]
fn header_is_a_prefix_not_a_fabricated_version_list() {
    let mut bytes = package();
    bytes[8..12].copy_from_slice(&[0xff, 0, 1, 2]);
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1024, &cancel);
    assert!(PackageIndex::parse(Cursor::new(&bytes), limits(), &mut budget).is_ok());
    bytes[4] = b'X';
    assert_eq!(parse_error(&bytes, limits()).kind, ErrorKind::InvalidHeader);
}
#[test]
fn count_string_index_table_and_asset_limits_are_enforced() {
    let bytes = package();
    let mut bounded = limits();
    bounded.max_entries = 2;
    assert_eq!(parse_error(&bytes, bounded).kind, ErrorKind::LimitExceeded);
    bounded = limits();
    bounded.max_string_bytes = 7;
    assert_eq!(parse_error(&bytes, bounded).kind, ErrorKind::LimitExceeded);
    bounded = limits();
    bounded.max_table_bytes = 58;
    assert_eq!(parse_error(&bytes, bounded).kind, ErrorKind::LimitExceeded);
    bounded = limits();
    bounded.max_index_bytes = 1;
    assert_eq!(parse_error(&bytes, bounded).kind, ErrorKind::LimitExceeded);
    bounded = limits();
    bounded.max_asset_bytes = 2;
    assert_eq!(parse_error(&bytes, bounded).kind, ErrorKind::LimitExceeded);
    for position in [0, 12, 16, 21, 25] {
        let mut corrupt = bytes.clone();
        corrupt[position..position + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        let _ = parse_error(&corrupt, limits());
    }
}
#[test]
fn range_validation_never_wraps() {
    assert_eq!(
        checked_range(u64::MAX, 1, u64::MAX).unwrap_err().kind,
        ErrorKind::Overflow
    );
    assert_eq!(
        checked_range(9, 2, 10).unwrap_err().kind,
        ErrorKind::OutOfBounds
    );
    assert_eq!(checked_range(10, 0, 10).unwrap(), 10..10);
}
#[test]
fn names_enforce_component_boundaries_and_preserve_linux_bytes() {
    for name in [
        "", "/a", "a/", "../a", "a/../b", ".", "a/./b", "a//b", "a\0b",
    ] {
        assert!(AssetName::new(name).is_err(), "{name:?}");
    }
    assert_eq!(AssetName::new(vec![0xff]).unwrap().as_bytes(), &[0xff]);
}
#[test]
fn payload_reads_share_a_cumulative_budget_and_cancellation() {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(65, &cancel);
    let mut source = PackageAssets::new(Cursor::new(package()), limits(), &mut budget).unwrap();
    let a = AssetName::new("a").unwrap();
    source.read(&a, &mut budget).unwrap();
    source.read(&a, &mut budget).unwrap();
    assert_eq!(
        source.read(&a, &mut budget).unwrap_err().kind,
        ErrorKind::LimitExceeded
    );
    cancel.store(true, Ordering::Relaxed);
    assert_eq!(
        source.read(&a, &mut budget).unwrap_err().kind,
        ErrorKind::Cancelled
    );
    assert_eq!(
        PackageIndex::parse(Cursor::new(package()), limits(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
}
#[test]
fn a_short_or_interrupted_stream_is_read_exactly_and_observes_cancellation() {
    use std::io::{self, Read, Seek, SeekFrom};
    struct Short<'a> {
        cursor: Cursor<Vec<u8>>,
        calls: u32,
        cancel: &'a AtomicBool,
        cancel_at: u32,
    }
    impl Read for Short<'_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            self.calls += 1;
            if self.calls == self.cancel_at {
                self.cancel.store(true, Ordering::Relaxed);
            }
            if self.calls == 1 {
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.cursor.read(&mut out[..1])
        }
    }
    impl Seek for Short<'_> {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.cursor.seek(pos)
        }
    }
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1024, &cancel);
    let source = Short {
        cursor: Cursor::new(package()),
        calls: 0,
        cancel: &cancel,
        cancel_at: 999,
    };
    let index = PackageIndex::parse(source, limits(), &mut budget).unwrap();
    assert_eq!(index.data_offset(), 59);
    let source = Short {
        cursor: Cursor::new(package()),
        calls: 0,
        cancel: &cancel,
        cancel_at: 3,
    };
    let error = PackageIndex::parse(source, limits(), &mut budget).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert_eq!(error.offset, 2);
}
#[test]
fn package_root_read_is_bounded_and_truncation_after_indexing_is_rejected() {
    let temp = Temp::new();
    fs::write(temp.0.join("scene.pkg"), package()).unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1024, &cancel);
    let root = DirectoryAssets::open(&temp.0, limits()).unwrap();
    let mut source = root
        .package(&AssetName::new("scene.pkg").unwrap(), &mut budget)
        .unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(temp.0.join("scene.pkg"))
        .unwrap()
        .set_len(60)
        .unwrap();
    assert_eq!(
        source
            .read(&AssetName::new("a").unwrap(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::OutOfBounds
    );
    assert_eq!(
        source
            .read(&AssetName::new("absent").unwrap(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
    assert_eq!(
        root.read(&AssetName::new("missing").unwrap(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::Io(std::io::ErrorKind::NotFound)
    );
}
#[test]
fn directories_devices_and_oversize_assets_are_not_read() {
    let temp = Temp::new();
    fs::create_dir(temp.0.join("sub")).unwrap();
    fs::write(temp.0.join("big"), [0; 1025]).unwrap();
    let root = DirectoryAssets::open(&temp.0, limits()).unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(2048, &cancel);
    assert_eq!(
        root.read(&AssetName::new("sub").unwrap(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::NotRegularFile
    );
    assert_eq!(
        root.read(&AssetName::new("big").unwrap(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::LimitExceeded
    );
    let devices = DirectoryAssets::open("/dev", limits()).unwrap();
    assert_eq!(
        devices
            .read(&AssetName::new("null").unwrap(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::NotRegularFile
    );
    assert_eq!(budget.remaining(), 2048);
}

#[test]
fn replacing_a_package_path_cannot_rebind_its_validated_index() {
    let temp = Temp::new();
    let path = temp.0.join("scene.pkg");
    fs::write(&path, package()).unwrap();
    let root = DirectoryAssets::open(&temp.0, limits()).unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1024, &cancel);
    let mut source = root
        .package(&AssetName::new("scene.pkg").unwrap(), &mut budget)
        .unwrap();
    fs::rename(&path, temp.0.join("old.pkg")).unwrap();
    fs::write(&path, b"unrelated replacement").unwrap();
    assert_eq!(
        source
            .read(&AssetName::new("a").unwrap(), &mut budget)
            .unwrap(),
        b"one"
    );
}
#[test]
fn magic_links_are_rejected_even_when_their_target_is_a_regular_file() {
    use std::os::fd::AsRawFd;
    let temp = Temp::new();
    fs::write(temp.0.join("file"), b"data").unwrap();
    let file = fs::File::open(temp.0.join("file")).unwrap();
    let root = DirectoryAssets::open("/proc/self/fd", limits()).unwrap();
    let name = AssetName::new(file.as_raw_fd().to_string()).unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1024, &cancel);
    assert!(root.read(&name, &mut budget).is_err());
}
#[test]
fn concurrent_symlink_replacement_never_reads_the_sibling_prefix_root() {
    use std::os::unix::fs::symlink;
    let temp = Temp::new();
    let root = temp.0.join("root");
    let sibling = temp.0.join("root-other");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&sibling).unwrap();
    fs::write(root.join("file"), b"inside").unwrap();
    fs::write(sibling.join("file"), b"outside").unwrap();
    symlink("file", root.join("link")).unwrap();
    let assets = DirectoryAssets::open(&root, limits()).unwrap();
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(8192, &cancel);
    let name = AssetName::new("link").unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for i in 0..200 {
                symlink(
                    if i % 2 == 0 {
                        "../root-other/file"
                    } else {
                        "file"
                    },
                    root.join("next"),
                )
                .unwrap();
                fs::rename(root.join("next"), root.join("link")).unwrap();
            }
        });
        for _ in 0..200 {
            if let Ok(bytes) = assets.read(&name, &mut budget) {
                assert_eq!(bytes, b"inside");
            }
        }
    });
}
#[test]
fn empty_package_and_zero_length_entry_at_eof_are_valid() {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1024, &cancel);
    let empty = [4, 0, 0, 0, b'P', b'K', b'G', b'V', 0, 0, 0, 0];
    assert!(
        PackageIndex::parse(Cursor::new(empty), limits(), &mut budget)
            .unwrap()
            .entries()
            .is_empty()
    );
    let mut bytes = package();
    bytes[21..25].copy_from_slice(&8u32.to_le_bytes());
    bytes[25..29].copy_from_slice(&0u32.to_le_bytes());
    let mut source = PackageAssets::new(Cursor::new(bytes), limits(), &mut budget).unwrap();
    assert!(
        source
            .read(&AssetName::new("a").unwrap(), &mut budget)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn nonregular_device_is_rejected_before_read_open() {
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(1024, &cancel);
    let root = DirectoryAssets::open("/dev", limits()).unwrap();
    assert_eq!(
        root.read(&AssetName::new("null").unwrap(), &mut budget)
            .unwrap_err()
            .kind,
        ErrorKind::NotRegularFile
    );
    assert_eq!(budget.remaining(), 1024);
    assert!(
        matches!(DirectoryAssets::open("/dev/null", limits()), Err(e) if e.kind == ErrorKind::NotRegularFile)
    );
}

#[test]
fn unused_noncanonical_package_names_do_not_reject_valid_entries() {
    let bytes = include_bytes!("fixtures/input_package/raw-names.pkg");
    let cancel = AtomicBool::new(false);
    let mut budget = ReadBudget::new(4096, &cancel);
    let mut assets = PackageAssets::new(Cursor::new(bytes), limits(), &mut budget).unwrap();
    let payload = assets
        .read(&AssetName::new("a").unwrap(), &mut budget)
        .unwrap();
    let actual = format!(
        "lookup a {}\n",
        payload
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    );
    assert_eq!(
        actual,
        include_str!("fixtures/input_package/raw-names-expected.txt")
    );
    for raw in [
        b"./unused".as_slice(),
        b"../unused",
        b"/unused",
        b"",
        b"x\0y",
        b"\xff",
    ] {
        assert!(assets.index().find(raw).is_some());
        assert!(assets.read(raw, &mut budget).unwrap().is_empty());
    }
    let mut bad = bytes.to_vec();
    let table_end = assets.index().data_offset() as usize;
    bad[table_end - 8..table_end - 4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(parse_error(&bad, limits()).kind, ErrorKind::OutOfBounds);
}
