#!/bin/sh
# Prints a DXIL container as text with the libdxcompiler.dylib that D3DMetal
# ships, for reading what the recompiler emitted for a costly or wrongly
# rendered shader (`VICTORY_SHADER_EXTRACT`, docs/reproduce-mixvi.md):
#   tools/macos/dxil-disasm.sh INPUT.dxil > OUTPUT.ll
# The tool is built once into target/dxil-disasm. The library is x86_64 only,
# so the tool builds for x86_64 and runs under Rosetta. Keep the shaders and
# their text outside the repository: they are the title's own data.
set -e
cd "$(dirname "$0")/../.."
in="${1:?usage: $0 INPUT.dxil}"
wine="${WINE:-target/wine-cx/bin/wine}"
lib="${DXC_LIB:-$(dirname "$wine")/../lib/external/D3DMetal.framework/Versions/A/Resources/libdxcompiler.dylib}"
[ -f "$lib" ] || { echo "dxil-disasm: no libdxcompiler.dylib at $lib (set DXC_LIB)" >&2; exit 1; }
tool=target/dxil-disasm
if [ ! -x "$tool" ] || [ "$0" -nt "$tool" ]; then
    mkdir -p target
    /usr/bin/clang++ -arch x86_64 -std=c++17 -O2 -x c++ -o "$tool" - <<'CPP'
// `dxil-disasm LIB INPUT`: IDxcCompiler3::Disassemble over D3DMetal's DXC.
// Declarations follow DXC's public dxcapi.h, without the virtual destructor
// D3DMetal's build leaves out of IUnknown (as in tools/macos/dxc-d3dmetal.sh).
#include <dlfcn.h>
#include <cstdint>
#include <cstdio>
#include <vector>

typedef int32_t HRESULT;
typedef uint32_t ULONG;
struct GUID { uint32_t a; uint16_t b, c; uint8_t d[8]; };
struct IUnknown {
    virtual HRESULT QueryInterface(const GUID &iid, void **out) = 0;
    virtual ULONG AddRef() = 0;
    virtual ULONG Release() = 0;
};
struct IDxcBlob : IUnknown {
    virtual void *GetBufferPointer() = 0;
    virtual size_t GetBufferSize() = 0;
};
struct IDxcIncludeHandler;
struct DxcBuffer { const void *Ptr; size_t Size; uint32_t Encoding; };
struct IDxcOperationResult : IUnknown {
    virtual HRESULT GetStatus(HRESULT *status) = 0;
    virtual HRESULT GetResult(IDxcBlob **result) = 0;
    virtual HRESULT GetErrorBuffer(IDxcBlob **errors) = 0;
};
struct IDxcCompiler3 : IUnknown {
    virtual HRESULT Compile(const DxcBuffer *, const wchar_t **, uint32_t, IDxcIncludeHandler *, const GUID &, void **) = 0;
    virtual HRESULT Disassemble(const DxcBuffer *object, const GUID &iid, void **result) = 0;
};
static const GUID CLSID_DxcCompiler = {0x73e22d93, 0xe6ce, 0x47f3, {0xb5, 0xbf, 0xf0, 0x66, 0x4f, 0x39, 0xc1, 0xb0}};
static const GUID IID_IDxcCompiler3 = {0x228b4687, 0x5a6a, 0x4730, {0x90, 0x0c, 0x97, 0x02, 0xb2, 0x20, 0x3f, 0x54}};
static const GUID IID_IDxcOperationResult = {0xcedb484a, 0xd4e9, 0x445a, {0xb9, 0x91, 0xca, 0x21, 0xca, 0x15, 0x7d, 0xc2}};
typedef HRESULT (*CreateInstance)(const GUID &, const GUID &, void **);

int main(int argc, char **argv) {
    if (argc != 3) { fprintf(stderr, "usage: dxil-disasm LIB INPUT\n"); return 2; }
    void *dl = dlopen(argv[1], RTLD_NOW);
    if (!dl) { fprintf(stderr, "dlopen: %s\n", dlerror()); return 1; }
    auto create = reinterpret_cast<CreateInstance>(dlsym(dl, "DxcCreateInstance"));
    if (!create) { fprintf(stderr, "no DxcCreateInstance\n"); return 1; }
    FILE *f = fopen(argv[2], "rb");
    if (!f) { perror(argv[2]); return 1; }
    std::vector<char> data;
    char buf[65536];
    for (size_t n; (n = fread(buf, 1, sizeof buf, f)) > 0;) data.insert(data.end(), buf, buf + n);
    fclose(f);
    IDxcCompiler3 *compiler = nullptr;
    if (create(CLSID_DxcCompiler, IID_IDxcCompiler3, reinterpret_cast<void **>(&compiler)) < 0 || !compiler) {
        fprintf(stderr, "DxcCreateInstance failed\n");
        return 1;
    }
    DxcBuffer object = {data.data(), data.size(), 0};
    IDxcOperationResult *result = nullptr;
    HRESULT hr = compiler->Disassemble(&object, IID_IDxcOperationResult, reinterpret_cast<void **>(&result));
    HRESULT status = hr;
    if (result) result->GetStatus(&status);
    IDxcBlob *text = nullptr;
    if (hr < 0 || status < 0 || !result || result->GetResult(&text) < 0 || !text) {
        fprintf(stderr, "%s: disassembly failed: 0x%08x\n", argv[2], static_cast<unsigned>(status));
        return 1;
    }
    fwrite(text->GetBufferPointer(), 1, text->GetBufferSize(), stdout);
    return 0;
}
CPP
fi
exec arch -x86_64 "$tool" "$lib" "$in"
