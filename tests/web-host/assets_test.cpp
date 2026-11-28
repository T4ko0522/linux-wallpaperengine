#include "assets.h"

#include <array>
#include <atomic>
#include <cstdlib>
#include <fcntl.h>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <linux/fs.h>
#include <optional>
#include <stdexcept>
#include <string>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <thread>
#include <unistd.h>

namespace fs = std::filesystem;
using web_host::AssetFile;
using web_host::AssetRoot;

namespace {
class Fixture {
public:
    Fixture () {
	char directory[] = "/tmp/web-host-assets-test-XXXXXX";
	if (!mkdtemp (directory)) {
	    throw std::runtime_error ("fixture directory creation failed");
	}
	path = directory;
	fs::create_directory (path / "wallpaper");
    }

    ~Fixture () {
	std::error_code error;
	fs::remove_all (path, error);
    }

    fs::path path;
};

void check (bool success, const char* message) {
    if (!success) {
	throw std::runtime_error (message);
    }
}

void writeFile (const fs::path& path, const char* contents) {
    std::ofstream stream (path);
    stream.exceptions (std::ios::failbit | std::ios::badbit);
    stream << contents;
    stream.close ();
}

std::string readFile (AssetFile& file) {
    std::array<char, 3> buffer {};
    std::string bytes;
    while (const auto count = file.read (buffer.data (), buffer.size ())) {
	bytes.append (buffer.data (), count);
    }
    return bytes;
}

void readAfterReplacement (const fs::path& directory, const AssetRoot& root) {
    writeFile (directory / "replace", "first contents");
    auto openFile = root.open ("replace");
    fs::remove (directory / "replace");
    writeFile (directory / "replace", "new contents");
    check (openFile.size () == 14, "initial size changed after replacing the pathname");
    check (readFile (openFile) == "first contents", "opened file followed a later pathname replacement");
    auto duplicate = openFile.duplicate ();
    check (readFile (duplicate) == "first contents", "duplicated file did not restart at offset zero");
}

void rejected (const AssetRoot& root, const std::string& path) {
    try {
	auto unexpected = root.open (path);
    } catch (const std::runtime_error&) {
	return;
    }
    throw std::runtime_error ("unexpectedly opened " + path);
}

void constrainResolution (const fs::path& directory, const AssetRoot& root) {
    writeFile (directory / "inside", "inside contents");
    writeFile (directory.parent_path () / "outside", "outside contents");
    fs::create_symlink ("inside", directory / "inside-link");
    fs::create_symlink ("../outside", directory / "outside-link");
    auto allowed = root.open ("inside-link");
    check (readFile (allowed) == "inside contents", "relative in-root symlink did not resolve");
    try {
	auto unexpected = root.open ("inside-link", true);
	throw std::logic_error ("property file followed a symlink");
    } catch (const std::system_error&) { }

    rejected (root, "outside-link");
    rejected (root, "../outside");
    rejected (root, (directory / "inside").string ());
    rejected (root, std::string ("inside\0extra", 12));
    rejected (AssetRoot ("/proc/self"), "exe");
    rejected (root, ".");
    check (mkfifo ((directory / "fifo").c_str (), 0600) == 0, "fixture FIFO creation failed");
    rejected (root, "fifo");
}

void pinnedDirectory (const fs::path& directory) {
    fs::create_directory (directory / "selected");
    writeFile (directory / "selected" / "image", "selected image");
    const AssetRoot selected (directory, "selected");
    fs::rename (directory / "selected", directory / "moved");
    fs::create_directory_symlink (directory.parent_path (), directory / "selected");
    auto image = selected.open ("image");
    check (readFile (image) == "selected image", "directory followed replacement path");
    rejected (selected, "../outside");
    const auto rootLink = directory.parent_path () / "preset-root-link";
    fs::create_directory_symlink (directory, rootLink);
    try {
	const AssetRoot unexpected (rootLink, AssetRoot::RootPolicy::NoSymlinks);
	throw std::logic_error ("preset root followed a symlink");
    } catch (const std::system_error&) { }
}

void concurrentLinkReplacement (const fs::path& directory, const AssetRoot& root) {
    const auto first = directory / "changing";
    const auto second = directory / "alternate";
    fs::create_symlink ("inside", first);
    fs::create_symlink ("../outside", second);
    std::atomic<unsigned> exchanges = 0;
    std::atomic<bool> failed = false;
    std::jthread replace ([&] (std::stop_token stop) {
	while (!stop.stop_requested ()) {
	    if (syscall (SYS_renameat2, AT_FDCWD, first.c_str (), AT_FDCWD, second.c_str (), RENAME_EXCHANGE) < 0) {
		failed = true;
		return;
	    }
	    ++exchanges;
	}
    });
    while (exchanges == 0 && !failed) {
	std::this_thread::yield ();
    }

    unsigned accepted = 0;
    for (unsigned attempt = 0; attempt < 2048 && !failed; ++attempt) {
	std::optional<AssetFile> file;
	try {
	    file.emplace (root.open ("changing"));
	} catch (const std::runtime_error&) {
	    continue;
	}
	check (readFile (*file) == "inside contents", "an exchanged link returned contents outside the root");
	++accepted;
    }
    replace.request_stop ();
    replace.join ();
    check (!failed && exchanges > 1, "concurrent symlink replacement did not run");
    check (accepted > 0, "no in-root open succeeded during replacement");
    std::cout << "checked 2048 opens during " << exchanges << " link exchanges (" << accepted << " in-root reads)\n";
}
}

int main () try {
    const Fixture fixture;
    const auto directory = fixture.path / "wallpaper";
    const AssetRoot root (directory);
    readAfterReplacement (directory, root);
    std::cout << "opened file survived pathname replacement\n";
    constrainResolution (directory, root);
    pinnedDirectory (directory);
    std::cout << "in-root link opened, escape paths, magic link, and special files rejected\n";
    concurrentLinkReplacement (directory, root);
} catch (const std::exception& error) {
    std::cerr << error.what () << '\n';
    return 1;
}
