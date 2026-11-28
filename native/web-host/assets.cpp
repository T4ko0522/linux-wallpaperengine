#include "assets.h"

#include <algorithm>
#include <cerrno>
#include <fcntl.h>
#include <linux/openat2.h>
#include <stdexcept>
#include <string_view>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <system_error>
#include <unistd.h>
#include <utility>

namespace web_host {
namespace {
    bool validRelativePath (std::string_view path) {
	if (path.empty () || path.front () == '/' || path.find ('\0') != path.npos) {
	    return false;
	}
	for (;;) {
	    const auto slash = path.find ('/');
	    if (path.substr (0, slash) == "..") {
		return false;
	    }
	    if (slash == path.npos) {
		return true;
	    }
	    path.remove_prefix (slash + 1);
	}
    }
}

AssetRoot::AssetRoot (const std::filesystem::path& root) {
    if (root.native ().find ('\0') != std::string::npos) {
	throw std::runtime_error ("invalid wallpaper root");
    }
    fd_ = ::open (root.c_str (), O_RDONLY | O_DIRECTORY | O_CLOEXEC);
    if (fd_ < 0) {
	throw std::system_error (errno, std::generic_category (), "open wallpaper root");
    }
}

AssetRoot::AssetRoot (const std::filesystem::path& root, RootPolicy) {
    if (!root.is_absolute () || root.native ().find ('\0') != std::string::npos) {
	throw std::runtime_error ("invalid preset root");
    }
    const open_how request {
	.flags = O_RDONLY | O_DIRECTORY | O_CLOEXEC,
	.mode = 0,
	.resolve = RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS,
    };
    do {
	fd_ = static_cast<int> (syscall (SYS_openat2, AT_FDCWD, root.c_str (), &request, sizeof request));
    } while (fd_ < 0 && errno == EINTR);
    if (fd_ < 0) {
	throw std::system_error (errno, std::generic_category (), "open preset root");
    }
}

AssetRoot::AssetRoot (const std::filesystem::path& root, const std::string& directory) :
    AssetRoot (root, RootPolicy::NoSymlinks) {
    if (!validRelativePath (directory)) {
	close (fd_);
	fd_ = -1;
	throw std::runtime_error ("invalid wallpaper directory");
    }
    const open_how request {
	.flags = O_RDONLY | O_DIRECTORY | O_CLOEXEC,
	.mode = 0,
	.resolve = RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS | RESOLVE_NO_SYMLINKS,
    };
    int fd;
    do {
	fd = static_cast<int> (syscall (SYS_openat2, fd_, directory.c_str (), &request, sizeof request));
    } while (fd < 0 && errno == EINTR);
    const int error = errno;
    close (fd_);
    fd_ = -1;
    if (fd < 0) {
	throw std::system_error (error, std::generic_category (), "open wallpaper directory");
    }
    fd_ = fd;
}

AssetRoot::~AssetRoot () { close (fd_); }

AssetFile AssetRoot::open (const std::string& relativePath, bool noSymlinks) const {
    if (!validRelativePath (relativePath)) {
	throw std::runtime_error ("invalid wallpaper asset path");
    }
    const open_how request {
	.flags = O_RDONLY | O_CLOEXEC | O_NONBLOCK | O_NOCTTY,
	.mode = 0,
	.resolve = static_cast<uint64_t> (RESOLVE_BENEATH | RESOLVE_NO_MAGICLINKS | (noSymlinks ? RESOLVE_NO_SYMLINKS : 0)),
    };
    int fd;
    do {
	fd = static_cast<int> (syscall (SYS_openat2, fd_, relativePath.c_str (), &request, sizeof request));
    } while (fd < 0 && errno == EINTR);
    if (fd < 0) {
	throw std::system_error (errno, std::generic_category (), "open wallpaper asset");
    }

    struct stat status {};
    if (fstat (fd, &status) < 0) {
	const int error = errno;
	close (fd);
	throw std::system_error (error, std::generic_category (), "stat wallpaper asset");
    }
    if (!S_ISREG (status.st_mode) || status.st_size < 0) {
	close (fd);
	throw std::runtime_error ("wallpaper asset is not a regular file");
    }
    return AssetFile (fd, status.st_size);
}

AssetFile AssetFile::duplicate () const {
    const int fd = fcntl (fd_, F_DUPFD_CLOEXEC, 0);
    if (fd < 0) {
	throw std::system_error (errno, std::generic_category (), "duplicate wallpaper asset");
    }
    return AssetFile (fd, size_);
}

AssetFile::AssetFile (AssetFile&& other) noexcept :
    fd_ (std::exchange (other.fd_, -1)), size_ (other.size_), offset_ (other.offset_) { }

AssetFile& AssetFile::operator= (AssetFile&& other) noexcept {
    if (this != &other) {
	if (fd_ >= 0) {
	    close (fd_);
	}
	fd_ = std::exchange (other.fd_, -1);
	size_ = other.size_;
	offset_ = other.offset_;
    }
    return *this;
}

AssetFile::~AssetFile () {
    if (fd_ >= 0) {
	close (fd_);
    }
}

int AssetFile::read (void* buffer, int count) {
    if (fd_ < 0 || count < 0 || (!buffer && count > 0)) {
	throw std::runtime_error ("invalid wallpaper asset read");
    }
    const auto limit = std::min<int64_t> (count, size_ - offset_);
    if (limit == 0) {
	return 0;
    }
    ssize_t bytes;
    do {
	bytes = pread (fd_, buffer, static_cast<size_t> (limit), offset_);
    } while (bytes < 0 && errno == EINTR);
    if (bytes < 0) {
	throw std::system_error (errno, std::generic_category (), "read wallpaper asset");
    }
    offset_ += bytes;
    return static_cast<int> (bytes);
}
}
