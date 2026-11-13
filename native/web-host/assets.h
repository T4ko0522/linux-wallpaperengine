#pragma once

#include <cstdint>
#include <filesystem>
#include <string>

namespace web_host {
class AssetRoot;

class AssetFile {
public:
    AssetFile (const AssetFile&) = delete;
    AssetFile& operator= (const AssetFile&) = delete;
    AssetFile (AssetFile&& other) noexcept;
    AssetFile& operator= (AssetFile&& other) noexcept;
    ~AssetFile ();

    int64_t size () const noexcept { return size_; }
    int read (void* buffer, int count);

private:
    friend class AssetRoot;
    AssetFile (int fd, int64_t size) noexcept : fd_ (fd), size_ (size) { }

    int fd_;
    int64_t size_;
    int64_t offset_ = 0;
};

class AssetRoot {
public:
    explicit AssetRoot (const std::filesystem::path& root);
    AssetRoot (const AssetRoot&) = delete;
    AssetRoot& operator= (const AssetRoot&) = delete;
    ~AssetRoot ();

    AssetFile open (const std::string& relativePath) const;

private:
    int fd_;
};
}
