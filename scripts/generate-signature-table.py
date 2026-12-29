#!/usr/bin/env python3
"""Generate native/message-bridge/signature_table.h from two known DLLs.

Offline tool only. For every legacy target in the profile 15/16 maps of
core_version.h it derives a masked byte signature from the intersection of
the two builds and verifies the signature hits exactly once, at the known
RVA, in BOTH DLLs:

- .text targets: signature over the function entry (with a short preceding
  context window when the entry alone is a repeated template).
- .rdata/.data targets: signature over a RIP-relative referencing site;
  at runtime the displacement at that site yields the data RVA.

Usage:
  generate-signature-table.py <weixin-4.2.1.11.dll> <weixin-4.2.1.57.dll>

Exits non-zero and writes nothing if any target is not uniquely located in
both builds. Never hand-edit the generated header.
"""
import re
import struct
import subprocess
import sys
import tempfile
import os

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))


def profile_map(src, n):
    m = re.search(r"if \(profile == %d\) \{ switch \(legacy\) \{(.*?)\}\}" % n, src, re.S)
    return {int(a, 16): int(b, 16)
            for a, b in re.findall(r"case (0x[0-9a-f]+): return (0x[0-9a-f]+);", m.group(1))}


class PE:
    def __init__(self, path):
        self.path = path
        self.data = open(path, "rb").read()
        e = struct.unpack_from("<I", self.data, 0x3c)[0]
        nsec = struct.unpack_from("<H", self.data, e + 6)[0]
        opt = struct.unpack_from("<H", self.data, e + 20)[0]
        self.secs = []
        for i in range(nsec):
            o = e + 24 + opt + i * 40
            name = self.data[o:o + 8].rstrip(b"\0").decode()
            vs, va, rs, rp = struct.unpack_from("<IIII", self.data, o + 8)
            self.secs.append((name, va, vs, rp, rs))

    def sec(self, rva):
        for name, va, vs, rp, rs in self.secs:
            if va <= rva < va + max(vs, rs):
                return name, va, vs, rp, rs
        return None

    def read(self, rva, n):
        s = self.sec(rva)
        if not s:
            return b""
        name, va, vs, rp, rs = s
        if rva - va + n > rs:
            return b""
        off = rp + (rva - va)
        return self.data[off:off + n]

    def text(self):
        for name, va, vs, rp, rs in self.secs:
            if name == ".text":
                return va, self.data[rp:rp + rs]
        raise SystemExit("no .text section")


def hits(pe, sig, mask):
    va, text = pe.text()
    best = (0, 0)
    i = 0
    while i < len(mask):
        if mask[i]:
            j = i
            while j < len(mask) and mask[j]:
                j += 1
            if j - i > best[1] - best[0]:
                best = (i, j)
            i = j
        else:
            i += 1
    s0, e0 = best
    anchor = sig[s0:e0]
    out, pos = [], 0
    while True:
        k = text.find(anchor, pos)
        if k < 0:
            break
        start = k - s0
        if 0 <= start and start + len(sig) <= len(text) and all(
                not mask[i] or text[start + i] == sig[i] for i in range(len(sig))):
            out.append(va + start)
        pos = k + 1
    return out


XREF_C = r"""
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
int main(int argc,char**argv){
 FILE*f=fopen(argv[1],"rb"); long va=strtol(argv[2],0,0),off=strtol(argv[3],0,0),len=strtol(argv[4],0,0);
 unsigned char*t=malloc(len); fseek(f,off,SEEK_SET); if(fread(t,1,len,f)!=(size_t)len)return 1;
 for(int a=5;a<argc;a++){ long target=strtol(argv[a],0,0); printf("%lx:",target);
  for(long i=0;i+5<=len;i++){ if((t[i]&0xc7)!=0x05)continue; int32_t d; memcpy(&d,t+i+1,4);
   if(va+i+5+d==target) printf(" %lx",va+i); }
  printf("\n"); }
 return 0;}
"""


def xrefs(pe, targets):
    name, va, vs, rp, rs = [s for s in pe.secs if s[0] == ".text"][0]
    with tempfile.TemporaryDirectory() as td:
        src = os.path.join(td, "xref.c")
        exe = os.path.join(td, "xref")
        open(src, "w").write(XREF_C)
        subprocess.check_call(["cc", "-O2", "-o", exe, src])
        out = subprocess.check_output(
            [exe, pe.path, hex(va), str(rp), str(rs)] + [hex(t) for t in targets],
            text=True)
    return {int(l.split(":")[0], 16): [int(x, 16) for x in l.split(":")[1].split()]
            for l in out.strip().splitlines()}


def signature(a, b, site_a, site_b, pre, width, wildcard=()):
    ba, bb = a.read(site_a - pre, pre + width), b.read(site_b - pre, pre + width)
    if len(ba) < pre + width or len(bb) < pre + width:
        return None
    mask = [x == y for x, y in zip(ba, bb)]
    # Displacement bytes are layout-dependent: both known builds may share
    # the top byte by coincidence, but an unknown build need not. Force
    # them wildcard or the scan rejects builds it should adapt to.
    for i in wildcard:
        if 0 <= i < len(mask):
            mask[i] = False
    if sum(mask) < 20:
        return None
    if hits(a, ba, mask) != [site_a - pre] or hits(b, bb, mask) != [site_b - pre]:
        return None
    return ba, mask


def main():
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    src = open(os.path.join(ROOT, "native/message-bridge/core_version.h")).read()
    p15, p16 = profile_map(src, 15), profile_map(src, 16)
    assert set(p15) == set(p16) and len(p15) == 98
    a, b = PE(sys.argv[1]), PE(sys.argv[2])
    data = [l for l in p15 if a.sec(p15[l])[0] != ".text"]
    xa = xrefs(a, [p15[l] for l in data])
    xb = xrefs(b, [p16[l] for l in data])
    entries, failures = [], []
    for legacy in p15:
        kind = 0 if a.sec(p15[legacy])[0] == ".text" else 1
        found = None
        if kind == 0:
            for pre, width in [(0, 48), (0, 64), (0, 96), (32, 64), (0, 128), (32, 96), (64, 96)]:
                s = signature(a, b, p15[legacy], p16[legacy], pre, width)
                if s:
                    found = (pre, width, s)
                    break
        else:
            for pre, width in [(32, 64), (16, 64), (32, 96), (64, 96), (32, 128)]:
                for x in xa[p15[legacy]]:
                    for y in xb[p16[legacy]]:
                        # disp32 sits at pre+1..pre+4 relative to the
                        # signature start (ModRM at pre).
                        s = signature(a, b, x, y, pre, width,
                                      wildcard=range(pre + 1, pre + 5))
                        if s:
                            found = (pre, width, s)
                            break
                    if found:
                        break
                if found:
                    break
        if not found:
            failures.append(legacy)
            continue
        pre, width, (sig, mask) = found
        entries.append((legacy, kind, pre, sig, mask))
        print("ok %#x kind=%d pre=%d len=%d masked=%d" %
              (legacy, kind, pre, len(sig), sum(mask)))
    if failures:
        raise SystemExit("not uniquely located in both builds: " +
                         ", ".join(hex(f) for f in failures))
    lines = [
        "#pragma once",
        "// GENERATED by scripts/generate-signature-table.py from the exact",
        "// 4.2.1.11 / 4.2.1.57 Weixin.dll builds. Do not hand-edit.",
        "// kind 0: signature covers the .text entry itself (match+pre).",
        "// kind 1: signature covers a RIP-relative referencing site;",
        "//         the data RVA is match+pre+5+disp32 at match+pre+1.",
        "struct CoreSignature {",
        "    uint32_t legacy;",
        "    uint8_t kind;",
        "    uint8_t pre;",
        "    uint16_t length;",
        "    const unsigned char* bytes;",
        "    const unsigned char* mask; // 1 = byte must match, 0 = wildcard",
        "};",
    ]
    for i, (legacy, kind, pre, sig, mask) in enumerate(entries):
        lines.append("static const unsigned char core_sig_bytes_%d[] = {%s};" %
                     (i, ",".join(str(c) for c in sig)))
        lines.append("static const unsigned char core_sig_mask_%d[] = {%s};" %
                     (i, ",".join("1" if m else "0" for m in mask)))
    lines.append("static const CoreSignature core_signatures[] = {")
    for i, (legacy, kind, pre, sig, mask) in enumerate(entries):
        lines.append("    {%#x, %d, %d, %d, core_sig_bytes_%d, core_sig_mask_%d}," %
                     (legacy, kind, pre, len(sig), i, i))
    lines.append("};")
    out = os.path.join(ROOT, "native/message-bridge/signature_table.h")
    open(out, "w").write("\n".join(lines) + "\n")
    print("wrote %s (%d entries)" % (out, len(entries)))


if __name__ == "__main__":
    main()
