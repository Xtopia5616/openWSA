/*
 * Copyright 2026 The OpenWSA Project
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *      http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

// OpenWSA 客机共享目录 FUSE 守护进程（ADR-0013 方案 B1）。
//
// 直接实现 Linux 内核 /dev/fuse 协议（<linux/fuse.h>），不引入外部 libfuse 依赖；
// 挂载点 /mnt/openwsa/<alias>，并在宿主存在共享目录时绑定暴露到
// /data/media/0/OpenWSA，由 MediaProvider FUSE 透出到 /storage/emulated/0/OpenWSA。
// 所有元数据与分块读写经 vsock 5001 复用现有 FS_* 协议与宿主通信。

#define LOG_TAG "OpenWsaShareFs"

#include <android/log.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/fuse.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mount.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/uio.h>
#include <unistd.h>

#include <algorithm>
#include <atomic>
#include <string>
#include <unordered_map>
#include <vector>

#ifndef AF_VSOCK
#define AF_VSOCK 40
#endif
#ifndef VMADDR_CID_HOST
#define VMADDR_CID_HOST 2
#endif

#define ALOGI(...) __android_log_print(ANDROID_LOG_INFO, LOG_TAG, __VA_ARGS__)
#define ALOGW(...) __android_log_print(ANDROID_LOG_WARN, LOG_TAG, __VA_ARGS__)
#define ALOGE(...) __android_log_print(ANDROID_LOG_ERROR, LOG_TAG, __VA_ARGS__)

namespace {

constexpr const char* kMountRoot = "/mnt/openwsa";
constexpr const char* kMediaParent = "/data/media/0";
constexpr const char* kMediaMount = "/data/media/0/OpenWSA";
constexpr unsigned int kDataPort = 5001;
constexpr uint32_t kMediaRwUid = 1023;
constexpr uint32_t kMediaRwGid = 1023;
constexpr size_t kMaxChunkBytes = 1024 * 1024;
constexpr size_t kFuseBufBytes = 2 * 1024 * 1024;
constexpr size_t kMaxLineBytes = 4 * 1024 * 1024;

std::atomic<bool> gStop{false};

struct SockaddrVm {
    sa_family_t family;
    unsigned short reserved1;
    unsigned int port;
    unsigned int cid;
    unsigned char zero[sizeof(struct sockaddr) - sizeof(sa_family_t) - sizeof(unsigned short) -
                       sizeof(unsigned int) - sizeof(unsigned int)];
};

void handleSignal(int) {
    gStop.store(true);
}

std::string jsonEscape(const std::string& input) {
    std::string out;
    out.reserve(input.size() + 8);
    out.push_back('"');
    for (unsigned char c : input) {
        switch (c) {
            case '"': out.append("\\\""); break;
            case '\\': out.append("\\\\"); break;
            case '\n': out.append("\\n"); break;
            case '\r': out.append("\\r"); break;
            case '\t': out.append("\\t"); break;
            default:
                if (c < 0x20) {
                    char buf[8];
                    snprintf(buf, sizeof(buf), "\\u%04x", c);
                    out.append(buf);
                } else {
                    out.push_back(static_cast<char>(c));
                }
                break;
        }
    }
    out.push_back('"');
    return out;
}

bool findJsonValue(const std::string& json, const char* key, size_t* pos) {
    const std::string needle = std::string("\"") + key + "\"";
    size_t searchFrom = 0;
    while (searchFrom < json.size()) {
        size_t at = json.find(needle, searchFrom);
        if (at == std::string::npos) {
            return false;
        }
        size_t colon = at + needle.size();
        while (colon < json.size() && (json[colon] == ' ' || json[colon] == '\t')) {
            ++colon;
        }
        if (colon < json.size() && json[colon] == ':') {
            size_t valPos = colon + 1;
            while (valPos < json.size() && (json[valPos] == ' ' || json[valPos] == '\t')) {
                ++valPos;
            }
            *pos = valPos;
            return true;
        }
        searchFrom = at + needle.size();
    }
    return false;
}

bool jsonBool(const std::string& json, const char* key, bool* out) {
    size_t pos = 0;
    if (!findJsonValue(json, key, &pos)) {
        return false;
    }
    if (json.compare(pos, 4, "true") == 0) {
        *out = true;
        return true;
    }
    if (json.compare(pos, 5, "false") == 0) {
        *out = false;
        return true;
    }
    return false;
}

bool jsonU64(const std::string& json, const char* key, uint64_t* out) {
    size_t pos = 0;
    if (!findJsonValue(json, key, &pos)) {
        return false;
    }
    char* end = nullptr;
    unsigned long long parsed = strtoull(json.c_str() + pos, &end, 10);
    if (end == json.c_str() + pos) {
        return false;
    }
    *out = static_cast<uint64_t>(parsed);
    return true;
}

std::string parseJsonStringAt(const std::string& json, size_t pos, size_t* endPos = nullptr) {
    if (pos >= json.size() || json[pos] != '"') {
        if (endPos) *endPos = pos;
        return std::string();
    }
    std::string out;
    size_t i = pos + 1;
    for (; i < json.size(); ++i) {
        char c = json[i];
        if (c == '\\' && i + 1 < json.size()) {
            char next = json[++i];
            switch (next) {
                case 'n': out.push_back('\n'); break;
                case 'r': out.push_back('\r'); break;
                case 't': out.push_back('\t'); break;
                case 'u':
                    if (i + 4 < json.size()) {
                        char hex[5] = {json[i + 1], json[i + 2], json[i + 3], json[i + 4], 0};
                        unsigned int code = static_cast<unsigned int>(strtoul(hex, nullptr, 16));
                        i += 4;
                        if (code < 0x80) {
                            out.push_back(static_cast<char>(code));
                        } else if (code < 0x800) {
                            out.push_back(static_cast<char>(0xC0 | (code >> 6)));
                            out.push_back(static_cast<char>(0x80 | (code & 0x3F)));
                        } else {
                            out.push_back(static_cast<char>(0xE0 | (code >> 12)));
                            out.push_back(static_cast<char>(0x80 | ((code >> 6) & 0x3F)));
                            out.push_back(static_cast<char>(0x80 | (code & 0x3F)));
                        }
                    }
                    break;
                default: out.push_back(next); break;
            }
            continue;
        }
        if (c == '"') {
            if (endPos) *endPos = i + 1;
            return out;
        }
        out.push_back(c);
    }
    if (endPos) *endPos = i;
    return out;
}

std::string jsonString(const std::string& json, const char* key) {
    size_t pos = 0;
    if (!findJsonValue(json, key, &pos)) {
        return std::string();
    }
    return parseJsonStringAt(json, pos);
}

struct FsEntry {
    std::string name;
    bool isDir = false;
    uint64_t size = 0;
    uint64_t mtimeS = 0;
};

int mapHostErrorToErrno(const std::string& err) {
    if (err.find("NotFound") != std::string::npos ||
        err.find("not found") != std::string::npos ||
        err.find("os error 2") != std::string::npos ||
        err.find("os error 3") != std::string::npos) {
        return ENOENT;
    }
    if (err.find("PermissionDenied") != std::string::npos ||
        err.find("os error 5") != std::string::npos ||
        err.find("未授权") != std::string::npos ||
        err.find("拒绝") != std::string::npos) {
        return EACCES;
    }
    if (err.find("AlreadyExists") != std::string::npos ||
        err.find("os error 183") != std::string::npos ||
        err.find("os error 80") != std::string::npos) {
        return EEXIST;
    }
    if (err.find("DirectoryNotEmpty") != std::string::npos ||
        err.find("os error 145") != std::string::npos) {
        return ENOTEMPTY;
    }
    if (err.find("IsADirectory") != std::string::npos) {
        return EISDIR;
    }
    if (err.find("NotADirectory") != std::string::npos) {
        return ENOTDIR;
    }
    return EIO;
}

class DataChannel {
public:
    ~DataChannel() { closeLocked(); }

    bool roots(std::vector<std::string>* out, int* errOut) {
        pthread_mutex_lock(&mLock);
        std::string resp;
        bool ok = callLocked("{\"op\":\"FS_ROOTS\"}\n", nullptr, 0, &resp, nullptr, errOut);
        pthread_mutex_unlock(&mLock);
        if (!ok) {
            return false;
        }
        out->clear();
        size_t pos = 0;
        if (!findJsonValue(resp, "roots", &pos) || pos >= resp.size() || resp[pos] != '[') {
            return true;
        }
        ++pos;
        while (pos < resp.size() && resp[pos] != ']') {
            if (resp[pos] == '"') {
                size_t nextPos = pos;
                out->push_back(parseJsonStringAt(resp, pos, &nextPos));
                pos = nextPos;
            } else {
                ++pos;
            }
        }
        return true;
    }

    bool statPath(const std::string& path, bool* isDir, uint64_t* size, uint64_t* mtimeS,
                  int* errOut) {
        const std::string req =
                "{\"op\":\"FS_STAT\",\"path\":" + jsonEscape(path) + "}\n";
        pthread_mutex_lock(&mLock);
        std::string resp;
        bool ok = callLocked(req, nullptr, 0, &resp, nullptr, errOut);
        pthread_mutex_unlock(&mLock);
        if (!ok) {
            return false;
        }
        *isDir = false;
        *size = 0;
        *mtimeS = 0;
        jsonBool(resp, "is_dir", isDir);
        jsonU64(resp, "size", size);
        jsonU64(resp, "mtime_s", mtimeS);
        return true;
    }

    bool listDir(const std::string& path, std::vector<FsEntry>* entries, int* errOut) {
        const std::string req =
                "{\"op\":\"FS_LIST\",\"path\":" + jsonEscape(path) + "}\n";
        pthread_mutex_lock(&mLock);
        std::string resp;
        bool ok = callLocked(req, nullptr, 0, &resp, nullptr, errOut);
        pthread_mutex_unlock(&mLock);
        if (!ok) {
            return false;
        }
        entries->clear();
        size_t pos = 0;
        if (!findJsonValue(resp, "entries", &pos) || pos >= resp.size() || resp[pos] != '[') {
            return true;
        }
        ++pos;
        while (pos < resp.size() && resp[pos] != ']') {
            if (resp[pos] == '{') {
                int depth = 0;
                size_t start = pos;
                bool inStr = false;
                while (pos < resp.size()) {
                    char c = resp[pos];
                    if (c == '\\' && inStr) {
                        pos += 2;
                        continue;
                    }
                    if (c == '"') {
                        inStr = !inStr;
                    } else if (!inStr) {
                        if (c == '{') ++depth;
                        else if (c == '}') {
                            --depth;
                            if (depth == 0) {
                                ++pos;
                                break;
                            }
                        }
                    }
                    ++pos;
                }
                std::string obj = resp.substr(start, pos - start);
                FsEntry entry;
                entry.name = jsonString(obj, "name");
                jsonBool(obj, "is_dir", &entry.isDir);
                jsonU64(obj, "size", &entry.size);
                jsonU64(obj, "mtime_s", &entry.mtimeS);
                if (!entry.name.empty() && entry.name != "." && entry.name != "..") {
                    entries->push_back(std::move(entry));
                }
            } else {
                ++pos;
            }
        }
        return true;
    }

    bool readFile(const std::string& path, uint64_t offset, uint32_t len,
                  std::vector<uint8_t>* data, int* errOut) {
        data->clear();
        uint32_t remaining = len;
        uint64_t curOffset = offset;
        while (remaining > 0) {
            uint32_t chunk = std::min<uint32_t>(remaining, static_cast<uint32_t>(kMaxChunkBytes));
            char hdr[128];
            snprintf(hdr, sizeof(hdr), ",\"offset\":%llu,\"len\":%u}\n",
                     static_cast<unsigned long long>(curOffset), chunk);
            std::string req = "{\"op\":\"FS_READ\",\"path\":" + jsonEscape(path) + hdr;
            pthread_mutex_lock(&mLock);
            std::string resp;
            std::vector<uint8_t> part;
            bool ok = callLocked(req, nullptr, 0, &resp, &part, errOut);
            pthread_mutex_unlock(&mLock);
            if (!ok) {
                return false;
            }
            if (part.empty()) {
                break;
            }
            data->insert(data->end(), part.begin(), part.end());
            curOffset += part.size();
            remaining -= static_cast<uint32_t>(part.size());
            if (part.size() < chunk) {
                break;
            }
        }
        return true;
    }

    bool writeFile(const std::string& path, uint64_t offset, const uint8_t* data, uint32_t len,
                   uint32_t* writtenOut, int* errOut) {
        uint32_t totalWritten = 0;
        uint64_t curOffset = offset;
        uint32_t remaining = len;
        do {
            uint32_t chunk =
                    std::min<uint32_t>(remaining, static_cast<uint32_t>(kMaxChunkBytes));
            char hdr[160];
            snprintf(hdr, sizeof(hdr), ",\"offset\":%llu,\"bytes\":%u,\"truncate\":false}\n",
                     static_cast<unsigned long long>(curOffset), chunk);
            std::string req = "{\"op\":\"FS_WRITE\",\"path\":" + jsonEscape(path) + hdr;
            pthread_mutex_lock(&mLock);
            std::string resp;
            const uint8_t* chunkPtr = (data != nullptr && chunk > 0) ? (data + totalWritten) : nullptr;
            bool ok = callLocked(req, chunkPtr, chunk, &resp, nullptr, errOut);
            pthread_mutex_unlock(&mLock);
            if (!ok) {
                return false;
            }
            uint64_t wrote = chunk;
            jsonU64(resp, "written", &wrote);
            totalWritten += static_cast<uint32_t>(wrote);
            curOffset += wrote;
            remaining -= std::min<uint32_t>(remaining, static_cast<uint32_t>(wrote));
            if (wrote == 0) {
                break;
            }
        } while (remaining > 0);
        *writtenOut = totalWritten;
        return true;
    }

    bool truncateFile(const std::string& path, uint64_t size, int* errOut) {
        char buf[96];
        snprintf(buf, sizeof(buf), ",\"size\":%llu}\n", static_cast<unsigned long long>(size));
        std::string req = "{\"op\":\"FS_TRUNCATE\",\"path\":" + jsonEscape(path) + buf;
        pthread_mutex_lock(&mLock);
        std::string resp;
        bool ok = callLocked(req, nullptr, 0, &resp, nullptr, errOut);
        pthread_mutex_unlock(&mLock);
        return ok;
    }

    bool mkdirPath(const std::string& path, int* errOut) {
        std::string req = "{\"op\":\"FS_MKDIR\",\"path\":" + jsonEscape(path) + "}\n";
        pthread_mutex_lock(&mLock);
        std::string resp;
        bool ok = callLocked(req, nullptr, 0, &resp, nullptr, errOut);
        pthread_mutex_unlock(&mLock);
        return ok;
    }

    bool unlinkPath(const std::string& path, int* errOut) {
        std::string req = "{\"op\":\"FS_UNLINK\",\"path\":" + jsonEscape(path) + "}\n";
        pthread_mutex_lock(&mLock);
        std::string resp;
        bool ok = callLocked(req, nullptr, 0, &resp, nullptr, errOut);
        pthread_mutex_unlock(&mLock);
        return ok;
    }

    bool renamePath(const std::string& oldPath, const std::string& newPath, int* errOut) {
        std::string req = "{\"op\":\"FS_RENAME\",\"path\":" + jsonEscape(oldPath) +
                          ",\"new_path\":" + jsonEscape(newPath) + "}\n";
        pthread_mutex_lock(&mLock);
        std::string resp;
        bool ok = callLocked(req, nullptr, 0, &resp, nullptr, errOut);
        pthread_mutex_unlock(&mLock);
        return ok;
    }

private:
    bool ensureConnectedLocked() {
        if (mFd >= 0) {
            return true;
        }
        int fd = socket(AF_VSOCK, SOCK_STREAM | SOCK_CLOEXEC, 0);
        if (fd < 0) {
            return false;
        }
        SockaddrVm addr = {};
        addr.family = AF_VSOCK;
        addr.cid = VMADDR_CID_HOST;
        addr.port = kDataPort;
        if (connect(fd, reinterpret_cast<struct sockaddr*>(&addr), sizeof(addr)) != 0) {
            close(fd);
            return false;
        }
        mFd = fd;
        mIn.clear();
        return true;
    }

    void closeLocked() {
        if (mFd >= 0) {
            close(mFd);
            mFd = -1;
        }
        mIn.clear();
    }

    bool writeAllLocked(const uint8_t* data, size_t len) {
        size_t sent = 0;
        while (sent < len) {
            ssize_t n = write(mFd, data + sent, len - sent);
            if (n > 0) {
                sent += static_cast<size_t>(n);
            } else if (n < 0 && errno == EINTR) {
                continue;
            } else {
                return false;
            }
        }
        return true;
    }

    bool readLineLocked(std::string* line) {
        while (true) {
            size_t nl = mIn.find('\n');
            if (nl != std::string::npos) {
                *line = mIn.substr(0, nl);
                mIn.erase(0, nl + 1);
                return true;
            }
            if (mIn.size() > kMaxLineBytes) {
                return false;
            }
            char buf[8192];
            ssize_t n = read(mFd, buf, sizeof(buf));
            if (n > 0) {
                mIn.append(buf, static_cast<size_t>(n));
            } else if (n < 0 && errno == EINTR) {
                continue;
            } else {
                return false;
            }
        }
    }

    bool readExactLocked(size_t bytes, std::vector<uint8_t>* out) {
        out->resize(bytes);
        size_t done = 0;
        if (!mIn.empty()) {
            size_t take = std::min(bytes, mIn.size());
            memcpy(out->data(), mIn.data(), take);
            mIn.erase(0, take);
            done = take;
        }
        while (done < bytes) {
            ssize_t n = read(mFd, out->data() + done, bytes - done);
            if (n > 0) {
                done += static_cast<size_t>(n);
            } else if (n < 0 && errno == EINTR) {
                continue;
            } else {
                return false;
            }
        }
        return true;
    }

    bool callLocked(const std::string& req, const uint8_t* payload, size_t payloadLen,
                    std::string* respOut, std::vector<uint8_t>* payloadOut, int* errOut) {
        for (int attempt = 0; attempt < 2; ++attempt) {
            if (!ensureConnectedLocked()) {
                *errOut = ECONNREFUSED;
                return false;
            }
            if (!writeAllLocked(reinterpret_cast<const uint8_t*>(req.data()), req.size()) ||
                (payloadLen > 0 && !writeAllLocked(payload, payloadLen))) {
                closeLocked();
                *errOut = EIO;
                continue;
            }
            if (!readLineLocked(respOut)) {
                closeLocked();
                *errOut = EIO;
                continue;
            }
            bool ok = false;
            if (!jsonBool(*respOut, "ok", &ok) || !ok) {
                std::string err = jsonString(*respOut, "error");
                *errOut = mapHostErrorToErrno(err);
                return false;
            }
            if (payloadOut != nullptr) {
                uint64_t bytes = 0;
                jsonU64(*respOut, "bytes", &bytes);
                if (bytes > 0) {
                    if (!readExactLocked(static_cast<size_t>(bytes), payloadOut)) {
                        closeLocked();
                        *errOut = EIO;
                        return false;
                    }
                } else {
                    payloadOut->clear();
                }
            }
            *errOut = 0;
            return true;
        }
        return false;
    }

    pthread_mutex_t mLock = PTHREAD_MUTEX_INITIALIZER;
    int mFd = -1;
    std::string mIn;
};

struct InodeTable {
    pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
    uint64_t nextInode = FUSE_ROOT_ID + 1;
    std::unordered_map<std::string, uint64_t> pathToId;
    std::unordered_map<uint64_t, std::string> idToPath;

    InodeTable() {
        pathToId[""] = FUSE_ROOT_ID;
        idToPath[FUSE_ROOT_ID] = "";
    }

    uint64_t intern(const std::string& path) {
        pthread_mutex_lock(&lock);
        auto it = pathToId.find(path);
        if (it != pathToId.end()) {
            uint64_t id = it->second;
            pthread_mutex_unlock(&lock);
            return id;
        }
        uint64_t id = nextInode++;
        pathToId[path] = id;
        idToPath[id] = path;
        pthread_mutex_unlock(&lock);
        return id;
    }

    bool lookup(uint64_t id, std::string* pathOut) {
        pthread_mutex_lock(&lock);
        auto it = idToPath.find(id);
        if (it == idToPath.end()) {
            pthread_mutex_unlock(&lock);
            return false;
        }
        *pathOut = it->second;
        pthread_mutex_unlock(&lock);
        return true;
    }

    void rename(const std::string& oldPath, const std::string& newPath) {
        pthread_mutex_lock(&lock);
        auto it = pathToId.find(oldPath);
        if (it != pathToId.end()) {
            uint64_t id = it->second;
            pathToId.erase(it);
            pathToId[newPath] = id;
            idToPath[id] = newPath;
        }
        pthread_mutex_unlock(&lock);
    }

    void remove(const std::string& path) {
        pthread_mutex_lock(&lock);
        auto it = pathToId.find(path);
        if (it != pathToId.end()) {
            idToPath.erase(it->second);
            pathToId.erase(it);
        }
        pthread_mutex_unlock(&lock);
    }
};

struct OpenDir {
    std::vector<FsEntry> entries;
};

struct OpenFile {
    std::string path;
};

struct ShareFsState {
    DataChannel data;
    InodeTable inodes;
    pthread_mutex_t fhLock = PTHREAD_MUTEX_INITIALIZER;
    uint64_t nextFh = 1;
    std::unordered_map<uint64_t, OpenDir> dirs;
    std::unordered_map<uint64_t, OpenFile> files;
};

void fillAttr(struct fuse_attr* attr, uint64_t ino, bool isDir, uint64_t size, uint64_t mtimeS) {
    memset(attr, 0, sizeof(*attr));
    attr->ino = ino;
    attr->size = isDir ? 4096 : size;
    attr->blocks = (attr->size + 511) / 512;
    attr->atime = mtimeS;
    attr->mtime = mtimeS;
    attr->ctime = mtimeS;
    attr->mode = isDir ? (S_IFDIR | 0775) : (S_IFREG | 0664);
    attr->nlink = isDir ? 2 : 1;
    attr->uid = kMediaRwUid;
    attr->gid = kMediaRwGid;
    attr->blksize = 4096;
}

bool sendReply(int fuseFd, uint64_t unique, int32_t errorNeg, const void* payload,
               size_t payloadLen) {
    struct fuse_out_header outHdr = {};
    outHdr.len = static_cast<uint32_t>(sizeof(outHdr) + payloadLen);
    outHdr.error = errorNeg;
    outHdr.unique = unique;

    struct iovec iov[2];
    iov[0].iov_base = &outHdr;
    iov[0].iov_len = sizeof(outHdr);
    int iovCnt = 1;
    if (payloadLen > 0 && payload != nullptr) {
        iov[1].iov_base = const_cast<void*>(payload);
        iov[1].iov_len = payloadLen;
        iovCnt = 2;
    }
    ssize_t n = writev(fuseFd, iov, iovCnt);
    if (n < 0 && errno != ENOENT) {
        ALOGW("writev(/dev/fuse) failed: %s", strerror(errno));
        return false;
    }
    return true;
}

void sendErrno(int fuseFd, uint64_t unique, int err) {
    sendReply(fuseFd, unique, -abs(err), nullptr, 0);
}

std::string joinChild(const std::string& parent, const char* name) {
    if (parent.empty()) {
        return std::string(name);
    }
    return parent + "/" + name;
}

bool validateChildName(const char* name) {
    if (name == nullptr || name[0] == '\0') {
        return false;
    }
    if (strcmp(name, ".") == 0 || strcmp(name, "..") == 0) {
        return false;
    }
    return strchr(name, '/') == nullptr;
}

void handleFuseRequest(ShareFsState* st, int fuseFd, const uint8_t* reqBuf, size_t reqLen) {
    if (reqLen < sizeof(struct fuse_in_header)) {
        return;
    }
    const auto* inHdr = reinterpret_cast<const struct fuse_in_header*>(reqBuf);
    const uint8_t* body = reqBuf + sizeof(struct fuse_in_header);
    const size_t bodyLen = reqLen - sizeof(struct fuse_in_header);

    switch (inHdr->opcode) {
        case FUSE_INIT: {
            if (bodyLen < sizeof(struct fuse_init_in)) {
                sendErrno(fuseFd, inHdr->unique, EINVAL);
                return;
            }
            const auto* initIn = reinterpret_cast<const struct fuse_init_in*>(body);
            struct fuse_init_out initOut = {};
            initOut.major = FUSE_KERNEL_VERSION;
            initOut.minor = std::min<uint32_t>(initIn->minor, FUSE_KERNEL_MINOR_VERSION);
            initOut.max_readahead = 128 * 1024;
            initOut.max_write = static_cast<uint32_t>(kMaxChunkBytes);
            initOut.max_background = 16;
            initOut.congestion_threshold = 12;
            sendReply(fuseFd, inHdr->unique, 0, &initOut, sizeof(initOut));
            return;
        }
        case FUSE_DESTROY:
            sendReply(fuseFd, inHdr->unique, 0, nullptr, 0);
            return;
        case FUSE_FORGET:
        case FUSE_BATCH_FORGET:
            // FUSE forget opcodes must NOT receive a reply.
            return;
        case FUSE_LOOKUP: {
            const char* name = reinterpret_cast<const char*>(body);
            std::string parentPath;
            if (!st->inodes.lookup(inHdr->nodeid, &parentPath) || !validateChildName(name)) {
                sendErrno(fuseFd, inHdr->unique, ENOENT);
                return;
            }
            std::string childPath = joinChild(parentPath, name);
            bool isDir = false;
            uint64_t size = 0;
            uint64_t mtimeS = 0;
            int err = 0;
            if (!st->data.statPath(childPath, &isDir, &size, &mtimeS, &err)) {
                sendErrno(fuseFd, inHdr->unique, err == EACCES ? ENOENT : err);
                return;
            }
            uint64_t ino = st->inodes.intern(childPath);
            struct fuse_entry_out out = {};
            out.nodeid = ino;
            out.generation = 1;
            out.entry_valid = 1;
            out.attr_valid = 1;
            fillAttr(&out.attr, ino, isDir, size, mtimeS);
            sendReply(fuseFd, inHdr->unique, 0, &out, sizeof(out));
            return;
        }
        case FUSE_GETATTR: {
            std::string path;
            if (!st->inodes.lookup(inHdr->nodeid, &path)) {
                sendErrno(fuseFd, inHdr->unique, ENOENT);
                return;
            }
            struct fuse_attr_out out = {};
            out.attr_valid = 1;
            if (path.empty()) {
                fillAttr(&out.attr, FUSE_ROOT_ID, true, 0, 0);
                out.attr.mode = S_IFDIR | 0555;
            } else {
                bool isDir = false;
                uint64_t size = 0;
                uint64_t mtimeS = 0;
                int err = 0;
                if (!st->data.statPath(path, &isDir, &size, &mtimeS, &err)) {
                    sendErrno(fuseFd, inHdr->unique, err);
                    return;
                }
                fillAttr(&out.attr, inHdr->nodeid, isDir, size, mtimeS);
            }
            sendReply(fuseFd, inHdr->unique, 0, &out, sizeof(out));
            return;
        }
        case FUSE_SETATTR: {
            if (bodyLen < sizeof(struct fuse_setattr_in)) {
                sendErrno(fuseFd, inHdr->unique, EINVAL);
                return;
            }
            const auto* in = reinterpret_cast<const struct fuse_setattr_in*>(body);
            std::string path;
            if (!st->inodes.lookup(inHdr->nodeid, &path) || path.empty()) {
                sendErrno(fuseFd, inHdr->unique, path.empty() ? EACCES : ENOENT);
                return;
            }
            if ((in->valid & FATTR_SIZE) != 0) {
                int err = 0;
                if (!st->data.truncateFile(path, in->size, &err)) {
                    sendErrno(fuseFd, inHdr->unique, err);
                    return;
                }
            }
            bool isDir = false;
            uint64_t size = 0;
            uint64_t mtimeS = 0;
            int err = 0;
            if (!st->data.statPath(path, &isDir, &size, &mtimeS, &err)) {
                sendErrno(fuseFd, inHdr->unique, err);
                return;
            }
            struct fuse_attr_out out = {};
            out.attr_valid = 1;
            fillAttr(&out.attr, inHdr->nodeid, isDir, size, mtimeS);
            sendReply(fuseFd, inHdr->unique, 0, &out, sizeof(out));
            return;
        }
        case FUSE_OPENDIR: {
            std::string path;
            if (!st->inodes.lookup(inHdr->nodeid, &path)) {
                sendErrno(fuseFd, inHdr->unique, ENOENT);
                return;
            }
            OpenDir dir;
            int err = 0;
            if (path.empty()) {
                std::vector<std::string> roots;
                if (!st->data.roots(&roots, &err)) {
                    sendErrno(fuseFd, inHdr->unique, err);
                    return;
                }
                for (const std::string& root : roots) {
                    FsEntry e;
                    e.name = root;
                    e.isDir = true;
                    dir.entries.push_back(std::move(e));
                }
            } else {
                if (!st->data.listDir(path, &dir.entries, &err)) {
                    sendErrno(fuseFd, inHdr->unique, err);
                    return;
                }
            }
            pthread_mutex_lock(&st->fhLock);
            uint64_t fh = st->nextFh++;
            st->dirs[fh] = std::move(dir);
            pthread_mutex_unlock(&st->fhLock);

            struct fuse_open_out out = {};
            out.fh = fh;
            sendReply(fuseFd, inHdr->unique, 0, &out, sizeof(out));
            return;
        }
        case FUSE_READDIR: {
            if (bodyLen < sizeof(struct fuse_read_in)) {
                sendErrno(fuseFd, inHdr->unique, EINVAL);
                return;
            }
            const auto* in = reinterpret_cast<const struct fuse_read_in*>(body);
            std::string dirPath;
            if (!st->inodes.lookup(inHdr->nodeid, &dirPath)) {
                sendErrno(fuseFd, inHdr->unique, ENOENT);
                return;
            }
            std::vector<FsEntry> snapshot;
            pthread_mutex_lock(&st->fhLock);
            auto it = st->dirs.find(in->fh);
            if (it != st->dirs.end()) {
                snapshot = it->second.entries;
            }
            pthread_mutex_unlock(&st->fhLock);

            std::vector<uint8_t> buf;
            size_t maxOut = std::min<size_t>(in->size, 512 * 1024);
            uint64_t totalCount = 2 + snapshot.size();
            for (uint64_t idx = in->offset; idx < totalCount; ++idx) {
                std::string name;
                uint64_t ino = FUSE_ROOT_ID;
                uint32_t type = DT_DIR;
                if (idx == 0) {
                    name = ".";
                    ino = inHdr->nodeid;
                } else if (idx == 1) {
                    name = "..";
                    ino = FUSE_ROOT_ID;
                } else {
                    const FsEntry& e = snapshot[static_cast<size_t>(idx - 2)];
                    name = e.name;
                    ino = st->inodes.intern(joinChild(dirPath, e.name.c_str()));
                    type = e.isDir ? DT_DIR : DT_REG;
                }
                size_t entLen = FUSE_DIRENT_ALIGN(FUSE_NAME_OFFSET + name.size());
                if (buf.size() + entLen > maxOut) {
                    break;
                }
                size_t cur = buf.size();
                buf.resize(cur + entLen, 0);
                auto* de = reinterpret_cast<struct fuse_dirent*>(buf.data() + cur);
                de->ino = ino;
                de->off = idx + 1;
                de->namelen = static_cast<uint32_t>(name.size());
                de->type = type;
                memcpy(de->name, name.data(), name.size());
            }
            sendReply(fuseFd, inHdr->unique, 0, buf.data(), buf.size());
            return;
        }
        case FUSE_RELEASEDIR: {
            if (bodyLen >= sizeof(struct fuse_release_in)) {
                const auto* in = reinterpret_cast<const struct fuse_release_in*>(body);
                pthread_mutex_lock(&st->fhLock);
                st->dirs.erase(in->fh);
                pthread_mutex_unlock(&st->fhLock);
            }
            sendReply(fuseFd, inHdr->unique, 0, nullptr, 0);
            return;
        }
        case FUSE_OPEN: {
            if (bodyLen < sizeof(struct fuse_open_in)) {
                sendErrno(fuseFd, inHdr->unique, EINVAL);
                return;
            }
            const auto* in = reinterpret_cast<const struct fuse_open_in*>(body);
            std::string path;
            if (!st->inodes.lookup(inHdr->nodeid, &path) || path.empty()) {
                sendErrno(fuseFd, inHdr->unique, path.empty() ? EISDIR : ENOENT);
                return;
            }
            bool isDir = false;
            uint64_t size = 0;
            uint64_t mtimeS = 0;
            int err = 0;
            if (!st->data.statPath(path, &isDir, &size, &mtimeS, &err)) {
                sendErrno(fuseFd, inHdr->unique, err);
                return;
            }
            if (isDir) {
                sendErrno(fuseFd, inHdr->unique, EISDIR);
                return;
            }
            if ((in->flags & O_TRUNC) != 0) {
                if (!st->data.truncateFile(path, 0, &err)) {
                    sendErrno(fuseFd, inHdr->unique, err);
                    return;
                }
            }
            pthread_mutex_lock(&st->fhLock);
            uint64_t fh = st->nextFh++;
            st->files[fh] = OpenFile{path};
            pthread_mutex_unlock(&st->fhLock);

            struct fuse_open_out out = {};
            out.fh = fh;
            out.open_flags = FOPEN_DIRECT_IO;
            sendReply(fuseFd, inHdr->unique, 0, &out, sizeof(out));
            return;
        }
        case FUSE_CREATE: {
            if (bodyLen <= sizeof(struct fuse_create_in)) {
                sendErrno(fuseFd, inHdr->unique, EINVAL);
                return;
            }
            const char* name = reinterpret_cast<const char*>(body + sizeof(struct fuse_create_in));
            std::string parentPath;
            if (!st->inodes.lookup(inHdr->nodeid, &parentPath) || parentPath.empty() ||
                !validateChildName(name)) {
                sendErrno(fuseFd, inHdr->unique, parentPath.empty() ? EACCES : EINVAL);
                return;
            }
            std::string childPath = joinChild(parentPath, name);
            uint32_t wrote = 0;
            int err = 0;
            if (!st->data.writeFile(childPath, 0, nullptr, 0, &wrote, &err) ||
                !st->data.truncateFile(childPath, 0, &err)) {
                sendErrno(fuseFd, inHdr->unique, err);
                return;
            }
            bool isDir = false;
            uint64_t size = 0;
            uint64_t mtimeS = 0;
            if (!st->data.statPath(childPath, &isDir, &size, &mtimeS, &err)) {
                sendErrno(fuseFd, inHdr->unique, err);
                return;
            }
            uint64_t ino = st->inodes.intern(childPath);
            pthread_mutex_lock(&st->fhLock);
            uint64_t fh = st->nextFh++;
            st->files[fh] = OpenFile{childPath};
            pthread_mutex_unlock(&st->fhLock);

            struct {
                struct fuse_entry_out entry;
                struct fuse_open_out open;
            } out = {};
            out.entry.nodeid = ino;
            out.entry.generation = 1;
            out.entry.entry_valid = 1;
            out.entry.attr_valid = 1;
            fillAttr(&out.entry.attr, ino, isDir, size, mtimeS);
            out.open.fh = fh;
            out.open.open_flags = FOPEN_DIRECT_IO;
            sendReply(fuseFd, inHdr->unique, 0, &out, sizeof(out));
            return;
        }
        case FUSE_READ: {
            if (bodyLen < sizeof(struct fuse_read_in)) {
                sendErrno(fuseFd, inHdr->unique, EINVAL);
                return;
            }
            const auto* in = reinterpret_cast<const struct fuse_read_in*>(body);
            std::string path;
            if (!st->inodes.lookup(inHdr->nodeid, &path)) {
                sendErrno(fuseFd, inHdr->unique, ENOENT);
                return;
            }
            std::vector<uint8_t> data;
            int err = 0;
            if (!st->data.readFile(path, in->offset, in->size, &data, &err)) {
                sendErrno(fuseFd, inHdr->unique, err);
                return;
            }
            sendReply(fuseFd, inHdr->unique, 0, data.data(), data.size());
            return;
        }
        case FUSE_WRITE: {
            if (bodyLen < sizeof(struct fuse_write_in)) {
                sendErrno(fuseFd, inHdr->unique, EINVAL);
                return;
            }
            const auto* in = reinterpret_cast<const struct fuse_write_in*>(body);
            if (bodyLen < sizeof(struct fuse_write_in) + in->size) {
                sendErrno(fuseFd, inHdr->unique, EINVAL);
                return;
            }
            std::string path;
            if (!st->inodes.lookup(inHdr->nodeid, &path)) {
                sendErrno(fuseFd, inHdr->unique, ENOENT);
                return;
            }
            const uint8_t* payload = body + sizeof(struct fuse_write_in);
            uint32_t wrote = 0;
            int err = 0;
            if (!st->data.writeFile(path, in->offset, payload, in->size, &wrote, &err)) {
                sendErrno(fuseFd, inHdr->unique, err);
                return;
            }
            struct fuse_write_out out = {};
            out.size = wrote;
            sendReply(fuseFd, inHdr->unique, 0, &out, sizeof(out));
            return;
        }
        case FUSE_RELEASE: {
            if (bodyLen >= sizeof(struct fuse_release_in)) {
                const auto* in = reinterpret_cast<const struct fuse_release_in*>(body);
                pthread_mutex_lock(&st->fhLock);
                st->files.erase(in->fh);
                pthread_mutex_unlock(&st->fhLock);
            }
            sendReply(fuseFd, inHdr->unique, 0, nullptr, 0);
            return;
        }
        case FUSE_MKDIR: {
            if (bodyLen <= sizeof(struct fuse_mkdir_in)) {
                sendErrno(fuseFd, inHdr->unique, EINVAL);
                return;
            }
            const char* name = reinterpret_cast<const char*>(body + sizeof(struct fuse_mkdir_in));
            std::string parentPath;
            if (!st->inodes.lookup(inHdr->nodeid, &parentPath) || parentPath.empty() ||
                !validateChildName(name)) {
                sendErrno(fuseFd, inHdr->unique, parentPath.empty() ? EACCES : EINVAL);
                return;
            }
            std::string childPath = joinChild(parentPath, name);
            int err = 0;
            if (!st->data.mkdirPath(childPath, &err)) {
                sendErrno(fuseFd, inHdr->unique, err);
                return;
            }
            bool isDir = true;
            uint64_t size = 0;
            uint64_t mtimeS = 0;
            st->data.statPath(childPath, &isDir, &size, &mtimeS, &err);
            uint64_t ino = st->inodes.intern(childPath);
            struct fuse_entry_out out = {};
            out.nodeid = ino;
            out.generation = 1;
            out.entry_valid = 1;
            out.attr_valid = 1;
            fillAttr(&out.attr, ino, isDir, size, mtimeS);
            sendReply(fuseFd, inHdr->unique, 0, &out, sizeof(out));
            return;
        }
        case FUSE_UNLINK:
        case FUSE_RMDIR: {
            const char* name = reinterpret_cast<const char*>(body);
            std::string parentPath;
            if (!st->inodes.lookup(inHdr->nodeid, &parentPath) || parentPath.empty() ||
                !validateChildName(name)) {
                sendErrno(fuseFd, inHdr->unique, parentPath.empty() ? EACCES : EINVAL);
                return;
            }
            std::string childPath = joinChild(parentPath, name);
            int err = 0;
            if (!st->data.unlinkPath(childPath, &err)) {
                sendErrno(fuseFd, inHdr->unique, err);
                return;
            }
            st->inodes.remove(childPath);
            sendReply(fuseFd, inHdr->unique, 0, nullptr, 0);
            return;
        }
        case FUSE_RENAME:
        case FUSE_RENAME2: {
            size_t hdrSize = (inHdr->opcode == FUSE_RENAME2) ? sizeof(struct fuse_rename2_in)
                                                             : sizeof(struct fuse_rename_in);
            if (bodyLen <= hdrSize) {
                sendErrno(fuseFd, inHdr->unique, EINVAL);
                return;
            }
            uint64_t newDirIno = 0;
            if (inHdr->opcode == FUSE_RENAME2) {
                newDirIno = reinterpret_cast<const struct fuse_rename2_in*>(body)->newdir;
            } else {
                newDirIno = reinterpret_cast<const struct fuse_rename_in*>(body)->newdir;
            }
            const char* oldName = reinterpret_cast<const char*>(body + hdrSize);
            size_t oldLen = strnlen(oldName, bodyLen - hdrSize);
            if (hdrSize + oldLen + 1 >= bodyLen) {
                sendErrno(fuseFd, inHdr->unique, EINVAL);
                return;
            }
            const char* newName = oldName + oldLen + 1;
            std::string oldParent;
            std::string newParent;
            if (!st->inodes.lookup(inHdr->nodeid, &oldParent) ||
                !st->inodes.lookup(newDirIno, &newParent) || oldParent.empty() ||
                newParent.empty() || !validateChildName(oldName) || !validateChildName(newName)) {
                sendErrno(fuseFd, inHdr->unique, EACCES);
                return;
            }
            std::string oldPath = joinChild(oldParent, oldName);
            std::string newPath = joinChild(newParent, newName);
            int err = 0;
            if (!st->data.renamePath(oldPath, newPath, &err)) {
                sendErrno(fuseFd, inHdr->unique, err);
                return;
            }
            st->inodes.rename(oldPath, newPath);
            sendReply(fuseFd, inHdr->unique, 0, nullptr, 0);
            return;
        }
        case FUSE_FLUSH:
        case FUSE_FSYNC:
        case FUSE_FSYNCDIR:
        case FUSE_ACCESS:
            sendReply(fuseFd, inHdr->unique, 0, nullptr, 0);
            return;
        case FUSE_STATFS: {
            struct fuse_statfs_out out = {};
            out.st.blocks = 64ULL * 1024 * 1024;
            out.st.bfree = 32ULL * 1024 * 1024;
            out.st.bavail = 32ULL * 1024 * 1024;
            out.st.files = 1000000;
            out.st.ffree = 1000000;
            out.st.bsize = 4096;
            out.st.namelen = 255;
            out.st.frsize = 4096;
            sendReply(fuseFd, inHdr->unique, 0, &out, sizeof(out));
            return;
        }
        default:
            sendErrno(fuseFd, inHdr->unique, ENOSYS);
            return;
    }
}

void* bindMediaStorageThread(void* arg) {
    auto* st = static_cast<ShareFsState*>(arg);
    std::vector<std::string> roots;
    for (int i = 0; i < 30 && !gStop.load(); ++i) {
        int err = 0;
        if (st->data.roots(&roots, &err)) {
            break;
        }
        usleep(500 * 1000);
    }
    if (roots.empty()) {
        ALOGI("no --share roots configured; skipping %s bind mount", kMediaMount);
        return nullptr;
    }
    for (int i = 0; i < 60 && !gStop.load(); ++i) {
        struct stat mediaSt = {};
        if (stat(kMediaParent, &mediaSt) == 0 && S_ISDIR(mediaSt.st_mode)) {
            break;
        }
        usleep(500 * 1000);
    }
    if (gStop.load()) {
        return nullptr;
    }
    if (mkdir(kMediaMount, 0775) != 0 && errno != EEXIST) {
        ALOGW("mkdir(%s) failed: %s", kMediaMount, strerror(errno));
        return nullptr;
    }
    (void)chown(kMediaMount, kMediaRwUid, kMediaRwGid);
    if (mount(kMountRoot, kMediaMount, nullptr, MS_BIND, nullptr) != 0) {
        ALOGW("bind mount %s -> %s failed: %s", kMountRoot, kMediaMount, strerror(errno));
        return nullptr;
    }
    ALOGI("exposed %zu share root(s) at %s and %s", roots.size(), kMountRoot, kMediaMount);
    return nullptr;
}

}  // namespace

int main() {
    signal(SIGTERM, handleSignal);
    signal(SIGINT, handleSignal);
    signal(SIGPIPE, SIG_IGN);

    if (mkdir(kMountRoot, 0755) != 0 && errno != EEXIST) {
        ALOGE("mkdir(%s) failed: %s", kMountRoot, strerror(errno));
        return 1;
    }

    int fuseFd = open("/dev/fuse", O_RDWR | O_CLOEXEC);
    if (fuseFd < 0) {
        ALOGE("open(/dev/fuse) failed: %s", strerror(errno));
        return 1;
    }

    char mountOpts[160];
    snprintf(mountOpts, sizeof(mountOpts),
             "fd=%d,rootmode=40000,user_id=0,group_id=%u,allow_other", fuseFd, kMediaRwGid);
    if (mount("openwsa_sharefs", kMountRoot, "fuse", MS_NOSUID | MS_NODEV, mountOpts) != 0) {
        ALOGE("mount(fuse, %s) failed: %s", kMountRoot, strerror(errno));
        close(fuseFd);
        return 1;
    }
    ALOGI("mounted openwsa_sharefs on %s", kMountRoot);

    ShareFsState state;
    pthread_t bindThread = 0;
    if (pthread_create(&bindThread, nullptr, bindMediaStorageThread, &state) != 0) {
        ALOGW("could not start media bind thread");
        bindThread = 0;
    }

    std::vector<uint8_t> reqBuf(kFuseBufBytes);
    while (!gStop.load()) {
        ssize_t n = read(fuseFd, reqBuf.data(), reqBuf.size());
        if (n < 0) {
            if (errno == EINTR || errno == EAGAIN) {
                continue;
            }
            if (errno == ENODEV) {
                break;
            }
            ALOGW("read(/dev/fuse) failed: %s", strerror(errno));
            break;
        }
        if (n == 0) {
            break;
        }
        handleFuseRequest(&state, fuseFd, reqBuf.data(), static_cast<size_t>(n));
    }

    gStop.store(true);
    if (bindThread != 0) {
        pthread_join(bindThread, nullptr);
    }
    (void)umount2(kMediaMount, MNT_DETACH);
    (void)umount2(kMountRoot, MNT_DETACH);
    close(fuseFd);
    return 0;
}
