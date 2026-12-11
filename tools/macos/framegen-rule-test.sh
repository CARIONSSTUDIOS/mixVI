#!/bin/sh
# Tests frame generation's whole-frame confidence rule.
#
# The rule lives inside metal-bridge.sh's embedded Objective-C, so the Rust test suite cannot
# reach it and the bridge build only proves it compiles. This extracts the function exactly as
# the bridge ships it - no mirror to drift - and links it against the cases that decide whether a
# generated frame is shown at all.
#
#   tools/macos/framegen-rule-test.sh
set -e
bridge="$(cd "$(dirname "$0")" && pwd)/metal-bridge.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

{
    echo '#include <stdio.h>'
    echo '#include <stdint.h>'
    echo 'typedef uint64_t u64;'
    sed -n '/^#define FG_BAD_SHARE_PCT/,/^}$/p' "$bridge"
    sed -n '/^#define FG_MAX_PAIR_DT/,/^}$/p' "$bridge"
    cat <<'CASES'

static int failures;
static void expect(int want, u64 sad_bad, u64 edge, u64 total, const char *what)
{
    int got = fg_frame_is_repeat(sad_bad, edge, total);
    if (got != want) {
        printf("FAIL %s: %llu bad, %llu edge of %llu -> repeat %d, wanted %d\n",
               what, (unsigned long long)sad_bad, (unsigned long long)edge,
               (unsigned long long)total, got, want);
        failures++;
    } else {
        printf("ok   %s\n", what);
    }
}

int main(void)
{
    expect(1, 0, 0, 0, "nothing measured repeats rather than inventing a frame");
    expect(0, 0, 0, 1000, "a matched field is interpolated");
    expect(0, 349, 499, 1000, "just under both shares is interpolated");
    expect(1, 350, 0, 1000, "35% unmatched repeats");
    expect(1, 0, 500, 1000, "half the blocks on the search edge repeats");
    expect(1, 900, 900, 1000, "a camera turn repeats");
    expect(0, 1, 1, 4, "a tiny grid with one bad block stays under the share");
    expect(1, 4, 0, 4, "a tiny grid where every block is bad repeats");
    if (!fg_pair_timing_valid(0.050, 0.055) ||
        fg_pair_timing_valid(0.105, 0.055) ||
        fg_pair_timing_valid(0.050, 0.105) ||
        fg_pair_timing_valid(0.250, 0.055) ||
        fg_pair_timing_valid(0.000, 0.055)) {
        printf("FAIL frame-pair timing must reject slow cadence and gaps\n");
        failures++;
    }
    if (failures) {
        printf("%d case(s) failed\n", failures);
        return 1;
    }
    printf("the frame generation confidence rule holds\n");
    return 0;
}
CASES
} > "$tmp/rule.c"

clang -Wall -Werror -o "$tmp/rule" "$tmp/rule.c"
"$tmp/rule"

[ "${1:-}" = --metal ] || exit 0
{
    printf '%s\n' '#import <Foundation/Foundation.h>' '#import <Metal/Metal.h>' 'typedef uint64_t u64;'
    sed -n '/^#define FG_BAD_SHARE_PCT/,/^static id<MTLComputePipelineState> fg_luma_pipe;/{
        /^static id<MTLComputePipelineState> fg_luma_pipe;/d
        p
    }' "$bridge"
    cat <<'CASES'

static int check(id<MTLDevice> device, id<MTLCommandQueue> queue, id<MTLRenderPipelineState> pipeline,
                 const char *name, uint32_t bad, uint32_t edge, uint16_t residual, float mask, uint8_t expected)
{
    MTLTextureDescriptor *desc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm
                                                                                   width:1 height:1 mipmapped:NO];
    desc.storageMode = MTLStorageModeShared;
    desc.usage = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget;
    id<MTLTexture> prev = [device newTextureWithDescriptor:desc];
    id<MTLTexture> curr = [device newTextureWithDescriptor:desc];
    id<MTLTexture> output = [device newTextureWithDescriptor:desc];
    desc.pixelFormat = MTLPixelFormatRGBA16Float;
    desc.usage = MTLTextureUsageShaderRead;
    id<MTLTexture> flow = [device newTextureWithDescriptor:desc];
    if (!prev || !curr || !output || !flow) return 1;
    MTLRegion pixel = MTLRegionMake2D(0, 0, 1, 1);
    const uint8_t prev_pixel[] = {0, 0, 125, 255}, curr_pixel[] = {0, 0, 153, 255};
    const uint16_t flow_pixel[] = {0, 0, residual, 0};
    [prev replaceRegion:pixel mipmapLevel:0 withBytes:prev_pixel bytesPerRow:sizeof(prev_pixel)];
    [curr replaceRegion:pixel mipmapLevel:0 withBytes:curr_pixel bytesPerRow:sizeof(curr_pixel)];
    [flow replaceRegion:pixel mipmapLevel:0 withBytes:flow_pixel bytesPerRow:sizeof(flow_pixel)];
    const uint32_t counts[] = {100, bad, edge};
    id<MTLBuffer> stats = [device newBufferWithBytes:counts length:sizeof(counts) options:MTLResourceStorageModeShared];
    if (!stats) return 1;
    MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
    pass.colorAttachments[0].texture = output;
    pass.colorAttachments[0].loadAction = MTLLoadActionDontCare;
    pass.colorAttachments[0].storeAction = MTLStoreActionStore;
    id<MTLCommandBuffer> cb = [queue commandBuffer];
    id<MTLRenderCommandEncoder> enc = [cb renderCommandEncoderWithDescriptor:pass];
    [enc setRenderPipelineState:pipeline];
    [enc setVertexBuffer:stats offset:0 atIndex:0];
    [enc setFragmentTexture:prev atIndex:0];
    [enc setFragmentTexture:curr atIndex:1];
    [enc setFragmentTexture:flow atIndex:2];
    const float cover[] = {1, 1}, tune[] = {mask, 0, 0.22f, 0.55f};
    [enc setFragmentBytes:cover length:sizeof(cover) atIndex:0];
    [enc setFragmentBytes:tune length:sizeof(tune) atIndex:1];
    [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    [enc endEncoding];
    [cb commit];
    [cb waitUntilCompleted];
    if (cb.status != MTLCommandBufferStatusCompleted) {
        fprintf(stderr, "%s: %s\n", name, cb.error.localizedDescription.UTF8String ?: "no GPU result");
        return 1;
    }
    uint8_t result[4];
    [output getBytes:result bytesPerRow:sizeof(result) fromRegion:pixel mipmapLevel:0];
    printf("%s: %s (red=%u, expected %u)\n", result[2] == expected ? "ok" : "fail", name, result[2], expected);
    return result[2] != expected;
}

int main(void)
{
    @autoreleasepool {
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        id<MTLCommandQueue> queue = [device newCommandQueue];
        NSError *error = nil;
        id<MTLLibrary> library = [device newLibraryWithSource:FRAMEGEN_SOURCE options:nil error:&error];
        MTLRenderPipelineDescriptor *desc = [MTLRenderPipelineDescriptor new];
        desc.vertexFunction = [library newFunctionWithName:@"fg_vertex"];
        desc.fragmentFunction = [library newFunctionWithName:@"fg_interp_fragment"];
        desc.colorAttachments[0].pixelFormat = MTLPixelFormatBGRA8Unorm;
        id<MTLRenderPipelineState> pipeline = library ? [device newRenderPipelineStateWithDescriptor:desc error:&error] : nil;
        if (!queue || !pipeline) {
            fprintf(stderr, "%s\n", error.localizedDescription.UTF8String ?: "Metal unavailable");
            return 1;
        }
        int failures = 0;
        failures += check(device, queue, pipeline, "clean motion keeps interpolation", 0, 0, 0, 1, 139);
        failures += check(device, queue, pipeline, "first frame of a cut uses the current image", 35, 0, 0, 1, 153);
        failures += check(device, queue, pipeline, "first frame of a fast pan uses the current image", 0, 50, 0, 1, 153);
        failures += check(device, queue, pipeline, "an unmatched block uses the current image", 0, 0, 0x3c00, 1, 153);
        failures += check(device, queue, pipeline, "matched motion resumes after a rejected pair", 0, 0, 0, 1, 139);
        failures += check(device, queue, pipeline, "mask off preserves the comparison path", 52, 0, 0, 0, 139);
        return failures != 0;
    }
}
CASES
} > "$tmp/metal.m"
clang -arch x86_64 -fobjc-arc -Wall -Werror -Wno-unused-function -framework Foundation -framework Metal \
    -o "$tmp/metal" "$tmp/metal.m"
"$tmp/metal"
