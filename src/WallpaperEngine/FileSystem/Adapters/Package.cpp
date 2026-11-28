#include <cerrno>
#include <fstream>
#include <limits>
#include <memory>
#include <stdexcept>
#include <string_view>
#include <sys/stat.h>
#include <system_error>
#include <unistd.h>

#include "Package.h"

#include "WallpaperEngine/Assets/AssetLoadException.h"
#include "WallpaperEngine/Data/Parsers/PackageParser.h"
#include "WallpaperEngine/Data/Utils/BinaryReader.h"
#include "WallpaperEngine/Data/Utils/MemoryStream.h"

#include <algorithm>

using namespace WallpaperEngine::FileSystem;
using namespace WallpaperEngine::FileSystem::Adapters;

ReadStreamSharedPtr PackageAdapter::open (const std::filesystem::path& path) const {
    // find the file entry
    const auto it = std::ranges::find_if (this->package->files, [&path] (const auto& file) {
	return file->filename == path.string ();
    });

    if (it == this->package->files.end ()) {
	throw std::filesystem::filesystem_error ("Cannot find file", path, std::error_code ());
    }

    // read file into memory
    auto buffer = std::make_unique<char[]> (it->get ()->length);

    // go to the file's position and read into the buffer
    this->package->file->base ().seekg (it->get ()->offset + this->package->baseOffset, std::ios::beg);
    this->package->file->next (buffer.get (), it->get ()->length);

    // create a memory stream and return that
    return std::make_shared<MemoryStream> (std::move (buffer), it->get ()->length);
}

bool PackageAdapter::exists (const std::filesystem::path& path) const {
    for (const auto& file : this->package->files) {
	if (file->filename == path.string ()) {
	    return true;
	}
    }

    return false;
}

std::filesystem::path PackageAdapter::physicalPath (const std::filesystem::path& path) const {
    throw std::filesystem::filesystem_error ("Package adapter does not support realpath", path, std::error_code ());
}

bool PackageFactory::handlesMountpoint (const std::filesystem::path& path) const {
    try {
	const auto finalpath = std::filesystem::canonical (path);
	const auto status = std::filesystem::status (finalpath);

	return std::filesystem::exists (finalpath) && std::filesystem::is_regular_file (status)
	    && finalpath.extension () == ".pkg";
    } catch (std::filesystem::filesystem_error&) {
	return false;
    }
}

AdapterSharedPtr PackageFactory::create (const std::filesystem::path& path) const {
    const auto stream = std::make_shared<std::ifstream> (path, std::ios::binary);
    auto package = Data::Parsers::PackageParser::parse (stream);

    return std::make_unique<PackageAdapter> (std::move (package));
}

std::optional<lwe_scene_package_entry> HostPackageAdapter::lookup (const std::filesystem::path& path) const {
    std::string_view name = path.native ();
    if (name.starts_with ('/')) {
	name.remove_prefix (1);
    }
    if (name.empty ()) {
	return std::nullopt;
    }
    lwe_scene_package_entry entry { .fd = -1, .reserved = 0, .offset = 0, .length = 0 };
    const auto status = m_source.lookup (m_source.userdata, m_mount, { name.data (), name.size () }, &entry);
    if (status == LWE_SCENE_PACKAGE_MISSING) {
	return std::nullopt;
    }
    if (status != LWE_SCENE_PACKAGE_FOUND || entry.reserved != 0 || entry.fd < 0) {
	throw std::runtime_error ("Host package lookup failed for " + path.string ());
    }
    return entry;
}

ReadStreamSharedPtr HostPackageAdapter::open (const std::filesystem::path& path) const {
    const auto entry = lookup (path);
    if (!entry) {
	throw std::filesystem::filesystem_error (
	    "Cannot find file", path, std::make_error_code (std::errc::no_such_file_or_directory)
	);
    }

    struct stat info {};
    if (fstat (entry->fd, &info) != 0) {
	throw std::system_error (errno, std::generic_category (), "Cannot stat host package");
    }
    if (!S_ISREG (info.st_mode) || info.st_size < 0) {
	throw std::runtime_error ("Expected a regular host package file");
    }
    const auto fileSize = static_cast<uint64_t> (info.st_size);
    if (entry->offset > fileSize || entry->length > fileSize - entry->offset
	|| entry->length > std::numeric_limits<size_t>::max ()
	|| entry->length > std::numeric_limits<ptrdiff_t>::max ()) {
	throw std::runtime_error ("Invalid host package entry range");
    }
    // The checked range fits off_t because the regular file size does.
    const auto length = static_cast<size_t> (entry->length);
    auto buffer = std::make_unique_for_overwrite<char[]> (length);
    size_t read = 0;
    while (read < length) {
	const auto count
	    = pread (entry->fd, buffer.get () + read, length - read, static_cast<off_t> (entry->offset + read));
	if (count < 0) {
	    if (errno == EINTR) {
		continue;
	    }
	    throw std::system_error (errno, std::generic_category (), "Cannot read host package");
	}
	if (count == 0) {
	    throw std::runtime_error ("Host package entry ended during read");
	}
	read += static_cast<size_t> (count);
    }
    return std::make_shared<MemoryStream> (std::move (buffer), length);
}

bool HostPackageAdapter::exists (const std::filesystem::path& path) const { return lookup (path).has_value (); }

std::filesystem::path HostPackageAdapter::physicalPath (const std::filesystem::path& path) const {
    throw std::filesystem::filesystem_error ("Package adapter does not support realpath", path, std::error_code ());
}
