#pragma once

#include <Windows.h>

#include <cstddef>
#include <cstdint>
#include <cstring>
#include <iterator>
#include <map>
#include <optional>

// Readability checks for untrusted pointers met during layout discovery.
// Region answers from VirtualQuery are cached; discovery runs once and briefly,
// so a region committed meanwhile at worst costs one missed candidate.
class sz_jvm_MemoryMap {
public:
    [[nodiscard]] bool readable(std::uintptr_t address, std::size_t size) {
        if (address < 0x10000 || address >= (1ULL << 47) || size > (1ULL << 47) - address) {
            return false;
        }
        const auto end = address + size;
        while (address < end) {
            const auto region = lookup(address);
            if (!region || !region->readable) {
                return false;
            }
            address = region->end;
        }
        return true;
    }

    template <typename T>
    [[nodiscard]] std::optional<T> load(std::uintptr_t address) {
        if (!readable(address, sizeof(T))) {
            return std::nullopt;
        }
        T value{};
        std::memcpy(&value, reinterpret_cast<const void*>(address), sizeof(T));
        return value;
    }

    [[nodiscard]] const void* view(std::uintptr_t address, std::size_t size) {
        return readable(address, size) ? reinterpret_cast<const void*>(address) : nullptr;
    }

private:
    struct Region {
        std::uintptr_t end;
        bool readable;
    };

    const Region* lookup(std::uintptr_t address) {
        auto next = regions_.upper_bound(address);
        if (next != regions_.begin()) {
            const auto& [base, region] = *std::prev(next);
            if (address >= base && address < region.end) {
                return &region;
            }
        }
        MEMORY_BASIC_INFORMATION info{};
        if (!VirtualQuery(reinterpret_cast<const void*>(address), &info, sizeof(info))) {
            return nullptr;
        }
        const auto base = reinterpret_cast<std::uintptr_t>(info.BaseAddress);
        const auto protection = info.Protect & 0xff;
        const bool readable = info.State == MEM_COMMIT
                              && !(info.Protect & (PAGE_GUARD | PAGE_NOACCESS))
                              && (protection == PAGE_READONLY || protection == PAGE_READWRITE
                                  || protection == PAGE_WRITECOPY || protection == PAGE_EXECUTE_READ
                                  || protection == PAGE_EXECUTE_READWRITE
                                  || protection == PAGE_EXECUTE_WRITECOPY);
        const auto [inserted, ok] =
                regions_.insert_or_assign(base, Region{base + info.RegionSize, readable});
        (void)ok;
        return &inserted->second;
    }

    std::map<std::uintptr_t, Region> regions_;
};
