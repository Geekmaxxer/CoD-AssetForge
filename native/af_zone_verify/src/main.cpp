#include "Game/IGame.h"
#include "Game/T4/T4.h"
#include "Game/T5/T5.h"
#include "Utils/Logging/Log.h"
#include "Zone/Zone.h"
#include "ZoneLoading.h"

#include "seh_guard.h"

#include "unzip.h"
#include "zlib.h"

#include <algorithm>
#include <array>
#include <cctype>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <exception>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <map>
#include <memory>
#include <optional>
#include <sstream>
#include <string>
#include <unordered_map>
#include <vector>

namespace fs = std::filesystem;

namespace
{
    struct CliOptions
    {
        std::string ffPath;
        bool jsonOutput = true;
        bool strict = false;
        bool showHelp = false;
        std::vector<std::string> iwdPaths;
        std::vector<std::string> imagesDirs;
    };

    struct DiagnosticEntry
    {
        std::string code;
        std::string assetType;
        std::string assetName;
        std::string message;
    };

    struct XModelReport
    {
        std::string name;
        int numBones = 0;
        int numSurfs = 0;
        int numLods = 0;
        uint64_t totalVerts = 0;
        uint64_t totalTris = 0;
        float radius = 0.0f;
        std::array<float, 3> mins{0.0f, 0.0f, 0.0f};
        std::array<float, 3> maxs{0.0f, 0.0f, 0.0f};
        bool hasSurfs = false;
        bool hasMaterialHandles = false;
        std::optional<bool> hasHighMipBounds;
        bool boundsFinite = true;
    };

    struct XAnimReport
    {
        std::string name;
        int boneCountAll = 0;
        int numFrames = 0;
        float framerate = 0.0f;
        bool loop = false;
        bool delta = false;
        int notifyCount = 0;
        bool hasNames = false;
    };

    struct ImageIwiCheck
    {
        bool checked = false;
        bool found = false;
        std::string source;
        uint8_t version = 0;
        int format = 0;
        uint16_t width = 0;
        uint16_t height = 0;
        uint16_t depth = 0;
        uint32_t picmip0Size = 0;
        uint64_t fileSize = 0;
        bool valid = false;
    };

    struct ImageReport
    {
        std::string name;
        int mapType = 0;
        int semantic = 0;
        int category = 0;
        bool delayLoadPixels = false;
        uint16_t width = 0;
        uint16_t height = 0;
        uint16_t depth = 0;
        bool hasLoadDef = false;
        int loadDefFormat = 0;
        uint32_t loadDefResourceSize = 0;
        ImageIwiCheck iwi;
    };

    struct MaterialReport
    {
        std::string name;
        std::string techset;
        int textureCount = 0;
        int validTextures = 0;
    };

    struct WeaponReport
    {
        std::string name;
        std::string displayName;
        bool hasWeapDef = true;
        int gunModelCount = 0;
        int worldModelCount = 0;
        bool hasHandModel = false;
        int xanimCount = 0;
    };

    struct SoundReport
    {
        std::string name;
        std::string kind;
        uint64_t entryCount = 0;
    };

    struct RawFileReport
    {
        std::string name;
        int len = 0;
        bool hasBuffer = false;
    };

    struct VerificationReport
    {
        bool ok = false;
        std::string game = "UNKNOWN";
        std::string zoneName;
        std::string ffPath;
        std::map<std::string, uint64_t> assetCounts;
        std::vector<DiagnosticEntry> errors;
        std::vector<DiagnosticEntry> warnings;
        std::vector<XModelReport> xmodels;
        std::vector<ImageReport> images;
        std::vector<XAnimReport> xanims;
        std::vector<MaterialReport> materials;
        std::vector<WeaponReport> weapons;
        std::vector<SoundReport> sounds;
        std::vector<RawFileReport> rawfiles;
    };

    std::string ToLowerAscii(std::string s)
    {
        for (char& ch : s)
        {
            if (ch >= 'A' && ch <= 'Z')
                ch = static_cast<char>(ch - 'A' + 'a');
        }
        return s;
    }

    std::string SafeCString(const char* ptr)
    {
        return ptr ? std::string(ptr) : std::string();
    }

    bool IsBuiltinImageName(const std::string& name)
    {
        if (name.empty())
            return false;
        const char first = name[0];
        return first == '$' || first == '*';
    }

    std::string JsonEscape(const std::string& input)
    {
        std::string out;
        out.reserve(input.size() + 8);
        out.push_back('"');
        for (unsigned char c : input)
        {
            switch (c)
            {
            case '"':
                out += "\\\"";
                break;
            case '\\':
                out += "\\\\";
                break;
            case '\b':
                out += "\\b";
                break;
            case '\f':
                out += "\\f";
                break;
            case '\n':
                out += "\\n";
                break;
            case '\r':
                out += "\\r";
                break;
            case '\t':
                out += "\\t";
                break;
            default:
                if (c < 0x20 || c >= 0x7F)
                {
                    char buf[8];
                    std::snprintf(buf, sizeof(buf), "\\u%04x", static_cast<unsigned int>(c));
                    out += buf;
                }
                else
                {
                    out.push_back(static_cast<char>(c));
                }
                break;
            }
        }
        out.push_back('"');
        return out;
    }

    std::string JsonFloat(float value)
    {
        if (!std::isfinite(value))
            return "null";
        char buf[64];
        std::snprintf(buf, sizeof(buf), "%.6g", static_cast<double>(value));
        return std::string(buf);
    }

    uint16_t ReadU16LE(const uint8_t* p)
    {
        return static_cast<uint16_t>(p[0]) | (static_cast<uint16_t>(p[1]) << 8);
    }

    uint32_t ReadU32LE(const uint8_t* p)
    {
        return static_cast<uint32_t>(p[0])
            | (static_cast<uint32_t>(p[1]) << 8)
            | (static_cast<uint32_t>(p[2]) << 16)
            | (static_cast<uint32_t>(p[3]) << 24);
    }

    struct PreValidationResult
    {
        bool ok = false;
        std::string game = "UNKNOWN";
        std::string errorCode;
        std::string errorMessage;
    };

    PreValidationResult PreValidateFastFile(const std::string& ffPath)
    {
        constexpr uint64_t kMaxRawFastFileBytes = 512ULL * 1024ULL * 1024ULL;
        constexpr uint64_t kMaxDecompressedBytes = 512ULL * 1024ULL * 1024ULL;
        constexpr uint64_t kMaxSingleBlockBytes = 512ULL * 1024ULL * 1024ULL;
        constexpr uint64_t kMaxTotalBlockBytes = 1024ULL * 1024ULL * 1024ULL;
        constexpr size_t kMinFastFileBytes = 14u;
        constexpr size_t kFastFileHeaderBytes = 12u;
        constexpr size_t kXFileHeaderBytes = 36u;
        constexpr uint32_t kVersionT4 = 387u;
        constexpr uint32_t kVersionT5 = 473u;

        PreValidationResult res{};

        std::error_code ec;
        if (!fs::is_regular_file(ffPath, ec))
        {
            res.errorCode = "FASTFILE_OPEN_FAILED";
            res.errorMessage = "FastFile does not exist or is not a regular file: " + ffPath;
            return res;
        }

        const uint64_t fileSize = fs::file_size(ffPath, ec);
        if (ec)
        {
            res.errorCode = "FASTFILE_OPEN_FAILED";
            res.errorMessage = "Failed to query FastFile size: " + ffPath;
            return res;
        }

        if (fileSize < kMinFastFileBytes)
        {
            res.errorCode = "INVALID_FASTFILE_HEADER";
            res.errorMessage = "FastFile is smaller than minimum 14 bytes (actual size: " + std::to_string(fileSize) + ")";
            return res;
        }

        if (fileSize > kMaxRawFastFileBytes)
        {
            res.errorCode = "INVALID_FASTFILE_HEADER";
            res.errorMessage = "FastFile raw size exceeds 512 MiB safety limit (" + std::to_string(fileSize) + " bytes)";
            return res;
        }

        std::ifstream f(ffPath, std::ios::binary);
        if (!f.is_open())
        {
            res.errorCode = "FASTFILE_OPEN_FAILED";
            res.errorMessage = "Failed to open FastFile for reading: " + ffPath;
            return res;
        }

        std::vector<uint8_t> raw(static_cast<size_t>(fileSize));
        f.read(reinterpret_cast<char*>(raw.data()), static_cast<std::streamsize>(raw.size()));
        const size_t bytesRead = static_cast<size_t>(f.gcount());
        if (bytesRead != raw.size())
        {
            res.errorCode = "FASTFILE_OPEN_FAILED";
            res.errorMessage = "Short read while reading FastFile bytes";
            return res;
        }

        if (std::memcmp(raw.data(), "IWffu100", 8) != 0)
        {
            res.errorCode = "INVALID_FASTFILE_HEADER";
            res.errorMessage = "Invalid FastFile magic (expected 'IWffu100')";
            return res;
        }

        const uint32_t version = ReadU32LE(raw.data() + 8);
        if (version == kVersionT4)
        {
            res.game = "T4";
        }
        else if (version == kVersionT5)
        {
            res.game = "T5";
        }
        else
        {
            res.errorCode = "INVALID_FASTFILE_HEADER";
            res.errorMessage = "Unsupported FastFile version " + std::to_string(version) + " (expected 387 for T4 or 473 for T5)";
            return res;
        }

        z_stream zs{};
        const int initRc = inflateInit(&zs);
        if (initRc != Z_OK)
        {
            res.errorCode = "CORRUPT_ZLIB_STREAM";
            res.errorMessage = "zlib inflateInit failed with code " + std::to_string(initRc);
            return res;
        }

        struct InflateGuard
        {
            z_stream* s;
            ~InflateGuard() { inflateEnd(s); }
        } inflateGuard{&zs};

        constexpr size_t kInChunkMax = 16u * 1024u * 1024u;
        constexpr size_t kOutChunkSize = 256u * 1024u;
        std::vector<uint8_t> outBuf(kOutChunkSize);
        std::array<uint8_t, kXFileHeaderBytes> xfileHeader{};
        size_t xfileHeaderFilled = 0;

        size_t inOffset = kFastFileHeaderBytes;
        const size_t totalIn = raw.size();
        uint64_t totalDecBytes = 0;
        bool reachedStreamEnd = false;

        while (true)
        {
            if (zs.avail_in == 0 && inOffset < totalIn)
            {
                const size_t chunk = std::min(kInChunkMax, totalIn - inOffset);
                zs.next_in = raw.data() + inOffset;
                zs.avail_in = static_cast<uInt>(chunk);
                inOffset += chunk;
            }

            zs.next_out = outBuf.data();
            zs.avail_out = static_cast<uInt>(outBuf.size());

            const int zrc = inflate(&zs, Z_NO_FLUSH);
            const size_t produced = outBuf.size() - static_cast<size_t>(zs.avail_out);

            if (produced > 0)
            {
                if (xfileHeaderFilled < kXFileHeaderBytes)
                {
                    const size_t copyCount = std::min(kXFileHeaderBytes - xfileHeaderFilled, produced);
                    std::memcpy(xfileHeader.data() + xfileHeaderFilled, outBuf.data(), copyCount);
                    xfileHeaderFilled += copyCount;
                }

                totalDecBytes += static_cast<uint64_t>(produced);
                if (totalDecBytes > kMaxDecompressedBytes)
                {
                    res.errorCode = "CORRUPT_ZLIB_STREAM";
                    res.errorMessage = "Decompressed FastFile stream exceeds 512 MiB safety cap";
                    return res;
                }
            }

            if (zrc == Z_STREAM_END)
            {
                reachedStreamEnd = true;
                break;
            }

            if (zrc == Z_OK)
            {
                if (zs.avail_in == 0 && inOffset >= totalIn && produced == 0)
                {
                    res.errorCode = "CORRUPT_ZLIB_STREAM";
                    res.errorMessage = "Truncated zlib stream before Z_STREAM_END";
                    return res;
                }
                continue;
            }

            if (zrc == Z_BUF_ERROR)
            {
                if (zs.avail_in == 0 && inOffset >= totalIn)
                {
                    res.errorCode = "CORRUPT_ZLIB_STREAM";
                    res.errorMessage = "Truncated zlib stream (unexpected EOF before Z_STREAM_END)";
                    return res;
                }
                res.errorCode = "CORRUPT_ZLIB_STREAM";
                res.errorMessage = "zlib inflate buffer error while validating FastFile stream";
                return res;
            }

            res.errorCode = "CORRUPT_ZLIB_STREAM";
            res.errorMessage = "zlib inflate failed with error code " + std::to_string(zrc)
                + (zs.msg ? (std::string(": ") + zs.msg) : std::string());
            return res;
        }

        if (!reachedStreamEnd)
        {
            res.errorCode = "CORRUPT_ZLIB_STREAM";
            res.errorMessage = "FastFile zlib stream did not terminate cleanly with Z_STREAM_END";
            return res;
        }

        if (totalDecBytes < kXFileHeaderBytes || xfileHeaderFilled < kXFileHeaderBytes)
        {
            res.errorCode = "INVALID_XFILE_HEADER";
            res.errorMessage = "Decompressed FastFile payload is smaller than 36-byte XFile header ("
                + std::to_string(totalDecBytes) + " bytes)";
            return res;
        }

        const uint32_t xfileSize = ReadU32LE(xfileHeader.data());
        const uint64_t maxPayload = totalDecBytes - kXFileHeaderBytes;
        if (xfileSize < 8u || static_cast<uint64_t>(xfileSize) > maxPayload)
        {
            res.errorCode = "INVALID_XFILE_HEADER";
            res.errorMessage = "XFile.size (" + std::to_string(xfileSize)
                + ") is out of valid bounds [8, " + std::to_string(maxPayload) + "]";
            return res;
        }

        uint64_t blockSum = 0;
        for (size_t k = 0; k < 8; ++k)
        {
            const uint32_t blkSize = ReadU32LE(xfileHeader.data() + 4u + k * 4u);
            if (static_cast<uint64_t>(blkSize) > kMaxSingleBlockBytes)
            {
                res.errorCode = "INVALID_XFILE_HEADER";
                res.errorMessage = "XFile blockSize[" + std::to_string(k) + "] ("
                    + std::to_string(blkSize) + ") exceeds 512 MiB safety cap";
                return res;
            }
            blockSum += static_cast<uint64_t>(blkSize);
        }

        if (blockSum > kMaxTotalBlockBytes)
        {
            res.errorCode = "INVALID_XFILE_HEADER";
            res.errorMessage = "Sum of XFile block sizes (" + std::to_string(blockSum)
                + ") exceeds 1 GiB safety cap";
            return res;
        }

        res.ok = true;
        return res;
    }

    struct IwiHeaderInfo
    {
        std::string source;
        uint64_t totalSize = 0;
        std::array<uint8_t, 48> headerBytes{};
        size_t headerRead = 0;
    };

    class ExternalIwiLookup
    {
    public:
        ~ExternalIwiLookup()
        {
            for (auto& arc : m_archives)
            {
                if (arc.handle)
                {
                    unzClose(arc.handle);
                    arc.handle = nullptr;
                }
            }
        }

        void Init(const std::vector<std::string>& imagesDirs,
                  const std::vector<std::string>& iwdPaths,
                  std::vector<DiagnosticEntry>& errors)
        {
            m_imagesDirs = imagesDirs;
            m_enabled = !imagesDirs.empty() || !iwdPaths.empty();

            for (const auto& iwdPath : iwdPaths)
            {
                unzFile uf = unzOpen(iwdPath.c_str());
                if (!uf)
                {
                    errors.push_back({
                        "IWD_OPEN_FAILED",
                        "iwd",
                        iwdPath,
                        "Failed to open IWD archive: " + iwdPath
                    });
                    continue;
                }

                const size_t archiveIdx = m_archives.size();
                m_archives.push_back({iwdPath, uf});

                int rc = unzGoToFirstFile(uf);
                while (rc == UNZ_OK)
                {
                    unz_file_info info{};
                    char nameBuf[512]{};
                    if (unzGetCurrentFileInfo(uf, &info, nameBuf, sizeof(nameBuf) - 1, nullptr, 0, nullptr, 0) == UNZ_OK)
                    {
                        std::string entryName(nameBuf);
                        std::string norm = entryName;
                        std::replace(norm.begin(), norm.end(), '\\', '/');
                        std::string lower = ToLowerAscii(norm);

                        const std::string prefix = "images/";
                        const std::string suffix = ".iwi";
                        if (lower.size() > prefix.size() + suffix.size()
                            && lower.compare(0, prefix.size(), prefix) == 0
                            && lower.compare(lower.size() - suffix.size(), suffix.size(), suffix) == 0)
                        {
                            unz_file_pos pos{};
                            if (unzGetFilePos(uf, &pos) == UNZ_OK)
                            {
                                std::string stem = lower.substr(prefix.size(), lower.size() - prefix.size() - suffix.size());
                                m_iwdIndex[stem] = {
                                    archiveIdx,
                                    pos,
                                    iwdPath + "::" + entryName,
                                    static_cast<uint64_t>(info.uncompressed_size)
                                };
                            }
                        }
                    }
                    rc = unzGoToNextFile(uf);
                }
            }
        }

        [[nodiscard]] bool Enabled() const
        {
            return m_enabled;
        }

        std::optional<IwiHeaderInfo> Find(const std::string& imageName) const
        {
            const std::string lower = ToLowerAscii(imageName);

            for (const auto& dir : m_imagesDirs)
            {
                const std::array<fs::path, 2> candidates = {
                    fs::path(dir) / (imageName + ".iwi"),
                    fs::path(dir) / "images" / (imageName + ".iwi")
                };
                for (const auto& candidate : candidates)
                {
                    std::error_code ec;
                    if (fs::is_regular_file(candidate, ec))
                    {
                        IwiHeaderInfo info{};
                        info.source = candidate.string();
                        info.totalSize = fs::file_size(candidate, ec);
                        if (ec)
                            info.totalSize = 0;

                        std::ifstream f(candidate, std::ios::binary);
                        if (f.is_open())
                        {
                            f.read(reinterpret_cast<char*>(info.headerBytes.data()), static_cast<std::streamsize>(info.headerBytes.size()));
                            info.headerRead = static_cast<size_t>(f.gcount());
                        }
                        return info;
                    }
                }
            }

            auto it = m_iwdIndex.find(lower);
            if (it != m_iwdIndex.end())
            {
                const auto& loc = it->second;
                unzFile uf = m_archives[loc.archiveIdx].handle;
                IwiHeaderInfo info{};
                info.source = loc.source;
                info.totalSize = loc.totalSize;

                unz_file_pos posCopy = loc.pos;
                if (uf && unzGoToFilePos(uf, &posCopy) == UNZ_OK && unzOpenCurrentFile(uf) == UNZ_OK)
                {
                    int n = unzReadCurrentFile(uf, info.headerBytes.data(), static_cast<unsigned int>(info.headerBytes.size()));
                    if (n > 0)
                        info.headerRead = static_cast<size_t>(n);
                    unzCloseCurrentFile(uf);
                }
                return info;
            }

            return std::nullopt;
        }

    private:
        struct OpenArchive
        {
            std::string path;
            unzFile handle = nullptr;
        };

        struct IwdEntryLoc
        {
            size_t archiveIdx = 0;
            unz_file_pos pos{};
            std::string source;
            uint64_t totalSize = 0;
        };

        bool m_enabled = false;
        std::vector<std::string> m_imagesDirs;
        std::vector<OpenArchive> m_archives;
        std::unordered_map<std::string, IwdEntryLoc> m_iwdIndex;
    };

    void VerifyExternalIwi(const ExternalIwiLookup& lookup,
                           GameId gameId,
                           const std::string& imgName,
                           uint16_t expectedWidth,
                           uint16_t expectedHeight,
                           ImageIwiCheck& outCheck,
                           std::vector<DiagnosticEntry>& errors,
                           std::vector<DiagnosticEntry>& warnings)
    {
        if (!lookup.Enabled() || IsBuiltinImageName(imgName))
            return;

        outCheck.checked = true;
        auto found = lookup.Find(imgName);
        if (!found.has_value())
        {
            outCheck.found = false;
            outCheck.valid = false;
            errors.push_back({
                "IWI_MISSING",
                "image",
                imgName,
                "External IWI file images/" + imgName + ".iwi not found in provided --images-dir or --iwd"
            });
            return;
        }

        outCheck.found = true;
        outCheck.source = found->source;
        outCheck.fileSize = found->totalSize;

        const uint8_t expectedVersion = (gameId == GameId::T4) ? 6u : 13u;
        const size_t minHeaderSize = (gameId == GameId::T4) ? 28u : 48u;

        if (found->headerRead < minHeaderSize || found->totalSize < minHeaderSize)
        {
            outCheck.valid = false;
            errors.push_back({
                "IWI_TRUNCATED_HEADER",
                "image",
                imgName,
                "IWI file is smaller than required header size (" + std::to_string(minHeaderSize) + " bytes): " + found->source
            });
            return;
        }

        const auto& b = found->headerBytes;
        if (b[0] != 'I' || b[1] != 'W' || b[2] != 'i')
        {
            outCheck.valid = false;
            errors.push_back({
                "IWI_BAD_MAGIC",
                "image",
                imgName,
                "IWI header magic is not 'IWi': " + found->source
            });
            return;
        }

        outCheck.version = b[3];
        outCheck.format = static_cast<int8_t>(b[4]);
        outCheck.width = ReadU16LE(b.data() + 6);
        outCheck.height = ReadU16LE(b.data() + 8);
        outCheck.depth = ReadU16LE(b.data() + 10);
        outCheck.picmip0Size = (gameId == GameId::T4) ? ReadU32LE(b.data() + 12) : ReadU32LE(b.data() + 16);

        bool localOk = true;
        if (outCheck.version != expectedVersion)
        {
            localOk = false;
            errors.push_back({
                "IWI_WRONG_VERSION",
                "image",
                imgName,
                "Expected IWI version " + std::to_string(expectedVersion) + ", got " + std::to_string(outCheck.version)
            });
        }

        if (expectedWidth > 0 && expectedHeight > 0)
        {
            if (outCheck.width != expectedWidth || outCheck.height != expectedHeight)
            {
                localOk = false;
                errors.push_back({
                    "IWI_DIMENSION_MISMATCH",
                    "image",
                    imgName,
                    "IWI dimensions (" + std::to_string(outCheck.width) + "x" + std::to_string(outCheck.height)
                        + ") do not match GfxImage (" + std::to_string(expectedWidth) + "x" + std::to_string(expectedHeight) + ")"
                });
            }
        }
        else if (outCheck.width == 0 || outCheck.height == 0)
        {
            localOk = false;
            errors.push_back({
                "IWI_ZERO_DIMENSIONS",
                "image",
                imgName,
                "IWI header has zero width or height"
            });
        }

        if (static_cast<uint64_t>(outCheck.picmip0Size) != outCheck.fileSize)
        {
            localOk = false;
            errors.push_back({
                "IWI_PICMIP0_SIZE_MISMATCH",
                "image",
                imgName,
                "IWI fileSizeForPicmip[0] (" + std::to_string(outCheck.picmip0Size)
                    + ") does not equal actual IWI byte size (" + std::to_string(outCheck.fileSize) + ")"
            });
        }

        if (outCheck.format <= 0)
        {
            warnings.push_back({
                "IWI_UNKNOWN_FORMAT",
                "image",
                imgName,
                "IWI format code is invalid or zero: " + std::to_string(outCheck.format)
            });
        }

        outCheck.valid = localOk;
    }

    void InspectT4Zone(Zone& zone,
                       const CliOptions& opts,
                       const ExternalIwiLookup& iwiLookup,
                       VerificationReport& report)
    {
        report.game = "T4";
        uint64_t nonRefTotal = 0;

        for (const auto* asset : zone.m_pools)
        {
            if (asset && !asset->IsReference())
                ++nonRefTotal;
        }

        // XModels
        uint64_t xmodelCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T4::AssetXModel>())
        {
            if (!info || info->IsReference())
                continue;
            ++xmodelCount;

            const T4::XModel* m = info->Asset();
            XModelReport rec{};
            rec.name = info->m_name;
            if (!m)
            {
                report.errors.push_back({"XMODEL_NULL_ASSET", "xmodel", rec.name, "XModel asset pointer is null"});
                report.xmodels.push_back(std::move(rec));
                continue;
            }

            if (!m->name || m->name[0] == '\0')
                report.errors.push_back({"XMODEL_EMPTY_NAME", "xmodel", rec.name, "XModel has empty name"});

            rec.numBones = static_cast<int>(m->numBones);
            rec.numSurfs = static_cast<int>(m->numsurfs);
            rec.numLods = static_cast<int>(m->numLods);
            rec.radius = m->radius;
            rec.mins = {m->mins.x, m->mins.y, m->mins.z};
            rec.maxs = {m->maxs.x, m->maxs.y, m->maxs.z};
            rec.hasSurfs = (m->surfs != nullptr);
            rec.hasMaterialHandles = (m->materialHandles != nullptr);

            rec.boundsFinite = std::isfinite(m->radius)
                && std::isfinite(m->mins.x) && std::isfinite(m->mins.y) && std::isfinite(m->mins.z)
                && std::isfinite(m->maxs.x) && std::isfinite(m->maxs.y) && std::isfinite(m->maxs.z);

            if (rec.numBones > 128)
            {
                report.errors.push_back({
                    "XMODEL_BONE_LIMIT_EXCEEDED",
                    "xmodel",
                    rec.name,
                    "XModel bone count " + std::to_string(rec.numBones) + " exceeds hard 128-bone limit"
                });
            }

            if (!rec.boundsFinite)
            {
                report.errors.push_back({
                    "XMODEL_NON_FINITE_BOUNDS",
                    "xmodel",
                    rec.name,
                    "XModel has non-finite mins, maxs, or radius"
                });
            }

            const bool isEmptyTagModel = (rec.name == "void" || rec.name == "tag_origin");
            if (rec.numSurfs <= 0)
            {
                if (!isEmptyTagModel || opts.strict)
                {
                    report.errors.push_back({
                        "XMODEL_ZERO_SURFS",
                        "xmodel",
                        rec.name,
                        "XModel has zero surfaces"
                    });
                }
                else
                {
                    report.warnings.push_back({
                        "XMODEL_ZERO_SURFS",
                        "xmodel",
                        rec.name,
                        "Empty tag XModel has zero surfaces"
                    });
                }
            }
            else
            {
                if (!m->surfs)
                {
                    report.errors.push_back({"XMODEL_NULL_SURFS", "xmodel", rec.name, "XModel has numsurfs > 0 but surfs pointer is null"});
                }
                else
                {
                    for (int i = 0; i < rec.numSurfs; ++i)
                    {
                        rec.totalVerts += m->surfs[i].vertCount;
                        rec.totalTris += m->surfs[i].triCount;
                    }
                    if (rec.totalVerts == 0 || rec.totalTris == 0)
                    {
                        report.errors.push_back({
                            "XMODEL_EMPTY_GEOMETRY",
                            "xmodel",
                            rec.name,
                            "XModel surfaces have zero total vertices or triangles"
                        });
                    }
                }

                if (!m->materialHandles)
                {
                    report.errors.push_back({"XMODEL_NULL_MATERIALS", "xmodel", rec.name, "XModel has numsurfs > 0 but materialHandles is null"});
                }
                else
                {
                    for (int i = 0; i < rec.numSurfs; ++i)
                    {
                        if (!m->materialHandles[i])
                        {
                            report.errors.push_back({
                                "XMODEL_NULL_MATERIAL_ENTRY",
                                "xmodel",
                                rec.name,
                                "XModel materialHandles[" + std::to_string(i) + "] is null"
                            });
                            break;
                        }
                    }
                }
            }

            report.xmodels.push_back(std::move(rec));
        }

        // XAnims
        uint64_t xanimCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T4::AssetXAnim>())
        {
            if (!info || info->IsReference())
                continue;
            ++xanimCount;

            const T4::XAnimParts* a = info->Asset();
            XAnimReport rec{};
            rec.name = info->m_name;
            if (!a)
            {
                report.errors.push_back({"XANIM_NULL_ASSET", "xanim", rec.name, "XAnimParts pointer is null"});
                report.xanims.push_back(std::move(rec));
                continue;
            }

            rec.boneCountAll = static_cast<int>(a->boneCount[T4::PART_TYPE_ALL]);
            rec.numFrames = static_cast<int>(a->numframes);
            rec.framerate = a->framerate;
            rec.loop = a->bLoop;
            rec.delta = a->bDelta;
            rec.notifyCount = static_cast<int>(a->notifyCount);
            rec.hasNames = (a->names != nullptr);

            if (rec.boneCountAll > 0 && !a->names)
            {
                report.errors.push_back({
                    "XANIM_NULL_NAMES",
                    "xanim",
                    rec.name,
                    "XAnim has boneCount[PART_TYPE_ALL] > 0 but names pointer is null"
                });
            }
            if (rec.boneCountAll > 128)
            {
                report.errors.push_back({
                    "XANIM_BONE_LIMIT_EXCEEDED",
                    "xanim",
                    rec.name,
                    "XAnim bone count " + std::to_string(rec.boneCountAll) + " exceeds 128-bone limit"
                });
            }

            report.xanims.push_back(std::move(rec));
        }

        // GfxImages
        uint64_t imageCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T4::AssetImage>())
        {
            if (!info || info->IsReference())
                continue;
            ++imageCount;

            const T4::GfxImage* img = info->Asset();
            ImageReport rec{};
            rec.name = info->m_name;
            if (!img)
            {
                report.errors.push_back({"GFXIMAGE_NULL_ASSET", "image", rec.name, "GfxImage pointer is null"});
                report.images.push_back(std::move(rec));
                continue;
            }

            const std::string nameStr = SafeCString(img->name);
            if (nameStr.empty())
                report.errors.push_back({"GFXIMAGE_EMPTY_NAME", "image", rec.name, "GfxImage has empty name"});

            rec.mapType = static_cast<int>(img->mapType);
            rec.semantic = static_cast<int>(static_cast<unsigned char>(img->semantic));
            rec.category = static_cast<int>(static_cast<unsigned char>(img->category));
            rec.delayLoadPixels = img->delayLoadPixels;
            rec.width = img->width;
            rec.height = img->height;
            rec.depth = img->depth;
            rec.hasLoadDef = (img->texture.loadDef != nullptr);
            if (img->texture.loadDef)
            {
                rec.loadDefFormat = img->texture.loadDef->format;
                rec.loadDefResourceSize = img->texture.loadDef->resourceSize;
            }

            const bool isBuiltin = IsBuiltinImageName(nameStr);
            const bool isDiskImage = (rec.category == T4::IMG_CATEGORY_LOAD_FROM_FILE);
            const bool zeroMetadataBug = (rec.width > 0 && rec.mapType == 0 && rec.category == 0);

            if (zeroMetadataBug)
            {
                report.errors.push_back({
                    "GFXIMAGE_ZERO_METADATA",
                    "image",
                    rec.name,
                    "GfxImage has non-zero width with zero mapType and category (OAT zeroed metadata bug)"
                });
            }
            else if (!isBuiltin && (isDiskImage || opts.strict))
            {
                if (rec.mapType == 0)
                    report.errors.push_back({"GFXIMAGE_ZERO_MAPTYPE", "image", rec.name, "GfxImage mapType is 0"});
                if (rec.category == 0)
                    report.errors.push_back({"GFXIMAGE_ZERO_CATEGORY", "image", rec.name, "GfxImage category is 0"});

                if (rec.hasLoadDef)
                {
                    if (rec.loadDefFormat == 0)
                    {
                        report.errors.push_back({
                            "GFXIMAGE_ZERO_FORMAT",
                            "image",
                            rec.name,
                            "GfxImage loadDef->format is 0"
                        });
                    }
                    if (rec.width == 0 || rec.height == 0)
                    {
                        report.errors.push_back({
                            "GFXIMAGE_ZERO_DIMENSIONS",
                            "image",
                            rec.name,
                            "Inline GfxImage has zero width or height"
                        });
                    }
                }
                else if (opts.strict && (rec.width == 0 || rec.height == 0))
                {
                    report.warnings.push_back({
                        "GFXIMAGE_DEFERRED_DIMENSIONS",
                        "image",
                        rec.name,
                        "External T4 GfxImage has zero dimensions in zone (resolved from IWI at load)"
                    });
                }
            }

            if (isDiskImage || (!isBuiltin && !rec.hasLoadDef))
            {
                VerifyExternalIwi(iwiLookup, GameId::T4, nameStr.empty() ? rec.name : nameStr, rec.width, rec.height, rec.iwi, report.errors, report.warnings);
            }

            report.images.push_back(std::move(rec));
        }

        // Materials
        uint64_t materialCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T4::AssetMaterial>())
        {
            if (!info || info->IsReference())
                continue;
            ++materialCount;

            const T4::Material* mat = info->Asset();
            MaterialReport rec{};
            rec.name = info->m_name;
            if (!mat)
            {
                report.errors.push_back({"MATERIAL_NULL_ASSET", "material", rec.name, "Material pointer is null"});
                report.materials.push_back(std::move(rec));
                continue;
            }

            rec.textureCount = static_cast<int>(mat->textureCount);
            if (!mat->techniqueSet || !mat->techniqueSet->name || mat->techniqueSet->name[0] == '\0')
            {
                report.errors.push_back({
                    "MATERIAL_NULL_TECHSET",
                    "material",
                    rec.name,
                    "Material has null or unnamed techniqueSet"
                });
            }
            else
            {
                rec.techset = mat->techniqueSet->name;
            }

            if (rec.textureCount > 0)
            {
                if (!mat->textureTable)
                {
                    report.errors.push_back({
                        "MATERIAL_NULL_TEXTURE_TABLE",
                        "material",
                        rec.name,
                        "Material has textureCount > 0 but textureTable is null"
                    });
                }
                else
                {
                    for (int i = 0; i < rec.textureCount; ++i)
                    {
                        const auto& tex = mat->textureTable[i];
                        bool entryValid = (tex.semantic == T4::TS_WATER_MAP) ? (tex.u.water != nullptr) : (tex.u.image != nullptr);
                        if (entryValid)
                            ++rec.validTextures;
                        else
                            report.errors.push_back({
                                "MATERIAL_NULL_TEXTURE_ENTRY",
                                "material",
                                rec.name,
                                "Material textureTable[" + std::to_string(i) + "] has null image/water pointer"
                            });
                    }
                }
            }

            report.materials.push_back(std::move(rec));
        }

        // Weapons
        uint64_t weaponCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T4::AssetWeapon>())
        {
            if (!info || info->IsReference())
                continue;
            ++weaponCount;

            const T4::WeaponDef* w = info->Asset();
            WeaponReport rec{};
            rec.name = info->m_name;
            if (!w)
            {
                report.errors.push_back({"WEAPON_NULL_ASSET", "weapon", rec.name, "T4 WeaponDef pointer is null"});
                report.weapons.push_back(std::move(rec));
                continue;
            }

            if (!w->szInternalName || w->szInternalName[0] == '\0')
                report.errors.push_back({"WEAPON_EMPTY_INTERNAL_NAME", "weapon", rec.name, "WeaponDef szInternalName is null or empty"});
            rec.displayName = SafeCString(w->szDisplayName);
            rec.hasHandModel = (w->handXModel != nullptr);
            for (int i = 0; i < 16; ++i)
            {
                if (w->gunXModel[i])
                    ++rec.gunModelCount;
                if (w->worldModel[i])
                    ++rec.worldModelCount;
            }
            for (int i = 0; i < 35; ++i)
            {
                if (w->szXAnims[i] && w->szXAnims[i][0] != '\0')
                    ++rec.xanimCount;
            }

            report.weapons.push_back(std::move(rec));
        }

        // Sounds
        uint64_t soundCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T4::AssetSound>())
        {
            if (!info || info->IsReference())
                continue;
            ++soundCount;

            const T4::snd_alias_list_t* s = info->Asset();
            SoundReport rec{};
            rec.name = info->m_name;
            rec.kind = "sound";
            if (!s)
            {
                report.errors.push_back({"SOUND_NULL_ASSET", "sound", rec.name, "T4 snd_alias_list_t pointer is null"});
            }
            else
            {
                rec.entryCount = static_cast<uint64_t>(std::max(0, s->count));
                if (s->count > 0 && !s->head)
                    report.errors.push_back({"SOUND_NULL_HEAD", "sound", rec.name, "T4 snd_alias_list_t has count > 0 but head is null"});
            }
            report.sounds.push_back(std::move(rec));
        }

        uint64_t loadedSoundCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T4::AssetLoadedSound>())
        {
            if (!info || info->IsReference())
                continue;
            ++loadedSoundCount;

            const T4::LoadedSound* ls = info->Asset();
            SoundReport rec{};
            rec.name = info->m_name;
            rec.kind = "loaded_sound";
            if (!ls)
            {
                report.errors.push_back({"LOADED_SOUND_NULL_ASSET", "loaded_sound", rec.name, "T4 LoadedSound pointer is null"});
            }
            else
            {
                rec.entryCount = static_cast<uint64_t>(std::max(0, ls->sound.data_size));
            }
            report.sounds.push_back(std::move(rec));
        }

        // RawFiles
        uint64_t rawFileCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T4::AssetRawFile>())
        {
            if (!info || info->IsReference())
                continue;
            ++rawFileCount;

            const T4::RawFile* rf = info->Asset();
            RawFileReport rec{};
            rec.name = info->m_name;
            if (!rf)
            {
                report.errors.push_back({"RAWFILE_NULL_ASSET", "rawfile", rec.name, "RawFile pointer is null"});
            }
            else
            {
                rec.len = rf->len;
                rec.hasBuffer = (rf->buffer != nullptr);
                if (rf->len < 0 || (rf->len > 0 && !rf->buffer))
                    report.errors.push_back({"RAWFILE_INVALID_BUFFER", "rawfile", rec.name, "RawFile has invalid length or null buffer"});
            }
            report.rawfiles.push_back(std::move(rec));
        }

        report.assetCounts["total_including_refs"] = zone.m_pools.GetTotalAssetCount();
        report.assetCounts["total_non_ref"] = nonRefTotal;
        report.assetCounts["xmodels"] = xmodelCount;
        report.assetCounts["xanims"] = xanimCount;
        report.assetCounts["images"] = imageCount;
        report.assetCounts["materials"] = materialCount;
        report.assetCounts["weapons"] = weaponCount;
        report.assetCounts["sounds"] = soundCount;
        report.assetCounts["loaded_sounds"] = loadedSoundCount;
        report.assetCounts["rawfiles"] = rawFileCount;
    }

    void InspectT5Zone(Zone& zone,
                       const CliOptions& opts,
                       const ExternalIwiLookup& iwiLookup,
                       VerificationReport& report)
    {
        report.game = "T5";
        uint64_t nonRefTotal = 0;

        for (const auto* asset : zone.m_pools)
        {
            if (asset && !asset->IsReference())
                ++nonRefTotal;
        }

        // XModels
        uint64_t xmodelCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T5::AssetXModel>())
        {
            if (!info || info->IsReference())
                continue;
            ++xmodelCount;

            const T5::XModel* m = info->Asset();
            XModelReport rec{};
            rec.name = info->m_name;
            if (!m)
            {
                report.errors.push_back({"XMODEL_NULL_ASSET", "xmodel", rec.name, "XModel asset pointer is null"});
                report.xmodels.push_back(std::move(rec));
                continue;
            }

            if (!m->name || m->name[0] == '\0')
                report.errors.push_back({"XMODEL_EMPTY_NAME", "xmodel", rec.name, "XModel has empty name"});

            rec.numBones = static_cast<int>(m->numBones);
            rec.numSurfs = static_cast<int>(m->numsurfs);
            rec.numLods = static_cast<int>(m->numLods);
            rec.radius = m->radius;
            rec.mins = {m->mins.x, m->mins.y, m->mins.z};
            rec.maxs = {m->maxs.x, m->maxs.y, m->maxs.z};
            rec.hasSurfs = (m->surfs != nullptr);
            rec.hasMaterialHandles = (m->materialHandles != nullptr);
            rec.hasHighMipBounds = (m->streamInfo.highMipBounds != nullptr);

            rec.boundsFinite = std::isfinite(m->radius)
                && std::isfinite(m->mins.x) && std::isfinite(m->mins.y) && std::isfinite(m->mins.z)
                && std::isfinite(m->maxs.x) && std::isfinite(m->maxs.y) && std::isfinite(m->maxs.z);

            if (rec.numBones > 128)
            {
                report.errors.push_back({
                    "XMODEL_BONE_LIMIT_EXCEEDED",
                    "xmodel",
                    rec.name,
                    "XModel bone count " + std::to_string(rec.numBones) + " exceeds hard 128-bone limit"
                });
            }

            if (!rec.boundsFinite)
            {
                report.errors.push_back({
                    "XMODEL_NON_FINITE_BOUNDS",
                    "xmodel",
                    rec.name,
                    "XModel has non-finite mins, maxs, or radius"
                });
            }

            const bool isEmptyTagModel = (rec.name == "void" || rec.name == "tag_origin");
            if (rec.numSurfs <= 0)
            {
                if (!isEmptyTagModel || opts.strict)
                {
                    report.errors.push_back({
                        "XMODEL_ZERO_SURFS",
                        "xmodel",
                        rec.name,
                        "XModel has zero surfaces"
                    });
                }
                else
                {
                    report.warnings.push_back({
                        "XMODEL_ZERO_SURFS",
                        "xmodel",
                        rec.name,
                        "Empty tag XModel has zero surfaces"
                    });
                }
            }
            else
            {
                if (!m->streamInfo.highMipBounds)
                {
                    report.errors.push_back({
                        "T5_XMODEL_NULL_HIGHMIP_BOUNDS",
                        "xmodel",
                        rec.name,
                        "T5 XModel has NULL streamInfo.highMipBounds (causes BlackOps.exe r_stream.cpp crash)"
                    });
                }
                else
                {
                    for (int i = 0; i < rec.numSurfs; ++i)
                    {
                        const auto& hb = m->streamInfo.highMipBounds[i];
                        if (!std::isfinite(hb.center.x) || !std::isfinite(hb.center.y)
                            || !std::isfinite(hb.center.z) || !std::isfinite(hb.himipRadiusSq))
                        {
                            report.errors.push_back({
                                "T5_XMODEL_NON_FINITE_HIGHMIP_BOUNDS",
                                "xmodel",
                                rec.name,
                                "T5 XModel highMipBounds[" + std::to_string(i) + "] has non-finite values"
                            });
                            break;
                        }
                    }
                }

                if (!m->surfs)
                {
                    report.errors.push_back({"XMODEL_NULL_SURFS", "xmodel", rec.name, "XModel has numsurfs > 0 but surfs pointer is null"});
                }
                else
                {
                    for (int i = 0; i < rec.numSurfs; ++i)
                    {
                        rec.totalVerts += m->surfs[i].vertCount;
                        rec.totalTris += m->surfs[i].triCount;
                    }
                    if (rec.totalVerts == 0 || rec.totalTris == 0)
                    {
                        report.errors.push_back({
                            "XMODEL_EMPTY_GEOMETRY",
                            "xmodel",
                            rec.name,
                            "XModel surfaces have zero total vertices or triangles"
                        });
                    }
                }

                if (!m->materialHandles)
                {
                    report.errors.push_back({"XMODEL_NULL_MATERIALS", "xmodel", rec.name, "XModel has numsurfs > 0 but materialHandles is null"});
                }
                else
                {
                    for (int i = 0; i < rec.numSurfs; ++i)
                    {
                        if (!m->materialHandles[i])
                        {
                            report.errors.push_back({
                                "XMODEL_NULL_MATERIAL_ENTRY",
                                "xmodel",
                                rec.name,
                                "XModel materialHandles[" + std::to_string(i) + "] is null"
                            });
                            break;
                        }
                    }
                }
            }

            report.xmodels.push_back(std::move(rec));
        }

        // XAnims
        uint64_t xanimCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T5::AssetXAnim>())
        {
            if (!info || info->IsReference())
                continue;
            ++xanimCount;

            const T5::XAnimParts* a = info->Asset();
            XAnimReport rec{};
            rec.name = info->m_name;
            if (!a)
            {
                report.errors.push_back({"XANIM_NULL_ASSET", "xanim", rec.name, "XAnimParts pointer is null"});
                report.xanims.push_back(std::move(rec));
                continue;
            }

            rec.boneCountAll = static_cast<int>(a->boneCount[T5::PART_TYPE_ALL]);
            rec.numFrames = static_cast<int>(a->numframes);
            rec.framerate = a->framerate;
            rec.loop = a->bLoop;
            rec.delta = a->bDelta;
            rec.notifyCount = static_cast<int>(a->notifyCount);
            rec.hasNames = (a->names != nullptr);

            if (rec.boneCountAll > 0 && !a->names)
            {
                report.errors.push_back({
                    "XANIM_NULL_NAMES",
                    "xanim",
                    rec.name,
                    "XAnim has boneCount[PART_TYPE_ALL] > 0 but names pointer is null"
                });
            }
            if (rec.boneCountAll > 128)
            {
                report.errors.push_back({
                    "XANIM_BONE_LIMIT_EXCEEDED",
                    "xanim",
                    rec.name,
                    "XAnim bone count " + std::to_string(rec.boneCountAll) + " exceeds 128-bone limit"
                });
            }

            report.xanims.push_back(std::move(rec));
        }

        // GfxImages
        uint64_t imageCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T5::AssetImage>())
        {
            if (!info || info->IsReference())
                continue;
            ++imageCount;

            const T5::GfxImage* img = info->Asset();
            ImageReport rec{};
            rec.name = info->m_name;
            if (!img)
            {
                report.errors.push_back({"GFXIMAGE_NULL_ASSET", "image", rec.name, "GfxImage pointer is null"});
                report.images.push_back(std::move(rec));
                continue;
            }

            const std::string nameStr = SafeCString(img->name);
            if (nameStr.empty())
                report.errors.push_back({"GFXIMAGE_EMPTY_NAME", "image", rec.name, "GfxImage has empty name"});

            rec.mapType = static_cast<int>(static_cast<unsigned char>(img->mapType));
            rec.semantic = static_cast<int>(static_cast<unsigned char>(img->semantic));
            rec.category = static_cast<int>(static_cast<unsigned char>(img->category));
            rec.delayLoadPixels = img->delayLoadPixels;
            rec.width = img->width;
            rec.height = img->height;
            rec.depth = img->depth;
            rec.hasLoadDef = (img->texture.loadDef != nullptr);
            if (img->texture.loadDef)
            {
                rec.loadDefFormat = img->texture.loadDef->format;
                rec.loadDefResourceSize = static_cast<uint32_t>(std::max(0, img->texture.loadDef->resourceSize));
            }

            const bool isBuiltin = IsBuiltinImageName(nameStr);
            const bool isDiskImage = (rec.category == T5::IMG_CATEGORY_LOAD_FROM_FILE);
            const bool zeroMetadataBug = (rec.mapType == 0 && rec.category == 0 && (rec.width > 0 || (!isBuiltin && !rec.delayLoadPixels)));

            if (zeroMetadataBug)
            {
                report.errors.push_back({
                    "GFXIMAGE_ZERO_METADATA",
                    "image",
                    rec.name,
                    "T5 GfxImage has zero mapType and category (OAT v0.32.0 zeroed GfxImage metadata bug)"
                });
            }
            else if (!isBuiltin && (isDiskImage || !rec.delayLoadPixels || opts.strict))
            {
                const bool isAutoOrTemp = (rec.category == T5::IMG_CATEGORY_AUTO_GENERATED
                                           || rec.category == T5::IMG_CATEGORY_RENDERTARGET
                                           || rec.category == T5::IMG_CATEGORY_TEMP
                                           || rec.category == T5::IMG_CATEGORY_WATER);
                if (!isAutoOrTemp || opts.strict)
                {
                    if (rec.mapType == 0)
                        report.errors.push_back({"GFXIMAGE_ZERO_MAPTYPE", "image", rec.name, "T5 GfxImage mapType is 0"});
                    if (rec.category == 0)
                        report.errors.push_back({"GFXIMAGE_ZERO_CATEGORY", "image", rec.name, "T5 GfxImage category is 0"});
                    if (rec.width == 0 || rec.height == 0)
                        report.errors.push_back({"GFXIMAGE_ZERO_DIMENSIONS", "image", rec.name, "T5 GfxImage has zero width or height"});
                    if (rec.hasLoadDef && rec.loadDefFormat == 0)
                        report.errors.push_back({"GFXIMAGE_ZERO_FORMAT", "image", rec.name, "T5 GfxImage loadDef->format is 0"});
                }
            }

            if (isDiskImage && !isBuiltin)
            {
                VerifyExternalIwi(iwiLookup, GameId::T5, nameStr.empty() ? rec.name : nameStr, rec.width, rec.height, rec.iwi, report.errors, report.warnings);
            }

            report.images.push_back(std::move(rec));
        }

        // Materials
        uint64_t materialCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T5::AssetMaterial>())
        {
            if (!info || info->IsReference())
                continue;
            ++materialCount;

            const T5::Material* mat = info->Asset();
            MaterialReport rec{};
            rec.name = info->m_name;
            if (!mat)
            {
                report.errors.push_back({"MATERIAL_NULL_ASSET", "material", rec.name, "Material pointer is null"});
                report.materials.push_back(std::move(rec));
                continue;
            }

            rec.textureCount = static_cast<int>(mat->textureCount);
            if (!mat->techniqueSet || !mat->techniqueSet->name || mat->techniqueSet->name[0] == '\0')
            {
                report.errors.push_back({
                    "MATERIAL_NULL_TECHSET",
                    "material",
                    rec.name,
                    "Material has null or unnamed techniqueSet"
                });
            }
            else
            {
                rec.techset = mat->techniqueSet->name;
            }

            if (rec.textureCount > 0)
            {
                if (!mat->textureTable)
                {
                    report.errors.push_back({
                        "MATERIAL_NULL_TEXTURE_TABLE",
                        "material",
                        rec.name,
                        "Material has textureCount > 0 but textureTable is null"
                    });
                }
                else
                {
                    for (int i = 0; i < rec.textureCount; ++i)
                    {
                        const auto& tex = mat->textureTable[i];
                        bool entryValid = (tex.semantic == T5::TS_WATER_MAP) ? (tex.u.water != nullptr) : (tex.u.image != nullptr);
                        if (entryValid)
                            ++rec.validTextures;
                        else
                            report.errors.push_back({
                                "MATERIAL_NULL_TEXTURE_ENTRY",
                                "material",
                                rec.name,
                                "Material textureTable[" + std::to_string(i) + "] has null image/water pointer"
                            });
                    }
                }
            }

            report.materials.push_back(std::move(rec));
        }

        // Weapons
        uint64_t weaponCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T5::AssetWeapon>())
        {
            if (!info || info->IsReference())
                continue;
            ++weaponCount;

            const T5::WeaponVariantDef* w = info->Asset();
            WeaponReport rec{};
            rec.name = info->m_name;
            if (!w)
            {
                report.errors.push_back({"WEAPON_NULL_ASSET", "weapon", rec.name, "T5 WeaponVariantDef pointer is null"});
                report.weapons.push_back(std::move(rec));
                continue;
            }

            if (!w->szInternalName || w->szInternalName[0] == '\0')
                report.errors.push_back({"WEAPON_EMPTY_INTERNAL_NAME", "weapon", rec.name, "WeaponVariantDef szInternalName is null or empty"});
            rec.displayName = SafeCString(w->szDisplayName);
            rec.hasWeapDef = (w->weapDef != nullptr);

            if (!w->weapDef)
            {
                report.errors.push_back({"T5_WEAPON_NULL_WEAPDEF", "weapon", rec.name, "T5 WeaponVariantDef has null weapDef pointer"});
            }
            else
            {
                rec.hasHandModel = (w->weapDef->handXModel != nullptr);
                if (w->weapDef->gunXModel)
                {
                    for (int i = 0; i < 16; ++i)
                    {
                        if (w->weapDef->gunXModel[i])
                            ++rec.gunModelCount;
                    }
                }
                if (w->weapDef->worldModel)
                {
                    for (int i = 0; i < 16; ++i)
                    {
                        if (w->weapDef->worldModel[i])
                            ++rec.worldModelCount;
                    }
                }
            }

            if (w->szXAnims)
            {
                for (int i = 0; i < 66; ++i)
                {
                    if (w->szXAnims[i] && w->szXAnims[i][0] != '\0')
                        ++rec.xanimCount;
                }
            }

            report.weapons.push_back(std::move(rec));
        }

        // SoundBanks & SoundPatches
        uint64_t soundBankCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T5::AssetSoundBank>())
        {
            if (!info || info->IsReference())
                continue;
            ++soundBankCount;

            const T5::SndBank* sb = info->Asset();
            SoundReport rec{};
            rec.name = info->m_name;
            rec.kind = "sound_bank";
            if (!sb)
            {
                report.errors.push_back({"SOUNDBANK_NULL_ASSET", "sound", rec.name, "T5 SndBank pointer is null"});
            }
            else
            {
                rec.entryCount = sb->aliasCount;
                if (sb->aliasCount > 0 && !sb->alias)
                    report.errors.push_back({"SOUNDBANK_NULL_ALIAS", "sound", rec.name, "T5 SndBank has aliasCount > 0 but alias pointer is null"});
            }
            report.sounds.push_back(std::move(rec));
        }

        uint64_t soundPatchCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T5::AssetSoundPatch>())
        {
            if (!info || info->IsReference())
                continue;
            ++soundPatchCount;

            const T5::SndPatch* sp = info->Asset();
            SoundReport rec{};
            rec.name = info->m_name;
            rec.kind = "sound_patch";
            if (!sp)
                report.errors.push_back({"SOUNDPATCH_NULL_ASSET", "sound_patch", rec.name, "T5 SndPatch pointer is null"});
            else
                rec.entryCount = sp->elementCount;
            report.sounds.push_back(std::move(rec));
        }

        // RawFiles
        uint64_t rawFileCount = 0;
        for (const auto* info : zone.m_pools.PoolAssets<T5::AssetRawFile>())
        {
            if (!info || info->IsReference())
                continue;
            ++rawFileCount;

            const T5::RawFile* rf = info->Asset();
            RawFileReport rec{};
            rec.name = info->m_name;
            if (!rf)
            {
                report.errors.push_back({"RAWFILE_NULL_ASSET", "rawfile", rec.name, "RawFile pointer is null"});
            }
            else
            {
                rec.len = rf->len;
                rec.hasBuffer = (rf->buffer != nullptr);
                if (rf->len < 0 || (rf->len > 0 && !rf->buffer))
                    report.errors.push_back({"RAWFILE_INVALID_BUFFER", "rawfile", rec.name, "RawFile has invalid length or null buffer"});
            }
            report.rawfiles.push_back(std::move(rec));
        }

        report.assetCounts["total_including_refs"] = zone.m_pools.GetTotalAssetCount();
        report.assetCounts["total_non_ref"] = nonRefTotal;
        report.assetCounts["xmodels"] = xmodelCount;
        report.assetCounts["xanims"] = xanimCount;
        report.assetCounts["images"] = imageCount;
        report.assetCounts["materials"] = materialCount;
        report.assetCounts["weapons"] = weaponCount;
        report.assetCounts["sounds"] = soundBankCount;
        report.assetCounts["sound_patches"] = soundPatchCount;
        report.assetCounts["rawfiles"] = rawFileCount;
    }

    void WriteDiagnosticsArray(std::ostream& os, const std::vector<DiagnosticEntry>& list)
    {
        os << "[";
        for (size_t i = 0; i < list.size(); ++i)
        {
            if (i > 0)
                os << ",";
            os << "\n    {\"code\": " << JsonEscape(list[i].code)
               << ", \"asset_type\": " << JsonEscape(list[i].assetType)
               << ", \"asset_name\": " << JsonEscape(list[i].assetName)
               << ", \"message\": " << JsonEscape(list[i].message) << "}";
        }
        if (!list.empty())
            os << "\n  ";
        os << "]";
    }

    void EmitJsonReport(std::ostream& os, const VerificationReport& r)
    {
        os << "{\n";
        os << "  \"ok\": " << (r.ok ? "true" : "false") << ",\n";
        os << "  \"game\": " << JsonEscape(r.game) << ",\n";
        os << "  \"zone_name\": " << JsonEscape(r.zoneName) << ",\n";
        os << "  \"ff_path\": " << JsonEscape(r.ffPath) << ",\n";

        os << "  \"asset_counts\": {";
        bool firstCount = true;
        for (const auto& [k, v] : r.assetCounts)
        {
            if (!firstCount)
                os << ",";
            firstCount = false;
            os << "\n    " << JsonEscape(k) << ": " << v;
        }
        if (!r.assetCounts.empty())
            os << "\n  ";
        os << "},\n";

        os << "  \"errors\": ";
        WriteDiagnosticsArray(os, r.errors);
        os << ",\n";

        os << "  \"warnings\": ";
        WriteDiagnosticsArray(os, r.warnings);
        os << ",\n";

        os << "  \"xmodels\": [";
        for (size_t i = 0; i < r.xmodels.size(); ++i)
        {
            const auto& m = r.xmodels[i];
            if (i > 0)
                os << ",";
            os << "\n    {\"name\": " << JsonEscape(m.name)
               << ", \"num_bones\": " << m.numBones
               << ", \"num_surfs\": " << m.numSurfs
               << ", \"num_lods\": " << m.numLods
               << ", \"total_verts\": " << m.totalVerts
               << ", \"total_tris\": " << m.totalTris
               << ", \"radius\": " << JsonFloat(m.radius)
               << ", \"mins\": [" << JsonFloat(m.mins[0]) << ", " << JsonFloat(m.mins[1]) << ", " << JsonFloat(m.mins[2]) << "]"
               << ", \"maxs\": [" << JsonFloat(m.maxs[0]) << ", " << JsonFloat(m.maxs[1]) << ", " << JsonFloat(m.maxs[2]) << "]"
               << ", \"has_surfs\": " << (m.hasSurfs ? "true" : "false")
               << ", \"has_material_handles\": " << (m.hasMaterialHandles ? "true" : "false")
               << ", \"bounds_finite\": " << (m.boundsFinite ? "true" : "false");
            if (m.hasHighMipBounds.has_value())
                os << ", \"has_highmip_bounds\": " << (*m.hasHighMipBounds ? "true" : "false");
            os << "}";
        }
        if (!r.xmodels.empty())
            os << "\n  ";
        os << "],\n";

        os << "  \"images\": [";
        for (size_t i = 0; i < r.images.size(); ++i)
        {
            const auto& img = r.images[i];
            if (i > 0)
                os << ",";
            os << "\n    {\"name\": " << JsonEscape(img.name)
               << ", \"map_type\": " << img.mapType
               << ", \"semantic\": " << img.semantic
               << ", \"category\": " << img.category
               << ", \"delay_load_pixels\": " << (img.delayLoadPixels ? "true" : "false")
               << ", \"width\": " << img.width
               << ", \"height\": " << img.height
               << ", \"depth\": " << img.depth
               << ", \"has_load_def\": " << (img.hasLoadDef ? "true" : "false")
               << ", \"load_def_format\": " << img.loadDefFormat
               << ", \"load_def_resource_size\": " << img.loadDefResourceSize;
            if (img.iwi.checked)
            {
                os << ", \"iwi\": {\"found\": " << (img.iwi.found ? "true" : "false")
                   << ", \"valid\": " << (img.iwi.valid ? "true" : "false")
                   << ", \"source\": " << JsonEscape(img.iwi.source)
                   << ", \"version\": " << static_cast<int>(img.iwi.version)
                   << ", \"format\": " << img.iwi.format
                   << ", \"width\": " << img.iwi.width
                   << ", \"height\": " << img.iwi.height
                   << ", \"depth\": " << img.iwi.depth
                   << ", \"picmip0_size\": " << img.iwi.picmip0Size
                   << ", \"file_size\": " << img.iwi.fileSize << "}";
            }
            os << "}";
        }
        if (!r.images.empty())
            os << "\n  ";
        os << "],\n";

        os << "  \"xanims\": [";
        for (size_t i = 0; i < r.xanims.size(); ++i)
        {
            const auto& a = r.xanims[i];
            if (i > 0)
                os << ",";
            os << "\n    {\"name\": " << JsonEscape(a.name)
               << ", \"bone_count\": " << a.boneCountAll
               << ", \"num_frames\": " << a.numFrames
               << ", \"framerate\": " << JsonFloat(a.framerate)
               << ", \"loop\": " << (a.loop ? "true" : "false")
               << ", \"delta\": " << (a.delta ? "true" : "false")
               << ", \"notify_count\": " << a.notifyCount
               << ", \"has_names\": " << (a.hasNames ? "true" : "false") << "}";
        }
        if (!r.xanims.empty())
            os << "\n  ";
        os << "],\n";

        os << "  \"materials\": [";
        for (size_t i = 0; i < r.materials.size(); ++i)
        {
            const auto& mat = r.materials[i];
            if (i > 0)
                os << ",";
            os << "\n    {\"name\": " << JsonEscape(mat.name)
               << ", \"techset\": " << JsonEscape(mat.techset)
               << ", \"texture_count\": " << mat.textureCount
               << ", \"valid_textures\": " << mat.validTextures << "}";
        }
        if (!r.materials.empty())
            os << "\n  ";
        os << "],\n";

        os << "  \"weapons\": [";
        for (size_t i = 0; i < r.weapons.size(); ++i)
        {
            const auto& w = r.weapons[i];
            if (i > 0)
                os << ",";
            os << "\n    {\"name\": " << JsonEscape(w.name)
               << ", \"display_name\": " << JsonEscape(w.displayName)
               << ", \"has_weapdef\": " << (w.hasWeapDef ? "true" : "false")
               << ", \"gun_model_count\": " << w.gunModelCount
               << ", \"world_model_count\": " << w.worldModelCount
               << ", \"has_hand_model\": " << (w.hasHandModel ? "true" : "false")
               << ", \"xanim_count\": " << w.xanimCount << "}";
        }
        if (!r.weapons.empty())
            os << "\n  ";
        os << "],\n";

        os << "  \"sounds\": [";
        for (size_t i = 0; i < r.sounds.size(); ++i)
        {
            const auto& s = r.sounds[i];
            if (i > 0)
                os << ",";
            os << "\n    {\"name\": " << JsonEscape(s.name)
               << ", \"kind\": " << JsonEscape(s.kind)
               << ", \"entry_count\": " << s.entryCount << "}";
        }
        if (!r.sounds.empty())
            os << "\n  ";
        os << "],\n";

        os << "  \"rawfiles\": [";
        for (size_t i = 0; i < r.rawfiles.size(); ++i)
        {
            const auto& rf = r.rawfiles[i];
            if (i > 0)
                os << ",";
            os << "\n    {\"name\": " << JsonEscape(rf.name)
               << ", \"len\": " << rf.len
               << ", \"has_buffer\": " << (rf.hasBuffer ? "true" : "false") << "}";
        }
        if (!r.rawfiles.empty())
            os << "\n  ";
        os << "]\n";

        os << "}\n";
    }

    bool ParseArgs(int argc, char** argv, CliOptions& opts, std::string& errorMsg)
    {
        for (int i = 1; i < argc; ++i)
        {
            std::string arg = argv[i];
            if (arg == "-h" || arg == "--help")
            {
                opts.showHelp = true;
                return true;
            }
            else if (arg == "--json")
            {
                opts.jsonOutput = true;
            }
            else if (arg == "--strict")
            {
                opts.strict = true;
            }
            else if (arg == "--iwd")
            {
                if (i + 1 >= argc)
                {
                    errorMsg = "Missing value after --iwd";
                    return false;
                }
                opts.iwdPaths.emplace_back(argv[++i]);
            }
            else if (arg == "--images-dir")
            {
                if (i + 1 >= argc)
                {
                    errorMsg = "Missing value after --images-dir";
                    return false;
                }
                opts.imagesDirs.emplace_back(argv[++i]);
            }
            else if (!arg.empty() && arg[0] == '-')
            {
                errorMsg = "Unknown option: " + arg;
                return false;
            }
            else if (opts.ffPath.empty())
            {
                opts.ffPath = arg;
            }
            else
            {
                errorMsg = "Unexpected positional argument: " + arg;
                return false;
            }
        }

        if (opts.ffPath.empty() && !opts.showHelp)
        {
            errorMsg = "Missing required <zone.ff> argument";
            return false;
        }
        return true;
    }

    struct GuardedLoadContext
    {
        const CliOptions* opts = nullptr;
        const ExternalIwiLookup* iwiLookup = nullptr;
        std::string ffPath;
        std::string initialZoneName;
        std::string initialGame;
        bool zoneLoaded = false;
        std::string loadErr;
        VerificationReport* outReport = nullptr;
    };

    void RunGuardedLoadAndInspect(void* rawCtx)
    {
        auto* ctx = static_cast<GuardedLoadContext*>(rawCtx);
        std::unique_ptr<Zone> zone;

        try
        {
            auto loaded = ZoneLoading::LoadZone(ctx->ffPath, std::nullopt);
            if (loaded.has_value())
                zone = std::move(*loaded);
            else
                ctx->loadErr = loaded.error();
        }
        catch (const std::exception& ex)
        {
            ctx->loadErr = std::string("Exception while loading zone: ") + ex.what();
        }
        catch (...)
        {
            ctx->loadErr = "Unknown non-standard exception while loading zone";
        }

        if (!zone)
        {
            ctx->zoneLoaded = false;
            return;
        }

        VerificationReport localReport{};
        localReport.ffPath = ctx->ffPath;
        localReport.zoneName = zone->m_name.empty() ? ctx->initialZoneName : zone->m_name;
        localReport.game = ctx->initialGame;

        try
        {
            if (zone->m_game_id == GameId::T4)
            {
                InspectT4Zone(*zone, *ctx->opts, *ctx->iwiLookup, localReport);
            }
            else if (zone->m_game_id == GameId::T5)
            {
                InspectT5Zone(*zone, *ctx->opts, *ctx->iwiLookup, localReport);
            }
            else
            {
                const auto gameIdx = static_cast<unsigned>(zone->m_game_id);
                localReport.game = (gameIdx < static_cast<unsigned>(GameId::COUNT)) ? GameId_Names[gameIdx] : "UNKNOWN";
                localReport.errors.push_back({
                    "UNSUPPORTED_GAME",
                    "zone",
                    localReport.zoneName,
                    "af_zone_verify only supports T4 and T5 FastFiles, got: " + localReport.game
                });
            }
        }
        catch (const std::exception& ex)
        {
            localReport.errors.push_back({
                "INSPECT_EXCEPTION",
                "zone",
                localReport.zoneName,
                std::string("Exception during zone inspection: ") + ex.what()
            });
        }
        catch (...)
        {
            localReport.errors.push_back({
                "INSPECT_EXCEPTION",
                "zone",
                localReport.zoneName,
                "Unknown exception during zone inspection"
            });
        }

        // Destroy Zone inside the SEH-guarded scope so a corrupt asset destructor cannot crash main().
        zone.reset();

        *ctx->outReport = std::move(localReport);
        ctx->zoneLoaded = true;
    }

    void PrintUsage()
    {
        std::cout
            << "Usage: af_zone_verify.exe <zone.ff> [--json] [--iwd <path.iwd>] [--images-dir <dir>] [--strict]\n"
            << "Verifies T4 (World at War) and T5 (Black Ops 1) FastFile XAssets via OpenAssetTools ZoneLoading.\n";
    }
} // namespace

int main(int argc, char** argv)
{
    af_disable_crash_dialogs();

    CliOptions opts{};
    std::string parseError;
    if (!ParseArgs(argc, argv, opts, parseError))
    {
        VerificationReport report{};
        report.ok = false;
        report.errors.push_back({"CLI_ARGS_ERROR", "cli", "", parseError});
        EmitJsonReport(std::cout, report);
        return 1;
    }

    if (opts.showHelp)
    {
        PrintUsage();
        return 0;
    }

    VerificationReport report{};
    report.ffPath = opts.ffPath;
    report.zoneName = fs::path(opts.ffPath).filename().replace_extension().string();

    // Suppress OAT stdout info/warn noise so stdout remains pure valid JSON.
    con::set_use_color(false);
    con::set_log_level(con::LogLevel::ERROR);

    const PreValidationResult pre = PreValidateFastFile(opts.ffPath);
    if (!pre.game.empty())
        report.game = pre.game;

    if (!pre.ok)
    {
        report.ok = false;
        report.errors.push_back({pre.errorCode, "zone", report.zoneName, pre.errorMessage});
        EmitJsonReport(std::cout, report);
        return 1;
    }

    std::vector<DiagnosticEntry> iwdInitErrors;
    ExternalIwiLookup iwiLookup;
    iwiLookup.Init(opts.imagesDirs, opts.iwdPaths, iwdInitErrors);

    std::ostringstream capturedCerr;
    std::streambuf* oldCerrBuf = std::cerr.rdbuf(capturedCerr.rdbuf());

    VerificationReport inspectedReport{};
    GuardedLoadContext guardCtx{};
    guardCtx.opts = &opts;
    guardCtx.iwiLookup = &iwiLookup;
    guardCtx.ffPath = opts.ffPath;
    guardCtx.initialZoneName = report.zoneName;
    guardCtx.initialGame = report.game;
    guardCtx.outReport = &inspectedReport;

    unsigned long sehCode = 0;
    const int sehOk = af_run_with_seh_guard(&RunGuardedLoadAndInspect, &guardCtx, &sehCode);

    std::cerr.rdbuf(oldCerrBuf);

    if (!sehOk)
    {
        char hexBuf[32];
        std::snprintf(hexBuf, sizeof(hexBuf), "0x%08lX", sehCode);
        std::string details = std::string("Win32 SEH exception ") + hexBuf
            + " caught while loading or inspecting zone";
        std::string errLog = capturedCerr.str();
        while (!errLog.empty() && (errLog.back() == '\n' || errLog.back() == '\r'))
            errLog.pop_back();
        if (!errLog.empty())
            details += " (" + errLog + ")";

        report.ok = false;
        for (auto& e : iwdInitErrors)
            report.errors.push_back(std::move(e));
        report.errors.push_back({"ZONE_LOAD_SEH_CRASH", "zone", report.zoneName, details});
        EmitJsonReport(std::cout, report);
        return 1;
    }

    if (!guardCtx.zoneLoaded)
    {
        std::string details = guardCtx.loadErr.empty() ? "ZoneLoading::LoadZone returned null" : guardCtx.loadErr;
        std::string errLog = capturedCerr.str();
        while (!errLog.empty() && (errLog.back() == '\n' || errLog.back() == '\r'))
            errLog.pop_back();
        if (!errLog.empty())
            details += " (" + errLog + ")";

        report.ok = false;
        for (auto& e : iwdInitErrors)
            report.errors.push_back(std::move(e));
        report.errors.push_back({"ZONE_LOAD_FAILED", "zone", report.zoneName, details});
        EmitJsonReport(std::cout, report);
        return 1;
    }

    report = std::move(inspectedReport);
    if (!iwdInitErrors.empty())
    {
        report.errors.insert(report.errors.begin(),
                             std::make_move_iterator(iwdInitErrors.begin()),
                             std::make_move_iterator(iwdInitErrors.end()));
    }

    report.ok = report.errors.empty();
    EmitJsonReport(std::cout, report);
    return report.ok ? 0 : 1;
}
