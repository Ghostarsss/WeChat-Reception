#pragma once
// Runtime signature scan fallback for unknown Weixin.dll builds.
//
// Exact fingerprint profiles always win. Only when no profile matches may
// this scanner run, and it is all-or-nothing: every one of the 98 legacy
// targets must resolve from a signature that hits exactly once in .text
// (data targets via a uniquely-signed RIP-relative referencing site).
// Any miss or ambiguity rejects the build; no address is ever guessed and
// no stale profile RVA is reused. Structure offsets are NOT proven by a
// scan: a scanned build reuses the profile 15/16 layout, settings stay
// disabled, and the result must be treated as unvalidated until a real
// exact profile is added. See docs/signature-scan.md.
#include <algorithm>
#include <cstdint>
#include <cstring>
#include <functional>
#include "signature_table.h"

struct CoreScanSection {
    uint32_t va;
    uint32_t size;
    const unsigned char* bytes;
    bool executable;
};

static constexpr size_t core_signature_count =
    sizeof(core_signatures) / sizeof(core_signatures[0]);

// Count direct E8 call sites targeting rva; used to confirm the one
// low-information signature (a 5-byte getter template) whose masked byte
// count is too small to trust on uniqueness alone.
static uint32_t core_scan_call_votes(const CoreScanSection& text, uint32_t rva) {
    uint32_t votes = 0;
    if (text.size < 5) return 0;
    for (uint32_t i = 0; i + 5 <= text.size; ++i) {
        if (text.bytes[i] != 0xe8) continue;
        int32_t disp;
        std::memcpy(&disp, text.bytes + i + 1, 4);
        if (static_cast<int64_t>(text.va) + i + 5 + disp == rva) ++votes;
    }
    return votes;
}

// Resolve every signature against the supplied sections. On success
// out_rvas[i] is the RVA for core_signatures[i].legacy. Read-only.
static int core_scan_failed_index = -1;
static bool core_scan_signatures(const CoreScanSection* sections, size_t count,
                                 uint32_t* out_rvas) {
    const CoreScanSection* text = nullptr;
    for (size_t i = 0; i < count; ++i) {
        if (sections[i].executable && sections[i].bytes &&
            (!text || sections[i].size > text->size)) text = &sections[i];
    }
    if (!text || text->size < 4096) return false;
    for (size_t s = 0; s < core_signature_count; ++s) {
        const CoreSignature& sig = core_signatures[s];
        // Anchor on the longest run of must-match bytes.
        size_t anchor_at = 0, anchor_len = 0, run_at = 0, run_len = 0;
        uint32_t masked = 0;
        for (size_t i = 0; i < sig.length; ++i) {
            if (sig.mask[i]) {
                ++masked;
                if (!run_len) run_at = i;
                if (++run_len > anchor_len) { anchor_len = run_len; anchor_at = run_at; }
            } else run_len = 0;
        }
        if (anchor_len < 8 || masked < 20) return false;
        const unsigned char* begin = text->bytes;
        const unsigned char* end = begin + text->size;
        const unsigned char* found = nullptr;
        const unsigned char* cursor = begin;
        while (cursor + anchor_len <= end) {
            const unsigned char* hit = std::search(
                cursor, end,
                std::boyer_moore_horspool_searcher<const unsigned char*>(
                    sig.bytes + anchor_at, sig.bytes + anchor_at + anchor_len));
            if (hit == end) break;
            const unsigned char* start = hit - anchor_at;
            bool ok = start >= begin && start + sig.length <= end;
            for (size_t i = 0; ok && i < sig.length; ++i)
                ok = !sig.mask[i] || start[i] == sig.bytes[i];
            if (ok) {
                if (found) { core_scan_failed_index = (int)s; return false; } // ambiguous
                found = start;
            }
            cursor = hit + 1;
        }
        if (!found) { core_scan_failed_index = (int)s; return false; }
        const uint32_t match_rva =
            text->va + static_cast<uint32_t>(found - begin);
        uint32_t rva;
        if (sig.kind == 0) {
            rva = match_rva + sig.pre;
            if (rva < text->va || rva >= text->va + text->size) return false;
            // Low-information signatures need call-site voting on top of
            // uniqueness (the verified builds have 118 call sites).
            if (masked < 32 && core_scan_call_votes(*text, rva) < 8) return false;
        } else {
            const uint32_t site = match_rva + sig.pre;
            const unsigned char* at = found + sig.pre;
            if ((at[0] & 0xc7) != 0x05) return false; // RIP-relative ModRM
            int32_t disp;
            std::memcpy(&disp, at + 1, 4);
            const int64_t target = static_cast<int64_t>(site) + 5 + disp;
            if (target <= 0 || target > 0xffffffffll) return false;
            rva = static_cast<uint32_t>(target);
            bool in_data = false;
            for (size_t i = 0; i < count; ++i) {
                if (!sections[i].executable && rva >= sections[i].va &&
                    rva < sections[i].va + sections[i].size) in_data = true;
            }
            if (!in_data) return false;
        }
        out_rvas[s] = rva;
    }
    // Distinct targets in both verified builds; a collision means a
    // signature matched a same-template sibling.
    for (size_t i = 0; i < core_signature_count; ++i)
        for (size_t j = i + 1; j < core_signature_count; ++j)
            if (out_rvas[i] == out_rvas[j]) return false;
    return true;
}
