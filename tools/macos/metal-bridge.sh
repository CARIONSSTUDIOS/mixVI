#!/bin/sh
# Builds the bridge to Metal for VICTORY_GPU=metal (crates/victory-gpu/src/metal):
#   tools/macos/metal-bridge.sh OUTPUT_DIR WINDOWS_CC
# It writes OUTPUT_DIR/x86_64-unix/victory_metal.so, an x86_64 macOS library
# that calls Metal, and OUTPUT_DIR/x86_64-windows/victory_metal.dll, a PE stub
# marked as a Wine builtin DLL. Wine loads the stub with the library as its
# unix side when OUTPUT_DIR is on WINEDLLPATH. VIctory loads the stub by its
# full path (VICTORY_METAL_DLL) or from beside victory.exe; Wine then loads
# the WINEDLLPATH copy and binds the library to it.
#
# WINDOWS_CC is the llvm-mingw clang for x86_64-w64-mingw32. The sources are
# kept here because the repository's asset policy allows shell scripts but
# not C or Objective-C files. The library is x86_64 because victory.exe runs
# under Rosetta: one process, one architecture. macOS 15 is the floor: the
# backend keeps all its memory resident through one MTLResidencySet.
set -e
out="$1"
cc="$2"
[ -n "$out" ] && [ -n "$cc" ] || { echo "usage: $0 OUTPUT_DIR WINDOWS_CC" >&2; exit 2; }
mkdir -p "$out/x86_64-unix" "$out/x86_64-windows"
so="$out/x86_64-unix/victory_metal.so"
dll="$out/x86_64-windows/victory_metal.dll"

/usr/bin/clang -arch x86_64 -mmacosx-version-min=15.0 -O2 -g -fobjc-arc -fvisibility=hidden \
    -Wall -Wno-unused-function -dynamiclib -install_name @rpath/victory_metal.so -o "$so" \
    -x objective-c - -lz -framework Metal -weak_framework MetalFX -framework QuartzCore -framework Foundation <<'OBJC'
// The unix side of VIctory's Metal backend. Wine calls these entries from
// victory.exe through ntdll's __wine_unix_call with one argument pointer, on
// the calling thread's unix stack (1 MiB). Every argument struct holds only
// 64-bit words and byte arrays, so Win64 and SysV lay it out alike; the Rust
// side (crates/victory-gpu/src/metal/bridge.rs) declares the same structs.
//
// Objects are handed to the PE side as handles: a retained pointer as a
// 64-bit word, released by the release entry. Both halves share one address
// space, so the PE side's memory (command streams, argument bytes, uploads)
// is read here in place.
#import <Metal/Metal.h>
#import <MetalFX/MetalFX.h>
#import <QuartzCore/QuartzCore.h>
#import <QuartzCore/CAMetalLayer.h>
#include <CommonCrypto/CommonDigest.h>
#include <dlfcn.h>
#include <mach/mach.h>
#include <mach/mach_time.h>
#include <mach/mach_vm.h>
#include <os/lock.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <sys/sysctl.h>
#include <unistd.h>
#include <zlib.h>

typedef uint32_t NTSTATUS;
typedef uint64_t u64;

// Raised whenever an entry, an argument struct or a stream command changes.
#define ABI 20

static id<MTLDevice> device;
static id<MTLCommandQueue> queue;
static id<MTLSharedEvent> event;
// Every resource is untracked, so Metal orders nothing by itself: by default
// every encoder waits for `fence` when it starts and updates it when it ends.
// With `VICTORY_METAL_CONCURRENT=1`, intra-CB encoders in the same barrier
// epoch overlap concurrently using ping-pong banks of `CONC_FENCE_N` fences,
// synchronizing only on `K_BARRIER`, overlapping resource/subresource writes,
// internal scratch handoffs, and CB boundaries (`fence`).
static id<MTLFence> fence;
#define CONC_FENCE_N 8
static id<MTLFence> conc_fences[2][CONC_FENCE_N];
static id<MTLResidencySet> residency;
static os_unfair_lock residency_lock = OS_UNFAIR_LOCK_INIT;
static int residency_dirty;
static int small_heaps;
static int heap_stats;
// Metal IR (converted MTLLibrary + reflection) and MTLBinaryArchive disk cache.
static NSString *ir_cache_dir;
static NSString *archive_path;
static NSMutableDictionary<NSString *, NSArray *> *ir_cache;
static os_unfair_lock ir_cache_lock = OS_UNFAIR_LOCK_INIT;
static id<MTLBinaryArchive> binary_archive;
static pthread_rwlock_t archive_lock = PTHREAD_RWLOCK_INITIALIZER;
static dispatch_queue_t archive_save_queue;
static _Atomic u64 archive_dirty_count, archive_save_scheduled;
static int gpu_family;
static id<MTLBuffer> ambient_cells, ambient_points;

static void init_cache(void)
{
    for (gpu_family = 1010; gpu_family > 1001 && ![device supportsFamily:(MTLGPUFamily)gpu_family]; gpu_family--) {}
    ir_cache = [NSMutableDictionary new];
    if (getenv("VICTORY_METAL_NO_CACHE")) return;
    const char *raw = getenv("VICTORY_METAL_CACHE");
    if (!raw || !raw[0]) raw = getenv("VICTORY_CACHE_DIR");
    if (!raw || !raw[0]) return;
    // Convert Wine Z:\... paths to POSIX /...
    char buf[1024];
    size_t i = 0, o = 0;
    if ((raw[0] == 'Z' || raw[0] == 'z') && raw[1] == ':') i = 2;
    for (; raw[i] && o + 1 < sizeof(buf); i++) buf[o++] = raw[i] == '\\' ? '/' : raw[i];
    buf[o] = 0;
    if (buf[0] != '/') return;
    NSString *base = [NSString stringWithUTF8String:buf];
    NSString *tag = [NSString stringWithFormat:@"metal-cache-v1-f%d", gpu_family];
    NSString *root = [base stringByAppendingPathComponent:tag];
    ir_cache_dir = [root stringByAppendingPathComponent:@"ir"];
    archive_path = [root stringByAppendingPathComponent:@"pipelines.metallib"];
    NSError *err = nil;
    if (![[NSFileManager defaultManager] createDirectoryAtPath:ir_cache_dir withIntermediateDirectories:YES attributes:nil error:&err]) {
        ir_cache_dir = nil;
        archive_path = nil;
        return;
    }
    archive_save_queue = dispatch_queue_create("victory.metal.archive_save", DISPATCH_QUEUE_SERIAL);
    MTLBinaryArchiveDescriptor *bd = [MTLBinaryArchiveDescriptor new];
    if ([[NSFileManager defaultManager] fileExistsAtPath:archive_path]) {
        bd.url = [NSURL fileURLWithPath:archive_path];
        binary_archive = [device newBinaryArchiveWithDescriptor:bd error:&err];
        if (!binary_archive) {
            fprintf(stderr, "victory_metal: binary archive reload failed (%s), starting fresh\n",
                    err.localizedDescription.UTF8String ?: "?");
            bd.url = nil;
            binary_archive = [device newBinaryArchiveWithDescriptor:bd error:&err];
        }
    } else {
        binary_archive = [device newBinaryArchiveWithDescriptor:bd error:&err];
    }
}

static void save_archive_now(void)
{
    if (!binary_archive || !archive_path) return;
    u64 dirty = atomic_exchange(&archive_dirty_count, 0);
    if (!dirty) return;
    NSString *tmp = [NSString stringWithFormat:@"%@.tmp.%d", archive_path, (int)getpid()];
    NSURL *tmp_url = [NSURL fileURLWithPath:tmp];
    NSError *err = nil;
    pthread_rwlock_wrlock(&archive_lock);
    BOOL ok = [binary_archive serializeToURL:tmp_url error:&err];
    pthread_rwlock_unlock(&archive_lock);
    if (ok) {
        rename(tmp.UTF8String, archive_path.UTF8String);
    } else {
        unlink(tmp.UTF8String);
    }
}

static void mark_archive_dirty(void)
{
    u64 n = atomic_fetch_add(&archive_dirty_count, 1) + 1;
    if (!archive_save_queue) return;
    if (n >= 128 && atomic_exchange(&archive_save_scheduled, 1) == 0) {
        dispatch_async(archive_save_queue, ^{
            save_archive_now();
            atomic_store(&archive_save_scheduled, 0);
        });
    } else if (atomic_exchange(&archive_save_scheduled, 1) == 0) {
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 8LL * NSEC_PER_SEC), archive_save_queue, ^{
            save_archive_now();
            atomic_store(&archive_save_scheduled, 0);
        });
    }
}
// Serials are taken and committed under this lock, so they rise in the
// queue's order.
static pthread_mutex_t submit_lock = PTHREAD_MUTEX_INITIALIZER;
static u64 last_serial;
// PE memory: the last serial the GPU finished, and how many command buffers
// ended in an error.
static _Atomic u64 *completion_word;
static _Atomic u64 *error_word;
// Nanoseconds the GPU spent running command buffers, summed.
static _Atomic u64 *gpu_word;

static u64 now_ns(void)
{
    static mach_timebase_info_data_t base;
    if (!base.denom) mach_timebase_info(&base);
    return mach_absolute_time() * base.numer / base.denom;
}

// ============================================================================
// Opt-in per-pass Metal GPU profiler (`VICTORY_METAL_PROFILE`, off by default).
//   VICTORY_METAL_PROFILE=1 / pass     : stage-boundary GPU timestamps per encoder
//                                        (zero extra splits, faithful to real timing)
//   VICTORY_METAL_PROFILE=2 / dispatch : splits compute encoders on pipeline/pass
//                                        switches to isolate every compute shader
//   VICTORY_METAL_PROFILE_SECS=<float> : report interval in seconds (default 5.0)
// ============================================================================
enum {
    PROF_RENDER = 0,
    PROF_COMPUTE = 1,
    PROF_BLIT = 2,
    PROF_AMBIENT = 3,
    PROF_CLAMP = 4,
    PROF_CLEAR_UAV = 5,
    PROF_SYNC_DEPTH = 6,
    PROF_EXPAND_RECTS = 7,
    PROF_PRESENT = 8,
    PROF_KIND_COUNT = 9,
};

static const char *const PROF_KIND_NAME[PROF_KIND_COUNT] = {
    "render", "compute", "blit", "ambient", "clamp",
    "clear_uav", "sync_depth", "expand_rects", "present",
};

#define PROF_SB_POOL 32
// Apple Silicon caps MTLCounterSampleBuffer at 32,768 bytes (4,096 x 8-byte timestamps).
#define PROF_MAX_SAMPLES 4096
#define PROF_LABEL_CAP 32768
#define PROF_ENTRY_CAP 4096
#define PROF_FRAME_RING 256
#define PROF_FRAME_SAMPLES 512

static int prof_mode;                  // 0=off, 1=pass, 2=dispatch
static u64 prof_report_ns = 5000000000ull;
static id<MTLCounterSet> prof_ts_set;
static int prof_stage_sampling;
static MTLTimestamp prof_cal_cpu0, prof_cal_gpu0;
static double prof_ts_scale = 1.0;
static int prof_ts_calibrated;

// Pipeline handle -> short label ("cs:<hash>", "ms:<hash>+ps:<hash>", ...).
struct prof_label_slot { u64 handle; char label[48]; };
static struct prof_label_slot *prof_labels;
static uint32_t prof_label_used, prof_label_tomb;
static os_unfair_lock prof_label_lock = OS_UNFAIR_LOCK_INIT;

static u64 prof_fnv1a(const uint8_t *p, size_t len)
{
    u64 h = 0xcbf29ce484222325ull;
    for (size_t i = 0; i < len; i++) { h ^= p[i]; h *= 0x100000001b3ull; }
    return h;
}

static u64 prof_hash_u64(u64 x)
{
    x ^= x >> 33; x *= 0xff51afd7ed558ccdull;
    x ^= x >> 33; x *= 0xc4ceb9fe1a85ec53ull;
    return x ^ (x >> 33);
}

static void prof_label_rehash_locked(void)
{
    struct prof_label_slot *fresh = calloc(PROF_LABEL_CAP, sizeof(*fresh));
    if (!fresh) return;
    uint32_t live = 0;
    for (uint32_t i = 0; i < PROF_LABEL_CAP; i++) {
        u64 h = prof_labels[i].handle;
        if (h <= 1) continue;
        uint32_t idx = (uint32_t)(prof_hash_u64(h) & (PROF_LABEL_CAP - 1));
        while (fresh[idx].handle != 0) idx = (idx + 1) & (PROF_LABEL_CAP - 1);
        fresh[idx] = prof_labels[i];
        live++;
    }
    free(prof_labels);
    prof_labels = fresh;
    prof_label_used = live;
    prof_label_tomb = 0;
}

static void prof_label_put(u64 handle, const char *label, const char *fallback_prefix, const void *dxil, size_t dxil_len)
{
    if (!prof_mode || !prof_labels || handle <= 1) return;
    char buf[48];
    if (label && label[0]) {
        strncpy(buf, label, sizeof(buf) - 1);
        buf[sizeof(buf) - 1] = 0;
    } else if (dxil && dxil_len) {
        snprintf(buf, sizeof(buf), "%s:%016llx", fallback_prefix, prof_fnv1a((const uint8_t *)dxil, dxil_len));
    } else {
        snprintf(buf, sizeof(buf), "%s:%llx", fallback_prefix, handle);
    }
    os_unfair_lock_lock(&prof_label_lock);
    if (prof_label_tomb > PROF_LABEL_CAP / 4) prof_label_rehash_locked();
    if (prof_label_used + prof_label_tomb < (PROF_LABEL_CAP * 3) / 4) {
        uint32_t idx = (uint32_t)(prof_hash_u64(handle) & (PROF_LABEL_CAP - 1));
        uint32_t first_tomb = UINT32_MAX;
        for (uint32_t n = 0; n < PROF_LABEL_CAP; n++) {
            u64 cur = prof_labels[idx].handle;
            if (cur == handle) {
                memcpy(prof_labels[idx].label, buf, sizeof(buf));
                os_unfair_lock_unlock(&prof_label_lock);
                return;
            }
            if (cur == 0) {
                uint32_t dst = (first_tomb != UINT32_MAX) ? first_tomb : idx;
                if (first_tomb != UINT32_MAX && prof_label_tomb > 0) prof_label_tomb--;
                prof_labels[dst].handle = handle;
                memcpy(prof_labels[dst].label, buf, sizeof(buf));
                prof_label_used++;
                os_unfair_lock_unlock(&prof_label_lock);
                return;
            }
            if (cur == 1 && first_tomb == UINT32_MAX) first_tomb = idx;
            idx = (idx + 1) & (PROF_LABEL_CAP - 1);
        }
    }
    os_unfair_lock_unlock(&prof_label_lock);
}

static void prof_label_del(u64 handle)
{
    if (!prof_mode || !prof_labels || handle <= 1) return;
    os_unfair_lock_lock(&prof_label_lock);
    uint32_t idx = (uint32_t)(prof_hash_u64(handle) & (PROF_LABEL_CAP - 1));
    for (uint32_t n = 0; n < PROF_LABEL_CAP; n++) {
        u64 cur = prof_labels[idx].handle;
        if (cur == 0) break;
        if (cur == handle) {
            prof_labels[idx].handle = 1;
            if (prof_label_used > 0) prof_label_used--;
            prof_label_tomb++;
            break;
        }
        idx = (idx + 1) & (PROF_LABEL_CAP - 1);
    }
    os_unfair_lock_unlock(&prof_label_lock);
}

static void prof_label_get(u64 handle, char *out, size_t cap)
{
    if (!cap) return;
    if (prof_labels && handle > 1) {
        os_unfair_lock_lock(&prof_label_lock);
        uint32_t idx = (uint32_t)(prof_hash_u64(handle) & (PROF_LABEL_CAP - 1));
        for (uint32_t n = 0; n < PROF_LABEL_CAP; n++) {
            u64 cur = prof_labels[idx].handle;
            if (cur == 0) break;
            if (cur == handle) {
                strncpy(out, prof_labels[idx].label, cap - 1);
                out[cap - 1] = 0;
                os_unfair_lock_unlock(&prof_label_lock);
                return;
            }
            idx = (idx + 1) & (PROF_LABEL_CAP - 1);
        }
        os_unfair_lock_unlock(&prof_label_lock);
    }
    snprintf(out, cap, "pipe:%llx", handle);
}

// Counter sample buffer pool (protected by submit_lock on acquire; released atomically
// at the end of completedHandler after resolveCounterRange: finishes).
static __strong id<MTLCounterSampleBuffer> prof_sb_ring[PROF_SB_POOL];
static _Atomic int prof_sb_busy[PROF_SB_POOL];

static id<MTLCounterSampleBuffer> prof_acquire_sb(int *out_slot)
{
    *out_slot = -1;
    if (!prof_stage_sampling || !prof_ts_set) return nil;
    for (int i = 0; i < PROF_SB_POOL; i++) {
        if (atomic_load_explicit(&prof_sb_busy[i], memory_order_acquire) == 0) {
            if (!prof_sb_ring[i]) {
                MTLCounterSampleBufferDescriptor *d = [MTLCounterSampleBufferDescriptor new];
                d.counterSet = prof_ts_set;
                d.storageMode = MTLStorageModeShared;
                d.sampleCount = PROF_MAX_SAMPLES;
                d.label = @"victory.prof";
                NSError *err = nil;
                prof_sb_ring[i] = [device newCounterSampleBufferWithDescriptor:d error:&err];
                if (!prof_sb_ring[i]) {
                    static _Atomic u64 sb_err_said;
                    if (atomic_fetch_add(&sb_err_said, 1) < 2)
                        fprintf(stderr, "victory_metal: counter sample buffer failed: %s\n",
                                err.localizedDescription.UTF8String ?: "?");
                    return nil;
                }
            }
            atomic_store_explicit(&prof_sb_busy[i], 1, memory_order_release);
            *out_slot = i;
            return prof_sb_ring[i];
        }
    }
    MTLCounterSampleBufferDescriptor *d = [MTLCounterSampleBufferDescriptor new];
    d.counterSet = prof_ts_set;
    d.storageMode = MTLStorageModeShared;
    d.sampleCount = PROF_MAX_SAMPLES;
    return [device newCounterSampleBufferWithDescriptor:d error:nil];
}

static void prof_release_sb(int slot)
{
    if (slot >= 0 && slot < PROF_SB_POOL)
        atomic_store_explicit(&prof_sb_busy[slot], 0, memory_order_release);
}

struct prof_pass {
    int kind;
    int32_t s0, s1, s2, s3;
    u64 ops;
    char key[64];
};

struct prof_cb {
    u64 frame_id;
    int is_present;
    int sb_slot;
    uint32_t sample_count, count, cap, overflow;
    struct prof_pass *passes;
};

static struct prof_cb *prof_cb_new(u64 frame_id, int is_present, int sb_slot)
{
    struct prof_cb *cb = calloc(1, sizeof(*cb));
    if (!cb) return NULL;
    cb->frame_id = frame_id;
    cb->is_present = is_present;
    cb->sb_slot = sb_slot;
    cb->cap = is_present ? 2 : 64;
    cb->passes = malloc(cb->cap * sizeof(*cb->passes));
    if (!cb->passes) { free(cb); return NULL; }
    return cb;
}

static void prof_cb_free(struct prof_cb *cb)
{
    if (!cb) return;
    free(cb->passes);
    free(cb);
}

static void prof_cb_push(struct prof_cb *cb, int kind, int32_t s0, int32_t s1, int32_t s2, int32_t s3, u64 ops, const char *key)
{
    if (!cb) return;
    if (cb->count >= cb->cap) {
        uint32_t ncap = cb->cap * 2;
        struct prof_pass *np = realloc(cb->passes, ncap * sizeof(*np));
        if (!np) return;
        cb->passes = np;
        cb->cap = ncap;
    }
    struct prof_pass *e = &cb->passes[cb->count++];
    e->kind = kind;
    e->s0 = s0; e->s1 = s1; e->s2 = s2; e->s3 = s3;
    e->ops = ops;
    strncpy(e->key, key ? key : "?", sizeof(e->key) - 1);
    e->key[sizeof(e->key) - 1] = 0;
}

// Per-CB active encoder trackers (used only when prof_active != 0).
struct prof_compute_trk {
    int active, kind;
    u64 first_pipe, last_pipe;
    uint32_t distinct_pipes;
    int32_t s0, s1;
    u64 ops;
    char tag[48];
};

struct prof_blit_trk {
    int active, kind;
    uint32_t mask;
    int32_t s0, s1;
    u64 ops;
};

struct prof_render_trk {
    int active;
    u64 w, h;
    int32_t s0, s1, s2, s3;
    u64 ops;
    uint32_t n_pipes;
    u64 pipe_h[16];
    u64 pipe_d[16];
};

static void prof_note_compute_trk(struct prof_compute_trk *t, int kind, u64 pipe, const char *tag)
{
    if (!t->active) return;
    if (t->ops == 0) {
        t->kind = kind;
        t->first_pipe = pipe;
        t->last_pipe = pipe;
        t->distinct_pipes = 1;
        if (tag && tag[0]) { strncpy(t->tag, tag, sizeof(t->tag) - 1); t->tag[sizeof(t->tag) - 1] = 0; }
        else t->tag[0] = 0;
    } else if (kind != t->kind || pipe != t->last_pipe || (tag && tag[0] && strcmp(t->tag, tag) != 0)) {
        t->last_pipe = pipe;
        t->distinct_pipes++;
    }
    t->ops++;
}

static void prof_finish_compute_trk(struct prof_cb *cb, struct prof_compute_trk *t)
{
    if (!t->active) return;
    char key[64];
    if (t->ops == 0) {
        snprintf(key, sizeof(key), "compute:empty");
    } else if (t->tag[0]) {
        if (t->distinct_pipes > 1) snprintf(key, sizeof(key), "%.44s (+%u)", t->tag, t->distinct_pipes - 1);
        else snprintf(key, sizeof(key), "%s", t->tag);
    } else {
        char plab[48];
        prof_label_get(t->first_pipe, plab, sizeof(plab));
        if (t->distinct_pipes > 1) snprintf(key, sizeof(key), "%.44s (+%u)", plab, t->distinct_pipes - 1);
        else snprintf(key, sizeof(key), "%s", plab);
    }
    prof_cb_push(cb, t->ops ? t->kind : PROF_COMPUTE, t->s0, t->s1, -1, -1, t->ops, key);
    memset(t, 0, sizeof(*t));
}

static void prof_note_blit_trk(struct prof_blit_trk *t, int kind, uint32_t bit)
{
    if (!t->active) return;
    if (t->ops == 0) t->kind = kind;
    else if (t->kind != kind) t->kind = PROF_BLIT;
    t->mask |= bit;
    t->ops++;
}

static void prof_finish_blit_trk(struct prof_cb *cb, struct prof_blit_trk *t)
{
    if (!t->active) return;
    const char *key = "blit:empty";
    switch (t->mask) {
    case 0:  key = "blit:empty"; break;
    case 1:  key = "blit:upload"; break;
    case 2:  key = "blit:download"; break;
    case 4:  key = "blit:copy_tex"; break;
    case 8:  key = "blit:copy_buf"; break;
    case 16: key = "blit:fill"; break;
    case 32: key = "sync_depth:blit"; break;
    default: key = "blit:mixed"; break;
    }
    prof_cb_push(cb, t->ops ? t->kind : PROF_BLIT, t->s0, t->s1, -1, -1, t->ops, key);
    memset(t, 0, sizeof(*t));
}

static void prof_note_render_draw(struct prof_render_trk *t, u64 pipe)
{
    if (!t->active) return;
    t->ops++;
    if (!pipe) return;
    for (uint32_t i = 0; i < t->n_pipes && i < 16; i++) {
        if (t->pipe_h[i] == pipe) { t->pipe_d[i]++; return; }
    }
    if (t->n_pipes < 16) {
        t->pipe_h[t->n_pipes] = pipe;
        t->pipe_d[t->n_pipes] = 1;
    }
    t->n_pipes++;
}

static void prof_finish_render_trk(struct prof_cb *cb, struct prof_render_trk *t)
{
    if (!t->active) return;
    char key[64];
    if (t->ops == 0) {
        snprintf(key, sizeof(key), "rp:%llux%llu [clear]", t->w, t->h);
    } else if (t->n_pipes == 0) {
        snprintf(key, sizeof(key), "rp:%llux%llu [no-pipe]", t->w, t->h);
    } else {
        u64 best_h = t->pipe_h[0], best_d = t->pipe_d[0];
        uint32_t lim = t->n_pipes < 16 ? t->n_pipes : 16;
        for (uint32_t i = 1; i < lim; i++) {
            if (t->pipe_d[i] > best_d) { best_d = t->pipe_d[i]; best_h = t->pipe_h[i]; }
        }
        char plab[48];
        prof_label_get(best_h, plab, sizeof(plab));
        if (t->n_pipes == 1)
            snprintf(key, sizeof(key), "rp:%llux%llu %.44s", t->w, t->h, plab);
        else
            snprintf(key, sizeof(key), "rp:%llux%llu [%up] %.36s", t->w, t->h, t->n_pipes, plab);
    }
    prof_cb_push(cb, PROF_RENDER, t->s0, t->s1, t->s2, t->s3, t->ops, key);
    memset(t, 0, sizeof(*t));
}

// Aggregated stats (protected by prof_stats_lock).
struct prof_entry {
    int used;
    int kind;
    char key[64];
    double total_ns, vert_ns, frag_ns;
    u64 encoders, ops;
};

struct prof_frame_bucket {
    u64 frame_id;
    double gpu_ns;
    uint32_t pending_cbs;
    int closed;
};

static pthread_mutex_t prof_stats_lock = PTHREAD_MUTEX_INITIALIZER;
static u64 prof_frame_id; // guarded by submit_lock
static struct prof_entry *prof_entries;
static uint32_t prof_entry_count;
static struct prof_frame_bucket prof_frames[PROF_FRAME_RING];
static double prof_frame_samples[PROF_FRAME_SAMPLES];
static uint32_t prof_frame_sample_count;
static u64 prof_win_start_ns;
static u64 prof_win_presents, prof_win_cbs, prof_win_encoders, prof_win_overflow;
static double prof_win_cb_ns, prof_win_active_ns, prof_win_sum_ns, prof_win_gap_ns;
static double prof_win_kind_ns[PROF_KIND_COUNT], prof_win_render_v_ns, prof_win_render_f_ns;

static uint32_t prof_str_hash(int kind, const char *s)
{
    uint32_t h = 2166136261u ^ (uint32_t)kind;
    for (; *s; s++) { h ^= (uint8_t)*s; h *= 16777619u; }
    return h;
}

static void prof_add_entry_locked(int kind, const char *key, double ns, double v_ns, double f_ns, u64 ops)
{
    if (!prof_entries) return;
    uint32_t idx = prof_str_hash(kind, key) & (PROF_ENTRY_CAP - 1);
    for (uint32_t n = 0; n < PROF_ENTRY_CAP; n++) {
        struct prof_entry *e = &prof_entries[idx];
        if (!e->used) {
            e->used = 1;
            e->kind = kind;
            strncpy(e->key, key, sizeof(e->key) - 1);
            e->key[sizeof(e->key) - 1] = 0;
            e->total_ns = ns;
            e->vert_ns = v_ns;
            e->frag_ns = f_ns;
            e->encoders = 1;
            e->ops = ops;
            prof_entry_count++;
            return;
        }
        if (e->kind == kind && strcmp(e->key, key) == 0) {
            e->total_ns += ns;
            e->vert_ns += v_ns;
            e->frag_ns += f_ns;
            e->encoders += 1;
            e->ops += ops;
            return;
        }
        idx = (idx + 1) & (PROF_ENTRY_CAP - 1);
    }
}

static int prof_cmp_double(const void *a, const void *b)
{
    double da = *(const double *)a, db = *(const double *)b;
    return (da < db) ? -1 : (da > db ? 1 : 0);
}

static int prof_cmp_entry_desc(const void *a, const void *b)
{
    const struct prof_entry *ea = *(const struct prof_entry *const *)a;
    const struct prof_entry *eb = *(const struct prof_entry *const *)b;
    return (eb->total_ns > ea->total_ns) ? 1 : ((eb->total_ns < ea->total_ns) ? -1 : 0);
}

struct prof_span { u64 a, b; };
static int prof_cmp_span(const void *p, const void *q)
{
    const struct prof_span *x = p, *y = q;
    return (x->a < y->a) ? -1 : ((x->a > y->a) ? 1 : 0);
}

static void prof_flush_locked(u64 now, const char *reason)
{
    if (prof_win_cbs == 0) return;
    double elapsed_s = prof_win_start_ns ? (double)(now - prof_win_start_ns) * 1e-9 : 0.0;
    int has_frames = prof_win_presents > 0;
    double denom = has_frames ? (double)prof_win_presents : 1.0;
    const char *unit = has_frames ? "/f" : " tot";

    double avg_ms = prof_win_cb_ns * 1e-6 / denom;
    double p50_ms = avg_ms, p95_ms = avg_ms, max_ms = avg_ms;
    if (prof_frame_sample_count > 0) {
        uint32_t n = prof_frame_sample_count;
        qsort(prof_frame_samples, n, sizeof(double), prof_cmp_double);
        p50_ms = prof_frame_samples[(n * 50) / 100] * 1e-6;
        uint32_t i95 = (n * 95) / 100;
        if (i95 >= n) i95 = n - 1;
        p95_ms = prof_frame_samples[i95] * 1e-6;
        max_ms = prof_frame_samples[n - 1] * 1e-6;
    }

    double active_ms = prof_win_active_ns * 1e-6 / denom;
    double sum_ms = prof_win_sum_ns * 1e-6 / denom;
    double overlap_ms = (sum_ms > active_ms) ? (sum_ms - active_ms) : 0.0;
    double gap_ms = prof_win_gap_ns * 1e-6 / denom;

    if (has_frames) {
        fprintf(stderr,
                "victory_metal: profile [%s%s] %llu frames (%.2fs) | GPU/f: avg=%.2fms p50=%.2fms p95=%.2fms max=%.2fms"
                " | CBs/f=%.1f enc/f=%.1f | active=%.2fms sum=%.2fms overlap=%.2fms gaps=%.2fms%s\n",
                prof_mode == 2 ? "dispatch" : "pass", reason ? reason : "",
                prof_win_presents, elapsed_s, avg_ms, p50_ms, p95_ms, max_ms,
                (double)prof_win_cbs / denom, (double)prof_win_encoders / denom,
                active_ms, sum_ms, overlap_ms, gap_ms,
                prof_win_overflow ? " [sample-overflow]" : "");
    } else {
        fprintf(stderr,
                "victory_metal: profile [%s%s] %llu CBs (%.2fs, no presents) | GPU tot=%.2fms"
                " | enc=%llu | active=%.2fms sum=%.2fms overlap=%.2fms gaps=%.2fms%s\n",
                prof_mode == 2 ? "dispatch" : "pass", reason ? reason : "",
                prof_win_cbs, elapsed_s, avg_ms,
                prof_win_encoders, active_ms, sum_ms, overlap_ms, gap_ms,
                prof_win_overflow ? " [sample-overflow]" : "");
    }
    fprintf(stderr,
            "  by kind (ms%s): render=%.2f (v=%.2f f=%.2f) compute=%.2f ambient=%.2f clamp=%.2f"
            " clear_uav=%.2f sync_depth=%.2f expand_rects=%.2f blit=%.2f present=%.2f gaps=%.2f\n",
            unit,
            prof_win_kind_ns[PROF_RENDER] * 1e-6 / denom,
            prof_win_render_v_ns * 1e-6 / denom,
            prof_win_render_f_ns * 1e-6 / denom,
            prof_win_kind_ns[PROF_COMPUTE] * 1e-6 / denom,
            prof_win_kind_ns[PROF_AMBIENT] * 1e-6 / denom,
            prof_win_kind_ns[PROF_CLAMP] * 1e-6 / denom,
            prof_win_kind_ns[PROF_CLEAR_UAV] * 1e-6 / denom,
            prof_win_kind_ns[PROF_SYNC_DEPTH] * 1e-6 / denom,
            prof_win_kind_ns[PROF_EXPAND_RECTS] * 1e-6 / denom,
            prof_win_kind_ns[PROF_BLIT] * 1e-6 / denom,
            prof_win_kind_ns[PROF_PRESENT] * 1e-6 / denom,
            gap_ms);

    if (prof_entries && prof_entry_count > 0) {
        struct prof_entry **list = malloc(prof_entry_count * sizeof(*list));
        if (list) {
            uint32_t k = 0;
            for (uint32_t i = 0; i < PROF_ENTRY_CAP && k < prof_entry_count; i++) {
                if (prof_entries[i].used) list[k++] = &prof_entries[i];
            }
            qsort(list, k, sizeof(*list), prof_cmp_entry_desc);
            uint32_t top = k < 20 ? k : 20;
            fprintf(stderr, "  top %u passes/pipelines:\n", top);
            double pct_base = prof_win_cb_ns > 0.0 ? prof_win_cb_ns : (prof_win_sum_ns > 0.0 ? prof_win_sum_ns : 1.0);
            for (uint32_t i = 0; i < top; i++) {
                const struct prof_entry *e = list[i];
                double ms = e->total_ns * 1e-6 / denom;
                double pct = (e->total_ns / pct_base) * 100.0;
                double enc_per = (double)e->encoders / denom;
                double ops_per = (double)e->ops / denom;
                double us_enc = e->encoders ? (e->total_ns * 1e-3 / (double)e->encoders) : 0.0;
                if (e->kind == PROF_RENDER) {
                    fprintf(stderr, "    #%-2u %6.2f ms%s (%5.1f%%) enc%s=%5.1f ops%s=%6.1f %7.1f us/enc [%-12s] %s (v=%.2f f=%.2f)\n",
                            i + 1, ms, unit, pct, unit, enc_per, unit, ops_per, us_enc,
                            PROF_KIND_NAME[e->kind], e->key,
                            e->vert_ns * 1e-6 / denom, e->frag_ns * 1e-6 / denom);
                } else {
                    fprintf(stderr, "    #%-2u %6.2f ms%s (%5.1f%%) enc%s=%5.1f ops%s=%6.1f %7.1f us/enc [%-12s] %s\n",
                            i + 1, ms, unit, pct, unit, enc_per, unit, ops_per, us_enc,
                            PROF_KIND_NAME[e->kind], e->key);
                }
            }
            free(list);
        }
        memset(prof_entries, 0, PROF_ENTRY_CAP * sizeof(*prof_entries));
        prof_entry_count = 0;
    }

    prof_frame_sample_count = 0;
    prof_win_start_ns = now;
    prof_win_presents = 0;
    prof_win_cbs = 0;
    prof_win_encoders = 0;
    prof_win_overflow = 0;
    prof_win_cb_ns = 0.0;
    prof_win_active_ns = 0.0;
    prof_win_sum_ns = 0.0;
    prof_win_gap_ns = 0.0;
    memset(prof_win_kind_ns, 0, sizeof(prof_win_kind_ns));
    prof_win_render_v_ns = 0.0;
    prof_win_render_f_ns = 0.0;
}

static void prof_atexit_flush(void)
{
    if (!prof_mode) return;
    pthread_mutex_lock(&prof_stats_lock);
    prof_flush_locked(now_ns(), ":exit");
    pthread_mutex_unlock(&prof_stats_lock);
}

static void prof_init(void)
{
    const char *e = getenv("VICTORY_METAL_PROFILE");
    if (!e || !e[0] || strcmp(e, "0") == 0 || strcasecmp(e, "off") == 0 || strcasecmp(e, "false") == 0) {
        prof_mode = 0;
        return;
    }
    if (strcmp(e, "2") == 0 || strcasecmp(e, "dispatch") == 0 || strcasecmp(e, "split") == 0)
        prof_mode = 2;
    else
        prof_mode = 1;

    const char *secs = getenv("VICTORY_METAL_PROFILE_SECS");
    if (secs && secs[0]) {
        double v = atof(secs);
        if (v >= 0.25 && v <= 3600.0) prof_report_ns = (u64)(v * 1e9);
    }

    prof_labels = calloc(PROF_LABEL_CAP, sizeof(*prof_labels));
    prof_entries = calloc(PROF_ENTRY_CAP, sizeof(*prof_entries));
    prof_stage_sampling = [device supportsCounterSampling:MTLCounterSamplingPointAtStageBoundary] ? 1 : 0;
    if (prof_stage_sampling) {
        for (id<MTLCounterSet> cs in device.counterSets) {
            if ([cs.name isEqualToString:MTLCommonCounterSetTimestamp]) {
                prof_ts_set = cs;
                break;
            }
        }
        if (!prof_ts_set) prof_stage_sampling = 0;
    }
    [device sampleTimestamps:&prof_cal_cpu0 gpuTimestamp:&prof_cal_gpu0];
    prof_win_start_ns = now_ns();

    static dispatch_once_t once;
    dispatch_once(&once, ^{ atexit(prof_atexit_flush); });

    fprintf(stderr, "victory_metal: GPU profiler enabled (mode=%s, interval=%.1fs, stage_timestamps=%s)\n",
            prof_mode == 2 ? "dispatch" : "pass",
            (double)prof_report_ns * 1e-9,
            prof_stage_sampling ? "on" : "unavailable");
}

static void prof_on_commit(u64 frame_id, int is_present)
{
    pthread_mutex_lock(&prof_stats_lock);
    struct prof_frame_bucket *b = &prof_frames[frame_id & (PROF_FRAME_RING - 1)];
    if (b->frame_id != frame_id) {
        b->frame_id = frame_id;
        b->gpu_ns = 0.0;
        b->pending_cbs = 0;
        b->closed = 0;
    }
    b->pending_cbs++;
    if (is_present) b->closed = 1;
    pthread_mutex_unlock(&prof_stats_lock);
}

static inline int prof_ts_valid(u64 t)
{
    return t != 0 && t != MTLCounterErrorValue;
}

static void prof_on_complete(struct prof_cb *pcb, id<MTLCounterSampleBuffer> sb, id<MTLCommandBuffer> done)
{
    if (!pcb) return;
    double cb_ns = 0.0;
    if (done.status == MTLCommandBufferStatusCompleted
        && done.GPUEndTime > done.GPUStartTime && (done.GPUEndTime - done.GPUStartTime) < 60.0) {
        cb_ns = (done.GPUEndTime - done.GPUStartTime) * 1e9;
    }

    NSData *resolved = nil;
    const MTLCounterResultTimestamp *ts = NULL;
    uint32_t ts_count = 0;
    if (sb && pcb->sample_count > 0 && done.status == MTLCommandBufferStatusCompleted) {
        resolved = [sb resolveCounterRange:NSMakeRange(0, pcb->sample_count)];
        if (resolved && resolved.length >= (size_t)pcb->sample_count * sizeof(MTLCounterResultTimestamp)) {
            ts = (const MTLCounterResultTimestamp *)resolved.bytes;
            ts_count = pcb->sample_count;
        }
    }
    // Release the counter buffer slot immediately after resolving so submit() can reuse it.
    prof_release_sb(pcb->sb_slot);

    // Calibrate GPU timestamp tick -> ns once after >= 10 ms have elapsed since init.
    if (!prof_ts_calibrated && prof_cal_gpu0 != 0) {
        MTLTimestamp c1 = 0, g1 = 0;
        [device sampleTimestamps:&c1 gpuTimestamp:&g1];
        if (c1 > prof_cal_cpu0 + 10000000ull && g1 > prof_cal_gpu0) {
            double r = (double)(c1 - prof_cal_cpu0) / (double)(g1 - prof_cal_gpu0);
            if (r > 0.01 && r < 1000.0)
                prof_ts_scale = (r > 0.995 && r < 1.005) ? 1.0 : r;
            prof_ts_calibrated = 1;
        }
    }
    double scale = prof_ts_scale;

    struct prof_span stack_spans[128];
    struct prof_span *spans = (pcb->count <= 128) ? stack_spans : malloc(pcb->count * sizeof(*spans));
    uint32_t n_spans = 0;

    double stack_pns[128], stack_vns[128], stack_fns[128];
    double *pns = (pcb->count <= 128) ? stack_pns : malloc(pcb->count * sizeof(double));
    double *vns = (pcb->count <= 128) ? stack_vns : malloc(pcb->count * sizeof(double));
    double *fns = (pcb->count <= 128) ? stack_fns : malloc(pcb->count * sizeof(double));
    double sum_ns = 0.0;

    if (pns && vns && fns) {
        for (uint32_t i = 0; i < pcb->count; i++) {
            const struct prof_pass *p = &pcb->passes[i];
            double dur = 0.0, v = 0.0, f = 0.0;
            u64 span_a = 0, span_b = 0;
            if (ts) {
                if (p->kind == PROF_RENDER || p->kind == PROF_PRESENT) {
                    u64 t0 = (p->s0 >= 0 && (uint32_t)p->s0 < ts_count) ? ts[p->s0].timestamp : 0;
                    u64 t1 = (p->s1 >= 0 && (uint32_t)p->s1 < ts_count) ? ts[p->s1].timestamp : 0;
                    u64 t2 = (p->s2 >= 0 && (uint32_t)p->s2 < ts_count) ? ts[p->s2].timestamp : 0;
                    u64 t3 = (p->s3 >= 0 && (uint32_t)p->s3 < ts_count) ? ts[p->s3].timestamp : 0;
                    if (prof_ts_valid(t0) && prof_ts_valid(t1) && t1 > t0) {
                        double d = (double)(t1 - t0) * scale;
                        if (d < 10e9) { v = d; span_a = t0; span_b = t1; }
                    }
                    if (prof_ts_valid(t2) && prof_ts_valid(t3) && t3 > t2) {
                        double d = (double)(t3 - t2) * scale;
                        if (d < 10e9) {
                            f = d;
                            if (!span_a || t2 < span_a) span_a = t2;
                            if (t3 > span_b) span_b = t3;
                        }
                    }
                    if (span_b > span_a) {
                        double d = (double)(span_b - span_a) * scale;
                        dur = (d < 10e9) ? d : (v + f);
                    } else {
                        dur = v + f;
                    }
                } else {
                    u64 t0 = (p->s0 >= 0 && (uint32_t)p->s0 < ts_count) ? ts[p->s0].timestamp : 0;
                    u64 t1 = (p->s1 >= 0 && (uint32_t)p->s1 < ts_count) ? ts[p->s1].timestamp : 0;
                    if (prof_ts_valid(t0) && prof_ts_valid(t1) && t1 > t0) {
                        double d = (double)(t1 - t0) * scale;
                        if (d < 10e9) { dur = d; span_a = t0; span_b = t1; }
                    }
                }
            }
            pns[i] = dur; vns[i] = v; fns[i] = f;
            sum_ns += dur;
            if (spans && span_b > span_a) {
                spans[n_spans].a = span_a;
                spans[n_spans].b = span_b;
                n_spans++;
            }
        }
    }

    double active_ns = 0.0;
    if (spans && n_spans > 0) {
        qsort(spans, n_spans, sizeof(*spans), prof_cmp_span);
        u64 cur_a = spans[0].a, cur_b = spans[0].b;
        for (uint32_t i = 1; i < n_spans; i++) {
            if (spans[i].a <= cur_b) {
                if (spans[i].b > cur_b) cur_b = spans[i].b;
            } else {
                active_ns += (double)(cur_b - cur_a) * scale;
                cur_a = spans[i].a; cur_b = spans[i].b;
            }
        }
        active_ns += (double)(cur_b - cur_a) * scale;
    } else {
        active_ns = sum_ns;
    }
    double gap_ns = (cb_ns > active_ns) ? (cb_ns - active_ns) : 0.0;

    u64 now = now_ns();
    pthread_mutex_lock(&prof_stats_lock);
    prof_win_cbs++;
    if (pcb->is_present) prof_win_presents++;
    prof_win_encoders += pcb->count;
    prof_win_overflow += pcb->overflow;
    prof_win_cb_ns += cb_ns;
    prof_win_active_ns += active_ns;
    prof_win_sum_ns += sum_ns;
    prof_win_gap_ns += gap_ns;

    if (pns && vns && fns) {
        for (uint32_t i = 0; i < pcb->count; i++) {
            const struct prof_pass *p = &pcb->passes[i];
            if (p->kind >= 0 && p->kind < PROF_KIND_COUNT) {
                prof_win_kind_ns[p->kind] += pns[i];
                if (p->kind == PROF_RENDER) {
                    prof_win_render_v_ns += vns[i];
                    prof_win_render_f_ns += fns[i];
                }
            }
            prof_add_entry_locked(p->kind, p->key, pns[i], vns[i], fns[i], p->ops);
        }
    }

    struct prof_frame_bucket *b = &prof_frames[pcb->frame_id & (PROF_FRAME_RING - 1)];
    if (b->frame_id == pcb->frame_id) {
        b->gpu_ns += cb_ns;
        if (b->pending_cbs > 0) b->pending_cbs--;
        if (b->closed && b->pending_cbs == 0 && prof_frame_sample_count < PROF_FRAME_SAMPLES) {
            prof_frame_samples[prof_frame_sample_count++] = b->gpu_ns;
        }
    }

    if (prof_win_start_ns && now >= prof_win_start_ns + prof_report_ns && (pcb->is_present || prof_win_presents == 0)) {
        prof_flush_locked(now, NULL);
    }
    pthread_mutex_unlock(&prof_stats_lock);

    if (spans != stack_spans) free(spans);
    if (pns != stack_pns) free(pns);
    if (vns != stack_vns) free(vns);
    if (fns != stack_fns) free(fns);
    prof_cb_free(pcb);
}

#define SAY(field, ...) snprintf(field, sizeof(field), __VA_ARGS__)
#define OBJ(handle) ((__bridge id)(void *)(uintptr_t)(handle))

static u64 hand_out(id object) { return (u64)(uintptr_t)(__bridge_retained void *)object; }

static u64 host_mem_bytes, host_wire_limit_bytes;
static _Atomic u64 wrap_refused_total;
static id<NSObject> app_nap_activity;

// Scoped per-process App Nap suppression (never touches global NSAppSleepDisabled).
// Default ON once a presentation window attaches (disable with VICTORY_NO_APPNAP=0);
// also activates in init() when VICTORY_NO_APPNAP=1 is set explicitly.
static void app_nap_suppress(int from_init)
{
    const char *e = getenv("VICTORY_NO_APPNAP");
    if (e && (strcmp(e, "0") == 0 || strcasecmp(e, "off") == 0 || strcasecmp(e, "false") == 0))
        return;
    if (from_init && (!e || !e[0])) return;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        NSActivityOptions opts = NSActivityUserInitiatedAllowingIdleSystemSleep | NSActivityLatencyCritical;
        app_nap_activity = [[NSProcessInfo processInfo] beginActivityWithOptions:opts
                                                                          reason:@"VIctory Metal GPU rendering"];
        if (app_nap_activity) {
            fprintf(stderr, "victory_metal: App Nap suppressed for this process "
                    "(NSActivityUserInitiatedAllowingIdleSystemSleep | NSActivityLatencyCritical)\n");
        }
    });
}

static void os_health_init(void)
{
    size_t sz = sizeof(host_mem_bytes);
    if (sysctlbyname("hw.memsize", &host_mem_bytes, &sz, NULL, 0) != 0) host_mem_bytes = 0;
    sz = sizeof(host_wire_limit_bytes);
    if (sysctlbyname("vm.global_user_wire_limit", &host_wire_limit_bytes, &sz, NULL, 0) != 0) host_wire_limit_bytes = 0;

    u64 ws = device ? (u64)device.recommendedMaxWorkingSetSize : 0;
    int low_48g = (host_mem_bytes >= 51539607552ull && host_wire_limit_bytes > 0 && host_wire_limit_bytes < 68719476736ull);
    int below_ws = (ws > 0 && host_wire_limit_bytes > 0 && host_wire_limit_bytes < ws);
    if (low_48g || below_ws) {
        fprintf(stderr,
                "victory_metal: WARNING: vm.global_user_wire_limit is %.1f GiB "
                "(RAM %.1f GiB, Metal working set %.1f GiB) — GPU evictions (\"FAILED To Free\") "
                "may cause 3-4x submission stalls; run tools/macos/macos-health.sh or see README \"Optional: the wire limit\"\n",
                host_wire_limit_bytes / 1073741824.0,
                host_mem_bytes / 1073741824.0,
                ws / 1073741824.0);
    }
    app_nap_suppress(1);
}

static void report_heap_pool_memory(void);

// GPU memory and residency summary, reported on GPU errors and refused wraps.
static void say_memory(const char *when)
{
    os_unfair_lock_lock(&residency_lock);
    u64 resident = residency.allocatedSize, count = residency.allocationCount;
    os_unfair_lock_unlock(&residency_lock);
    u64 refused = atomic_load(&wrap_refused_total);
    fprintf(stderr,
            "victory_metal: memory at %s: device %.1f GiB allocated of %.1f GiB working set"
            " (wire_limit %.1f GiB); residency set %.1f GiB in %llu allocations; refused_wraps=%llu\n",
            when, device.currentAllocatedSize / 1073741824.0, device.recommendedMaxWorkingSetSize / 1073741824.0,
            host_wire_limit_bytes / 1073741824.0, resident / 1073741824.0, count, refused);
    if (heap_stats) report_heap_pool_memory();
}

static void make_resident(id<MTLAllocation> allocation)
{
    os_unfair_lock_lock(&residency_lock);
    [residency addAllocation:allocation];
    residency_dirty = 1;
    os_unfair_lock_unlock(&residency_lock);
}

static void cap_init(void);
static void mfx_init(void);
static void rt_init(void);

// 0: the device, its queue, the completion event and the residency set,
// made once. `completion` and `errors` are PE words this library writes.
struct init_args { u64 abi, ok, completion, errors, gpu_ns, max_buffer, working_set, unified, max_samplers; char name[64]; char err[128]; };
static NTSTATUS init(void *p)
{
    struct init_args *a = p;
    @autoreleasepool {
        if (a->abi != ABI) {
            SAY(a->err, "the library has ABI %d and the caller %llu: rebuild both", ABI, a->abi);
            a->abi = ABI;
            return 0;
        }
        if (!device) {
            device = MTLCreateSystemDefaultDevice();
            const char *heaps = getenv("VICTORY_METAL_SMALL_HEAPS");
            const char *stats = getenv("VICTORY_METAL_HEAP_STATS");
            small_heaps = heaps && strcmp(heaps, "1") == 0;
            heap_stats = small_heaps || (stats && strcmp(stats, "1") == 0);
            if (small_heaps)
                fprintf(stderr, "victory_metal: small heaps enabled (sampled 16 MiB, targets 32 MiB, shared 64 MiB)\n");
            queue = [device newCommandQueueWithMaxCommandBufferCount:256];
            event = [device newSharedEvent];
            fence = [device newFence];
            for (int b = 0; b < 2; b++)
                for (int fi = 0; fi < CONC_FENCE_N; fi++)
                    conc_fences[b][fi] = [device newFence];
            MTLResidencySetDescriptor *rd = [MTLResidencySetDescriptor new];
            rd.label = @"victory";
            rd.initialCapacity = 4096;
            NSError *e = nil;
            residency = [device newResidencySetWithDescriptor:rd error:&e];
            if (residency) {
                [residency requestResidency];
                [queue addResidencySet:residency];
            }
            init_cache();
            os_health_init();
            prof_init();
            cap_init();
            mfx_init();
            rt_init();
        }
        if (!device || !queue || !event || !fence || !residency) {
            SAY(a->err, "no Metal device, queue, event or residency set");
            return 0;
        }
        completion_word = (_Atomic u64 *)(uintptr_t)a->completion;
        error_word = (_Atomic u64 *)(uintptr_t)a->errors;
        gpu_word = (_Atomic u64 *)(uintptr_t)a->gpu_ns;
        a->max_buffer = device.maxBufferLength;
        a->working_set = device.recommendedMaxWorkingSetSize;
        a->unified = device.hasUnifiedMemory;
        a->max_samplers = device.maxArgumentBufferSamplerCount;
        strncpy(a->name, device.name.UTF8String, sizeof(a->name) - 1);
        a->ok = 1;
    }
    return 0;
}

// 1: nothing; the cost of a call.
static NTSTATUS nop(void *p)
{
    (void)p;
    return 0;
}

// winemac's table for D3DMetal (winemac.drv/d3dmetal.c): its first ten
// entries. client_cocoa_view is at offset 24 of the window data.
struct macdrv_functions {
    void (*init_display_devices)(int);
    void *(*get_win_data)(void *hwnd);
    void (*release_win_data)(void *data);
    void *(*get_cocoa_window)(void *hwnd, int require_on_screen);
    void *(*create_metal_device)(void);
    void (*release_metal_device)(void *device);
    void *(*view_create_metal_view)(void *view, void *device);
    void *(*view_get_metal_layer)(void *metal_view);
    void (*view_release_metal_view)(void *metal_view);
    void (*on_main_thread)(dispatch_block_t block);
};
static struct macdrv_functions *macdrv;
static CAMetalLayer *layer;
static void *metal_view;
static CGSize mfx_drawable_size;

// The layer's size in pixels from its bounds, on the main thread; set as
// its drawable size when it differs (the window was resized).
static CGSize fit_layer(void)
{
    __block CGSize size;
    macdrv->on_main_thread(^{
        CGSize points = layer.bounds.size;
        CGFloat scale = layer.contentsScale;
        CGSize pixels = mfx_drawable_size.width > 0 ? mfx_drawable_size
                         : CGSizeMake(points.width * scale, points.height * scale);
        if (pixels.width >= 1 && pixels.height >= 1 && !CGSizeEqualToSize(pixels, layer.drawableSize))
            layer.drawableSize = pixels;
        size = layer.drawableSize;
    });
    return size;
}

// 2: a Metal layer on window `hwnd`'s client area, through winemac.
struct layer_args { u64 hwnd, ok, width, height; char err[128]; };
static NTSTATUS make_layer(void *p)
{
    struct layer_args *a = p;
    @autoreleasepool {
        if (!device) {
            SAY(a->err, "no device yet");
            return 0;
        }
        if (!macdrv) macdrv = dlsym(RTLD_DEFAULT, "macdrv_functions");
        if (!macdrv) {
            SAY(a->err, "winemac's macdrv_functions not found");
            return 0;
        }
        if (!layer) {
            void *data = macdrv->get_win_data((void *)a->hwnd);
            if (!data) {
                SAY(a->err, "no winemac data for the window");
                return 0;
            }
            void *view = *(void **)((char *)data + 24);
            metal_view = view ? macdrv->view_create_metal_view(view, (__bridge void *)device) : NULL;
            layer = metal_view ? (__bridge CAMetalLayer *)macdrv->view_get_metal_layer(metal_view) : nil;
            macdrv->release_win_data(data);
            if (!layer) {
                SAY(a->err, view ? "no Metal layer on the window's view" : "the window has no view yet");
                return 0;
            }
            macdrv->on_main_thread(^{
                layer.pixelFormat = MTLPixelFormatBGRA8Unorm;
            });
            app_nap_suppress(0);
        }
        CGSize size = fit_layer();
        a->width = size.width;
        a->height = size.height;
        a->ok = 1;
    }
    return 0;
}

// The present pass: a full-screen triangle that samples the plane at the
// nearest texel centre for each drawable pixel (composite.rs's rule), plus
// an optional live FPS HUD pill (disable with VICTORY_METAL_FPS_OVERLAY=0).
static id<MTLRenderPipelineState> present_pipeline, overlay_pipeline, fps_hud_pipeline;
struct fps_hud_uniform {
    float rect[4];
    float inv_target[4];
    float color[4];
    uint32_t count, fps_chars, pad0, pad1;
    uint8_t chars[32];
};
static NSString *const PRESENT_SOURCE = @
    "#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "struct V { float4 position [[position]]; float2 uv; };\n"
    "vertex V present_vertex(uint id [[vertex_id]]) {\n"
    "    float2 uv = float2((id << 1) & 2, id & 2);\n"
    "    V v; v.position = float4(uv * float2(2, -2) + float2(-1, 1), 0, 1); v.uv = uv; return v;\n"
    "}\n"
    "fragment float4 present_fragment(V v [[stage_in]], texture2d<float> plane [[texture(0)]]) {\n"
    "    uint2 size = uint2(plane.get_width(), plane.get_height());\n"
    "    uint2 at = min(uint2(v.uv * float2(size)), size - 1);\n"
    "    return float4(plane.read(at).rgb, 1);\n"
    "}\n"
    "fragment float4 overlay_fragment(V v [[stage_in]], texture2d<float> plane [[texture(0)]]) {\n"
    "    uint2 size = uint2(plane.get_width(), plane.get_height());\n"
    "    uint2 at = min(uint2(v.uv * float2(size)), size - 1);\n"
    "    return plane.read(at);\n"
    "}\n"
    "struct FpsHud {\n"
    "    float4 rect;\n"
    "    float4 inv_target;\n"
    "    float4 color;\n"
    "    uint count, fps_chars, pad0, pad1;\n"
    "    uchar chars[32];\n"
    "};\n"
    "constant uchar kHudGlyphs[19][7] = {\n"
    "    {0x0E,0x11,0x13,0x15,0x19,0x11,0x0E},\n" // 0
    "    {0x04,0x0C,0x04,0x04,0x04,0x04,0x0E},\n" // 1
    "    {0x0E,0x11,0x01,0x06,0x08,0x10,0x1F},\n" // 2
    "    {0x0E,0x11,0x01,0x06,0x01,0x11,0x0E},\n" // 3
    "    {0x02,0x06,0x0A,0x12,0x1F,0x02,0x02},\n" // 4
    "    {0x1F,0x10,0x1E,0x01,0x01,0x11,0x0E},\n" // 5
    "    {0x0E,0x10,0x1E,0x11,0x11,0x11,0x0E},\n" // 6
    "    {0x1F,0x01,0x02,0x04,0x08,0x08,0x08},\n" // 7
    "    {0x0E,0x11,0x11,0x0E,0x11,0x11,0x0E},\n" // 8
    "    {0x0E,0x11,0x11,0x0F,0x01,0x01,0x0E},\n" // 9
    "    {0x00,0x00,0x00,0x00,0x00,0x0C,0x0C},\n" // 10: .
    "    {0x00,0x00,0x00,0x00,0x00,0x00,0x00},\n" // 11: space
    "    {0x1F,0x10,0x10,0x1E,0x10,0x10,0x10},\n" // 12: F
    "    {0x1E,0x11,0x11,0x1E,0x10,0x10,0x10},\n" // 13: P
    "    {0x0F,0x10,0x10,0x0E,0x01,0x01,0x1E},\n" // 14: S
    "    {0x00,0x00,0x1A,0x15,0x15,0x11,0x11},\n" // 15: m
    "    {0x00,0x00,0x0F,0x10,0x0E,0x01,0x1E},\n" // 16: s
    "    {0x00,0x00,0x00,0x1F,0x00,0x00,0x00},\n" // 17: -
    "    {0x00,0x00,0x00,0x04,0x00,0x00,0x00},\n" // 18: dot sep
    "};\n"
    "static inline bool hud_hit(int2 gp, constant FpsHud &h, thread uint &ci_out) {\n"
    "    if (gp.x < 0 || gp.y < 0 || gp.y >= 7) return false;\n"
    "    uint ci = uint(gp.x) / 6u;\n"
    "    uint gx = uint(gp.x) % 6u;\n"
    "    if (ci >= h.count || gx >= 5u) return false;\n"
    "    uchar g = h.chars[ci];\n"
    "    if (g >= 19u) return false;\n"
    "    ci_out = ci;\n"
    "    return ((kHudGlyphs[g][gp.y] >> (4u - gx)) & 1u) != 0u;\n"
    "}\n"
    "vertex V fps_hud_vertex(uint id [[vertex_id]], constant FpsHud &h [[buffer(0)]]) {\n"
    "    const float2 c[6] = { float2(0,0), float2(1,0), float2(0,1), float2(1,0), float2(1,1), float2(0,1) };\n"
    "    float2 k = c[id];\n"
    "    float2 px = h.rect.xy + k * h.rect.zw;\n"
    "    float2 ndc = float2(px.x * h.inv_target.x * 2.0 - 1.0, 1.0 - px.y * h.inv_target.y * 2.0);\n"
    "    V o; o.position = float4(ndc, 0.0, 1.0); o.uv = k * h.rect.zw; return o;\n"
    "}\n"
    "fragment float4 fps_hud_fragment(V v [[stage_in]], constant FpsHud &h [[buffer(0)]]) {\n"
    "    float sc = h.inv_target.z;\n"
    "    float radius = 3.5 * sc;\n"
    "    float2 half_sz = h.rect.zw * 0.5;\n"
    "    float2 q = abs(v.uv - half_sz) - (half_sz - radius);\n"
    "    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;\n"
    "    if (d > 0.5) discard_fragment();\n"
    "    float edge_a = clamp(0.5 - d, 0.0, 1.0);\n"
    "    float border = smoothstep(-1.5, -0.5, d);\n"
    "    float4 bg = mix(float4(0.05, 0.07, 0.10, 0.76), float4(1.0, 1.0, 1.0, 0.24), border);\n"
    "    bg.a *= edge_a;\n"
    "    int2 gp = int2(floor((v.uv - float2(5.0 * sc, 3.0 * sc)) / sc));\n"
    "    uint ci = 0;\n"
    "    if (hud_hit(gp, h, ci)) {\n"
    "        float3 fg = (ci < h.fps_chars) ? h.color.rgb : float3(0.86, 0.90, 0.94);\n"
    "        return float4(fg, 0.98 * edge_a);\n"
    "    }\n"
    "    uint sci = 0;\n"
    "    if (hud_hit(gp - int2(1, 1), h, sci)) {\n"
    "        return float4(0.0, 0.0, 0.0, 0.85 * edge_a);\n"
    "    }\n"
    "    return bg;\n"
    "}\n";

static int fps_overlay_enabled(void)
{
    static int on = -1;
    if (on < 0) {
        const char *e = getenv("VICTORY_METAL_FPS_OVERLAY");
        on = (!e || strcmp(e, "0") != 0) ? 1 : 0;
    }
    return on;
}

static uint8_t hud_char_code(char ch)
{
    if (ch >= '0' && ch <= '9') return (uint8_t)(ch - '0');
    switch (ch) {
    case '.': return 10;
    case ' ': return 11;
    case 'F': return 12;
    case 'P': return 13;
    case 'S': return 14;
    case 'm': return 15;
    case 's': return 16;
    case '-': return 17;
    case '|': return 18;
    default:  return 11;
    }
}

static void fill_fps_hud(struct fps_hud_uniform *hud, float target_w, float target_h)
{
    static u64 ts[64];
    static int head = 0, count = 0;
    static double disp_fps = -1.0, disp_ms = -1.0;
    static u64 last_update = 0;

    u64 now = now_ns();
    ts[head] = now;
    head = (head + 1) & 63;
    if (count < 64) count++;

    if (count >= 2 && (last_update == 0 || now - last_update >= 200000000ull)) {
        // Walk back up to ~500 ms (at least 2 samples) for a smooth live reading.
        int n = 1;
        u64 oldest = now;
        for (int i = 1; i < count; i++) {
            u64 t = ts[(head - 1 - i) & 63];
            if (now - t > 500000000ull && n >= 2) break;
            oldest = t;
            n++;
        }
        if (n >= 2 && now > oldest) {
            double dt = (double)(now - oldest) * 1e-9;
            disp_fps = (double)(n - 1) / dt;
            disp_ms = (disp_fps > 0.01) ? (1000.0 / disp_fps) : 999.9;
            last_update = now;
        }
    }

    char buf[32];
    int fps_len = 8;
    if (disp_fps >= 0.0) {
        double f = disp_fps > 999.9 ? 999.9 : disp_fps;
        double m = disp_ms > 999.9 ? 999.9 : disp_ms;
        snprintf(buf, sizeof(buf), "%4.1f FPS | %4.1f ms", f, m);
    } else {
        snprintf(buf, sizeof(buf), "--.- FPS | --.- ms");
    }

    memset(hud, 0, sizeof(*hud));
    uint32_t len = (uint32_t)strlen(buf);
    if (len > 32) len = 32;
    for (uint32_t i = 0; i < len; i++) hud->chars[i] = hud_char_code(buf[i]);
    hud->count = len;
    hud->fps_chars = (uint32_t)fps_len;

    float sc = (target_h >= 1200.0f) ? 4.0f : ((target_h >= 800.0f) ? 3.0f : 2.0f);
    float box_w = ((float)(len * 6u - 1u) + 10.0f) * sc;
    float box_h = (7.0f + 6.0f) * sc;
    float margin = 6.0f * sc;
    hud->rect[0] = margin;
    hud->rect[1] = margin;
    hud->rect[2] = box_w;
    hud->rect[3] = box_h;
    hud->inv_target[0] = target_w > 0.0f ? (1.0f / target_w) : 0.0f;
    hud->inv_target[1] = target_h > 0.0f ? (1.0f / target_h) : 0.0f;
    hud->inv_target[2] = sc;
    hud->inv_target[3] = 0.0f;

    if (disp_fps < 0.0 || disp_fps >= 28.0) {
        hud->color[0] = 0.35f; hud->color[1] = 0.96f; hud->color[2] = 0.55f; hud->color[3] = 1.0f;
    } else if (disp_fps >= 20.0) {
        hud->color[0] = 1.00f; hud->color[1] = 0.82f; hud->color[2] = 0.25f; hud->color[3] = 1.0f;
    } else {
        hud->color[0] = 1.00f; hud->color[1] = 0.38f; hud->color[2] = 0.35f; hud->color[3] = 1.0f;
    }
}

static id<MTLRenderPipelineState> make_present_pipeline(void)
{
    if (present_pipeline) return present_pipeline;
    NSError *e = nil;
    id<MTLLibrary> library = [device newLibraryWithSource:PRESENT_SOURCE options:nil error:&e];
    if (!library) {
        fprintf(stderr, "victory_metal: present shader failed: %s\n", e.localizedDescription.UTF8String ?: "?");
        return nil;
    }
    MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
    d.vertexFunction = [library newFunctionWithName:@"present_vertex"];
    d.fragmentFunction = [library newFunctionWithName:@"present_fragment"];
    d.colorAttachments[0].pixelFormat = MTLPixelFormatBGRA8Unorm;
    present_pipeline = [device newRenderPipelineStateWithDescriptor:d error:&e];
    // The overlay plane over it: lerp by the overlay's alpha (composite.rs).
    d.fragmentFunction = [library newFunctionWithName:@"overlay_fragment"];
    d.colorAttachments[0].blendingEnabled = YES;
    d.colorAttachments[0].sourceRGBBlendFactor = MTLBlendFactorSourceAlpha;
    d.colorAttachments[0].destinationRGBBlendFactor = MTLBlendFactorOneMinusSourceAlpha;
    d.colorAttachments[0].sourceAlphaBlendFactor = MTLBlendFactorZero;
    d.colorAttachments[0].destinationAlphaBlendFactor = MTLBlendFactorOne;
    overlay_pipeline = [device newRenderPipelineStateWithDescriptor:d error:&e];
    // Live FPS HUD overlay (drawn on top of game & UI overlay).
    d.vertexFunction = [library newFunctionWithName:@"fps_hud_vertex"];
    d.fragmentFunction = [library newFunctionWithName:@"fps_hud_fragment"];
    fps_hud_pipeline = [device newRenderPipelineStateWithDescriptor:d error:&e];
    return present_pipeline;
}

// ============================================================================
// Opt-in HUD-free lossless Metal frame capture (`VICTORY_METAL_CAPTURE`, off by default).
//   VICTORY_METAL_CAPTURE=<dir>          : POSIX or Wine Z:\... folder outside git repo
//   VICTORY_METAL_CAPTURE_FRAMES=<spec>  : "every:N" (default every:60), "all", or "f1,f2,..."
// Captures the composited world + UI overlay at native world-plane resolution BEFORE
// the FPS HUD pill is drawn, writing lossless RGB24 PNGs asynchronously via zlib.
// ============================================================================
static NSString *cap_dir;
static int cap_mode;       // 0=off, 1=every:N, 2=list, 3=all
static u64 cap_every = 60;
static u64 cap_list[256];
static int cap_list_len;
static dispatch_queue_t cap_write_queue;
static id<MTLTexture> cap_tex;
static u64 cap_tex_w, cap_tex_h;
static _Atomic u64 cap_saved_count;

static int cap_path_inside_repo(NSString *path)
{
    NSString *cur = [path stringByStandardizingPath];
    NSFileManager *fm = [NSFileManager defaultManager];
    for (int depth = 0; depth < 64 && cur.length > 0; depth++) {
        NSString *marker = [cur stringByAppendingPathComponent:@".victory-root"];
        if ([fm fileExistsAtPath:marker]) return 1;
        NSString *parent = [cur stringByDeletingLastPathComponent];
        if ([parent isEqualToString:cur]) break;
        cur = parent;
    }
    return 0;
}

static void cap_atexit_drain(void)
{
    if (cap_write_queue) dispatch_sync(cap_write_queue, ^{});
    u64 n = atomic_load(&cap_saved_count);
    if (n > 0 && cap_dir)
        fprintf(stderr, "victory_metal: frame capture saved %llu PNG(s) to %s\n", n, cap_dir.UTF8String);
}

static void cap_init(void)
{
    const char *raw = getenv("VICTORY_METAL_CAPTURE");
    if (!raw || !raw[0]) return;
    char buf[1024];
    size_t i = 0, o = 0;
    if ((raw[0] == 'Z' || raw[0] == 'z') && raw[1] == ':') i = 2;
    for (; raw[i] && o + 1 < sizeof(buf); i++) buf[o++] = raw[i] == '\\' ? '/' : raw[i];
    buf[o] = 0;
    if (buf[0] != '/') {
        fprintf(stderr, "victory_metal: VICTORY_METAL_CAPTURE must be an absolute path (got %s)\n", raw);
        return;
    }
    NSString *dir = [[NSString stringWithUTF8String:buf] stringByStandardizingPath];
    if (cap_path_inside_repo(dir)) {
        fprintf(stderr, "victory_metal: refusing VICTORY_METAL_CAPTURE inside repository (%s)\n", dir.UTF8String);
        return;
    }
    NSError *err = nil;
    if (![[NSFileManager defaultManager] createDirectoryAtPath:dir withIntermediateDirectories:YES attributes:nil error:&err]) {
        fprintf(stderr, "victory_metal: VICTORY_METAL_CAPTURE mkdir failed (%s): %s\n",
                dir.UTF8String, err.localizedDescription.UTF8String ?: "?");
        return;
    }
    cap_dir = dir;
    cap_mode = 1;
    cap_every = 60;
    const char *spec = getenv("VICTORY_METAL_CAPTURE_FRAMES");
    if (spec && spec[0]) {
        if (strcasecmp(spec, "all") == 0) {
            cap_mode = 3;
        } else if (strncasecmp(spec, "every:", 6) == 0) {
            long long n = atoll(spec + 6);
            cap_mode = 1;
            cap_every = (n >= 1) ? (u64)n : 60;
        } else {
            cap_mode = 2;
            cap_list_len = 0;
            const char *p = spec;
            while (*p && cap_list_len < 256) {
                char *end = NULL;
                unsigned long long v = strtoull(p, &end, 10);
                if (end > p) cap_list[cap_list_len++] = (u64)v;
                while (*end && (*end == ',' || *end == ' ')) end++;
                if (end == p) break;
                p = end;
            }
            if (cap_list_len == 0) { cap_mode = 1; cap_every = 60; }
        }
    }
    cap_write_queue = dispatch_queue_create("victory.metal.capture", DISPATCH_QUEUE_SERIAL);
    static dispatch_once_t once;
    dispatch_once(&once, ^{ atexit(cap_atexit_drain); });
    fprintf(stderr, "victory_metal: frame capture enabled -> %s (spec=%s)\n",
            cap_dir.UTF8String, (spec && spec[0]) ? spec : "every:60");
}

static int cap_wanted(u64 frame)
{
    if (!cap_mode) return 0;
    if (cap_mode == 3) return 1;
    if (cap_mode == 1) return frame > 0 && (frame % cap_every) == 0;
    for (int i = 0; i < cap_list_len; i++) {
        if (cap_list[i] == frame) return 1;
    }
    return 0;
}

static void png_append_chunk(NSMutableData *out, const char type[4], const void *data, uint32_t len)
{
    uint8_t be[4] = { (uint8_t)(len >> 24), (uint8_t)(len >> 16), (uint8_t)(len >> 8), (uint8_t)len };
    [out appendBytes:be length:4];
    [out appendBytes:type length:4];
    if (len && data) [out appendBytes:data length:len];
    uLong c = crc32(0L, Z_NULL, 0);
    c = crc32(c, (const Bytef *)type, 4);
    if (len && data) c = crc32(c, (const Bytef *)data, len);
    uint8_t cbe[4] = { (uint8_t)(c >> 24), (uint8_t)(c >> 16), (uint8_t)(c >> 8), (uint8_t)c };
    [out appendBytes:cbe length:4];
}

static int cap_write_bgra_png(const char *path, const uint8_t *bgra, uint32_t w, uint32_t h, size_t bpr)
{
    if (!bgra || !w || !h) return 0;
    size_t row_bytes = (size_t)w * 3 + 1;
    size_t raw_len = row_bytes * (size_t)h;
    uint8_t *raw = malloc(raw_len);
    if (!raw) return 0;
    for (uint32_t y = 0; y < h; y++) {
        uint8_t *dst = raw + (size_t)y * row_bytes;
        const uint8_t *src = bgra + (size_t)y * bpr;
        dst[0] = 0; // PNG filter: None
        dst++;
        for (uint32_t x = 0; x < w; x++) {
            dst[x * 3 + 0] = src[x * 4 + 2];
            dst[x * 3 + 1] = src[x * 4 + 1];
            dst[x * 3 + 2] = src[x * 4 + 0];
        }
    }
    uLongf comp_cap = compressBound((uLong)raw_len);
    uint8_t *comp = malloc(comp_cap);
    if (!comp) { free(raw); return 0; }
    int zrc = compress2(comp, &comp_cap, raw, (uLong)raw_len, 3);
    free(raw);
    if (zrc != Z_OK) { free(comp); return 0; }

    NSMutableData *png = [NSMutableData dataWithCapacity:comp_cap + 64];
    static const uint8_t sig[8] = { 0x89, 'P', 'N', 'G', 0x0d, 0x0a, 0x1a, 0x0a };
    [png appendBytes:sig length:8];
    uint8_t ihdr[13] = {
        (uint8_t)(w >> 24), (uint8_t)(w >> 16), (uint8_t)(w >> 8), (uint8_t)w,
        (uint8_t)(h >> 24), (uint8_t)(h >> 16), (uint8_t)(h >> 8), (uint8_t)h,
        8, 2, 0, 0, 0
    };
    png_append_chunk(png, "IHDR", ihdr, 13);
    png_append_chunk(png, "IDAT", comp, (uint32_t)comp_cap);
    png_append_chunk(png, "IEND", NULL, 0);
    free(comp);

    NSString *dst_path = [NSString stringWithUTF8String:path];
    NSString *tmp_path = [NSString stringWithFormat:@"%@.tmp.%d", dst_path, (int)getpid()];
    BOOL ok = [png writeToFile:tmp_path atomically:NO];
    if (ok) {
        if (rename(tmp_path.UTF8String, path) != 0) { unlink(tmp_path.UTF8String); return 0; }
        return 1;
    }
    unlink(tmp_path.UTF8String);
    return 0;
}

static id<MTLTexture> cap_ensure_texture(u64 w, u64 h)
{
    if (cap_tex && cap_tex_w == w && cap_tex_h == h) return cap_tex;
    MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatBGRA8Unorm
                                                                                  width:(NSUInteger)w
                                                                                 height:(NSUInteger)h
                                                                              mipmapped:NO];
    td.storageMode = MTLStorageModePrivate;
    td.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
    td.hazardTrackingMode = MTLHazardTrackingModeTracked;
    cap_tex = [device newTextureWithDescriptor:td];
    cap_tex_w = cap_tex ? w : 0;
    cap_tex_h = cap_tex ? h : 0;
    return cap_tex;
}

// ============================================================================
// Opt-in Apple MetalFX upscaling (`VICTORY_METALFX=spatial|temporal`, off by default).
//   - `VICTORY_METALFX=spatial`: upscales the 3D world plane in `present()` using
//     `MTLFXSpatialScaler` before compositing the crisp native-res UI overlay on top.
//   - `VICTORY_METALFX_COLOR=perceptual|linear|hdr`: spatial color processing mode.
//   - `VICTORY_METALFX_OUTPUT=WxH`: use a fixed spatial output drawable size.
//   - `VICTORY_METALFX_TRACE=1`: report the first successfully encoded and completed spatial frame.
//   - `K_METALFX_UPSCALE`: stream opcode for explicit spatial or `MTLFXTemporalScaler`
//     passes (color + depth + motion vectors + jitter + optional reactive mask).
// ============================================================================
static int mfx_mode;        // 0=off, 1=spatial, 2=temporal
static int mfx_color_mode;  // 0=perceptual, 1=linear, 2=hdr
static int mfx_spatial_ok;
static int mfx_temporal_ok;
static int mfx_fg_enabled;  // VICTORY_METALFX_FG=1 (opt-in)
static int mfx_fg_ok;
static int mfx_fg_mtl4_ok;
static int mfx_trace;
static _Atomic int mfx_traced_success;
// Opt-in one-frame render-target & MetalFX candidate inspector (`VICTORY_METAL_INSPECT_FRAME=N`).
static u64 inspect_frame;
static u64 inspect_cur_frame = 1;
static u64 inspect_pass_seq;

static const char *inspect_fmt_name(MTLPixelFormat fmt)
{
    switch ((u64)fmt) {
    case 10: return "R8Unorm";
    case 25: return "R16F";
    case 55: return "R32F";
    case 60: return "RG16Unorm";
    case 62: return "RG16Snorm";
    case 65: return "RG16F";
    case 70: return "RGBA8";
    case 71: return "RGBA8_sRGB";
    case 80: return "BGRA8";
    case 81: return "BGRA8_sRGB";
    case 90: return "RGB10A2";
    case 92: return "RG11B10F";
    case 93: return "RGB9E5";
    case 105: return "RG32F";
    case 115: return "RGBA16F";
    case 125: return "RGBA32F";
    case 250: return "D16";
    case 252: return "D32F";
    case 260: return "D32FS8";
    default: return "fmt";
    }
}

static const char *inspect_candidate_tag(MTLPixelFormat fmt, NSUInteger w, NSUInteger h, int is_depth)
{
    if (w < 320 || h < 180) return "";
    if (is_depth || fmt == MTLPixelFormatDepth32Float || fmt == MTLPixelFormatDepth32Float_Stencil8
        || fmt == MTLPixelFormatDepth16Unorm || fmt == MTLPixelFormatR32Float)
        return " [DEPTH]";
    if (fmt == MTLPixelFormatRG16Float || fmt == MTLPixelFormatRG32Float
        || fmt == MTLPixelFormatRG16Snorm || fmt == MTLPixelFormatRG16Unorm)
        return " [MOTION_VEC]";
    if (fmt == MTLPixelFormatRGBA16Float || fmt == MTLPixelFormatRG11B10Float || fmt == MTLPixelFormatRGB10A2Unorm)
        return " [COLOR_HDR]";
    if (fmt == MTLPixelFormatBGRA8Unorm || fmt == MTLPixelFormatBGRA8Unorm_sRGB
        || fmt == MTLPixelFormatRGBA8Unorm || fmt == MTLPixelFormatRGBA8Unorm_sRGB)
        return " [COLOR_LDR]";
    return "";
}

struct mfx_scaler_entry {
    int used;
    uint32_t mode; // 0=spatial, 1=temporal
    u64 color_fmt, depth_fmt, motion_fmt, reactive_fmt, output_fmt;
    u64 in_w, in_h, out_w, out_h;
    u64 desc_flags; // spatial: color_mode; temporal: bit0=auto_exp, bit1=sync_init, bit2=dyn_res, bit3=reactive
    u64 last_use;
    __strong id<MTLFXSpatialScaler> spatial;
    __strong id<MTLFXTemporalScaler> temporal;
};
#define MFX_SCALER_CACHE_CAP 8
static struct mfx_scaler_entry mfx_cache[MFX_SCALER_CACHE_CAP];

struct mfx_fg_entry {
    int used;
    u64 color_fmt, depth_fmt, motion_fmt, ui_fmt, output_fmt;
    u64 in_w, in_h, out_w, out_h;
    u64 last_use;
    __strong id interp; // id<MTLFXFrameInterpolator> on macOS 26+
};
#define MFX_FG_CACHE_CAP 4
static struct mfx_fg_entry mfx_fg_cache[MFX_FG_CACHE_CAP];
static u64 mfx_use_clock;
static id<MTLTexture> mfx_present_out;
static u64 mfx_present_out_w, mfx_present_out_h, mfx_present_out_fmt, mfx_present_out_usage;
static id<MTLTexture> mfx_present_in;
static u64 mfx_present_in_w, mfx_present_in_h, mfx_present_in_fmt, mfx_present_in_usage;

static void mfx_init(void)
{
    if ([MTLFXSpatialScalerDescriptor class])
        mfx_spatial_ok = [MTLFXSpatialScalerDescriptor supportsDevice:device] ? 1 : 0;
    if ([MTLFXTemporalScalerDescriptor class])
        mfx_temporal_ok = [MTLFXTemporalScalerDescriptor supportsDevice:device] ? 1 : 0;
    if (@available(macOS 26.0, *)) {
        if ([MTLFXFrameInterpolatorDescriptor class]) {
            mfx_fg_ok = [MTLFXFrameInterpolatorDescriptor supportsDevice:device] ? 1 : 0;
            mfx_fg_mtl4_ok = [MTLFXFrameInterpolatorDescriptor supportsMetal4FX:device] ? 1 : 0;
        }
    }
    const char *raw = getenv("VICTORY_METALFX");
    if (raw && raw[0]) {
        if (strcasecmp(raw, "spatial") == 0 || strcmp(raw, "1") == 0) {
            mfx_mode = mfx_spatial_ok ? 1 : 0;
            if (!mfx_spatial_ok)
                fprintf(stderr, "victory_metal: VICTORY_METALFX=spatial requested but device lacks MTLFXSpatialScaler\n");
        } else if (strcasecmp(raw, "temporal") == 0) {
            mfx_mode = mfx_temporal_ok ? 2 : 0;
            if (!mfx_temporal_ok)
                fprintf(stderr, "victory_metal: VICTORY_METALFX=temporal requested but device lacks MTLFXTemporalScaler\n");
        }
    }
    const char *fg = getenv("VICTORY_METALFX_FG");
    if (fg && fg[0] && strcmp(fg, "0") != 0 && strcasecmp(fg, "false") != 0 && strcasecmp(fg, "off") != 0) {
        if (mfx_fg_ok) {
            mfx_fg_enabled = 1;
            fprintf(stderr, "victory_metal: MetalFX Frame Interpolation enabled (fg=1, metal4fx=%d)\n", mfx_fg_mtl4_ok);
        } else {
            fprintf(stderr, "victory_metal: VICTORY_METALFX_FG=1 requested but MTLFXFrameInterpolator is unavailable on this OS/GPU; falling back cleanly\n");
        }
    }
    const char *cm = getenv("VICTORY_METALFX_COLOR");
    if (cm && cm[0]) {
        if (strcasecmp(cm, "linear") == 0) mfx_color_mode = 1;
        else if (strcasecmp(cm, "hdr") == 0) mfx_color_mode = 2;
        else mfx_color_mode = 0;
    }
    if (mfx_mode > 0) {
        fprintf(stderr, "victory_metal: MetalFX enabled (mode=%s, color=%s, spatial=%d, temporal=%d, fg=%d, metal4fx=%d)\n",
                mfx_mode == 1 ? "spatial" : "temporal",
                mfx_color_mode == 1 ? "linear" : (mfx_color_mode == 2 ? "hdr" : "perceptual"),
                mfx_spatial_ok, mfx_temporal_ok, mfx_fg_ok, mfx_fg_mtl4_ok);
    }
    const char *output = getenv("VICTORY_METALFX_OUTPUT");
    if (mfx_mode == 1 && output && output[0]) {
        unsigned w, h;
        char trailing;
        if (sscanf(output, "%ux%u%c", &w, &h, &trailing) == 2 &&
            w > 0 && h > 0 && w <= 4096 && h <= 4096) {
            mfx_drawable_size = CGSizeMake(w, h);
            fprintf(stderr, "victory_metal: fixed MetalFX drawable %ux%u\n", w, h);
        } else {
            fprintf(stderr, "victory_metal: VICTORY_METALFX_OUTPUT expects WxH, up to 4096 per side\n");
        }
    }
    const char *trace = getenv("VICTORY_METALFX_TRACE");
    mfx_trace = trace && strcmp(trace, "1") == 0;
    const char *ins = getenv("VICTORY_METAL_INSPECT_FRAME");
    if (ins && ins[0]) {
        long long n = atoll(ins);
        if (n >= 1) {
            inspect_frame = (u64)n;
            fprintf(stderr, "victory_metal: one-frame target inspector armed for frame %llu\n", inspect_frame);
        }
    }
}

static id<MTLFXSpatialScaler> mfx_get_spatial_scaler(
    MTLPixelFormat color_fmt, MTLPixelFormat output_fmt,
    NSUInteger in_w, NSUInteger in_h, NSUInteger out_w, NSUInteger out_h,
    int color_mode)
{
    if (!mfx_spatial_ok || !in_w || !in_h || !out_w || !out_h) return nil;
    u64 df = (u64)(color_mode & 3);
    int victim = 0;
    u64 oldest = ~0ull;
    for (int i = 0; i < MFX_SCALER_CACHE_CAP; i++) {
        struct mfx_scaler_entry *e = &mfx_cache[i];
        if (e->used && e->mode == 0 && e->color_fmt == (u64)color_fmt && e->output_fmt == (u64)output_fmt
            && e->in_w == (u64)in_w && e->in_h == (u64)in_h
            && e->out_w == (u64)out_w && e->out_h == (u64)out_h
            && e->desc_flags == df && e->spatial) {
            e->last_use = ++mfx_use_clock;
            return e->spatial;
        }
        if (!e->used) { victim = i; oldest = 0; }
        else if (e->last_use < oldest) { oldest = e->last_use; victim = i; }
    }
    MTLFXSpatialScalerDescriptor *d = [MTLFXSpatialScalerDescriptor new];
    d.colorTextureFormat = color_fmt;
    d.outputTextureFormat = output_fmt;
    d.inputWidth = in_w;
    d.inputHeight = in_h;
    d.outputWidth = out_w;
    d.outputHeight = out_h;
    d.colorProcessingMode = (color_mode == 1) ? MTLFXSpatialScalerColorProcessingModeLinear
                          : (color_mode == 2) ? MTLFXSpatialScalerColorProcessingModeHDR
                                              : MTLFXSpatialScalerColorProcessingModePerceptual;
    id<MTLFXSpatialScaler> sc = [d newSpatialScalerWithDevice:device];
    if (!sc) {
        static _Atomic u64 sp_fail;
        if (atomic_fetch_add(&sp_fail, 1) < 4)
            fprintf(stderr, "victory_metal: MTLFXSpatialScaler creation failed (%lux%lu fmt=%lu -> %lux%lu fmt=%lu)\n",
                    (unsigned long)in_w, (unsigned long)in_h, (unsigned long)color_fmt,
                    (unsigned long)out_w, (unsigned long)out_h, (unsigned long)output_fmt);
        return nil;
    }
    struct mfx_scaler_entry *slot = &mfx_cache[victim];
    slot->used = 1;
    slot->mode = 0;
    slot->color_fmt = (u64)color_fmt;
    slot->depth_fmt = 0;
    slot->motion_fmt = 0;
    slot->reactive_fmt = 0;
    slot->output_fmt = (u64)output_fmt;
    slot->in_w = (u64)in_w;
    slot->in_h = (u64)in_h;
    slot->out_w = (u64)out_w;
    slot->out_h = (u64)out_h;
    slot->desc_flags = df;
    slot->last_use = ++mfx_use_clock;
    slot->spatial = sc;
    slot->temporal = nil;
    return sc;
}

static id<MTLFXTemporalScaler> mfx_get_temporal_scaler(
    MTLPixelFormat color_fmt, MTLPixelFormat depth_fmt, MTLPixelFormat motion_fmt,
    MTLPixelFormat reactive_fmt, MTLPixelFormat output_fmt,
    NSUInteger in_w, NSUInteger in_h, NSUInteger out_w, NSUInteger out_h,
    int auto_exp, int sync_init, int dyn_res)
{
    if (!mfx_temporal_ok || !in_w || !in_h || !out_w || !out_h) return nil;
    u64 df = (auto_exp ? 1ull : 0ull) | (sync_init ? 2ull : 0ull) | (dyn_res ? 4ull : 0ull)
           | (reactive_fmt != MTLPixelFormatInvalid ? 8ull : 0ull);
    int victim = 0;
    u64 oldest = ~0ull;
    for (int i = 0; i < MFX_SCALER_CACHE_CAP; i++) {
        struct mfx_scaler_entry *e = &mfx_cache[i];
        if (e->used && e->mode == 1 && e->color_fmt == (u64)color_fmt
            && e->depth_fmt == (u64)depth_fmt && e->motion_fmt == (u64)motion_fmt
            && e->reactive_fmt == (u64)reactive_fmt && e->output_fmt == (u64)output_fmt
            && e->in_w == (u64)in_w && e->in_h == (u64)in_h
            && e->out_w == (u64)out_w && e->out_h == (u64)out_h
            && e->desc_flags == df && e->temporal) {
            e->last_use = ++mfx_use_clock;
            return e->temporal;
        }
        if (!e->used) { victim = i; oldest = 0; }
        else if (e->last_use < oldest) { oldest = e->last_use; victim = i; }
    }
    MTLFXTemporalScalerDescriptor *d = [MTLFXTemporalScalerDescriptor new];
    d.colorTextureFormat = color_fmt;
    d.depthTextureFormat = depth_fmt;
    d.motionTextureFormat = motion_fmt;
    d.outputTextureFormat = output_fmt;
    d.inputWidth = in_w;
    d.inputHeight = in_h;
    d.outputWidth = out_w;
    d.outputHeight = out_h;
    d.autoExposureEnabled = auto_exp ? YES : NO;
    d.requiresSynchronousInitialization = sync_init ? YES : NO;
    if (dyn_res) {
        d.inputContentPropertiesEnabled = YES;
        d.inputContentMinScale = [MTLFXTemporalScalerDescriptor supportedInputContentMinScaleForDevice:device];
        d.inputContentMaxScale = [MTLFXTemporalScalerDescriptor supportedInputContentMaxScaleForDevice:device];
    }
    if (reactive_fmt != MTLPixelFormatInvalid) {
        d.reactiveMaskTextureEnabled = YES;
        d.reactiveMaskTextureFormat = reactive_fmt;
    }
    id<MTLFXTemporalScaler> sc = [d newTemporalScalerWithDevice:device];
    if (!sc) {
        static _Atomic u64 tp_fail;
        if (atomic_fetch_add(&tp_fail, 1) < 4)
            fprintf(stderr, "victory_metal: MTLFXTemporalScaler creation failed (%lux%lu c=%lu d=%lu mv=%lu -> %lux%lu o=%lu)\n",
                    (unsigned long)in_w, (unsigned long)in_h, (unsigned long)color_fmt,
                    (unsigned long)depth_fmt, (unsigned long)motion_fmt,
                    (unsigned long)out_w, (unsigned long)out_h, (unsigned long)output_fmt);
        return nil;
    }
    struct mfx_scaler_entry *slot = &mfx_cache[victim];
    slot->used = 1;
    slot->mode = 1;
    slot->color_fmt = (u64)color_fmt;
    slot->depth_fmt = (u64)depth_fmt;
    slot->motion_fmt = (u64)motion_fmt;
    slot->reactive_fmt = (u64)reactive_fmt;
    slot->output_fmt = (u64)output_fmt;
    slot->in_w = (u64)in_w;
    slot->in_h = (u64)in_h;
    slot->out_w = (u64)out_w;
    slot->out_h = (u64)out_h;
    slot->desc_flags = df;
    slot->last_use = ++mfx_use_clock;
    slot->spatial = nil;
    slot->temporal = sc;
    return sc;
}

static id<MTLTexture> mfx_ensure_private_tex(
    __strong id<MTLTexture> *slot, u64 *sw, u64 *sh, u64 *sfmt, u64 *susage,
    u64 w, u64 h, MTLPixelFormat fmt, MTLTextureUsage usage)
{
    if (*slot && *sw == w && *sh == h && *sfmt == (u64)fmt && (*susage & usage) == usage)
        return *slot;
    MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:fmt
                                                                                  width:(NSUInteger)w
                                                                                 height:(NSUInteger)h
                                                                              mipmapped:NO];
    td.storageMode = MTLStorageModePrivate;
    td.usage = usage;
    td.hazardTrackingMode = MTLHazardTrackingModeUntracked;
    id<MTLTexture> t = [device newTextureWithDescriptor:td];
    if (!t) return nil;
    make_resident(t);
    *slot = t;
    *sw = w;
    *sh = h;
    *sfmt = (u64)fmt;
    *susage = (u64)usage;
    return t;
}

API_AVAILABLE(macos(26.0))
static id<MTLFXFrameInterpolator> mfx_get_frame_interpolator(
    MTLPixelFormat color_fmt, MTLPixelFormat depth_fmt, MTLPixelFormat motion_fmt,
    MTLPixelFormat ui_fmt, MTLPixelFormat output_fmt,
    NSUInteger in_w, NSUInteger in_h, NSUInteger out_w, NSUInteger out_h)
{
    if (!mfx_fg_ok || !in_w || !in_h || !out_w || !out_h) return nil;
    int victim = 0;
    u64 oldest = ~0ull;
    for (int i = 0; i < MFX_FG_CACHE_CAP; i++) {
        struct mfx_fg_entry *e = &mfx_fg_cache[i];
        if (e->used && e->color_fmt == (u64)color_fmt && e->depth_fmt == (u64)depth_fmt
            && e->motion_fmt == (u64)motion_fmt && e->ui_fmt == (u64)ui_fmt
            && e->output_fmt == (u64)output_fmt
            && e->in_w == (u64)in_w && e->in_h == (u64)in_h
            && e->out_w == (u64)out_w && e->out_h == (u64)out_h && e->interp) {
            e->last_use = ++mfx_use_clock;
            return (id<MTLFXFrameInterpolator>)e->interp;
        }
        if (!e->used) { victim = i; oldest = 0; }
        else if (e->last_use < oldest) { oldest = e->last_use; victim = i; }
    }
    MTLFXFrameInterpolatorDescriptor *d = [MTLFXFrameInterpolatorDescriptor new];
    d.colorTextureFormat = color_fmt;
    d.outputTextureFormat = output_fmt;
    d.depthTextureFormat = depth_fmt;
    d.motionTextureFormat = motion_fmt;
    if (ui_fmt != MTLPixelFormatInvalid) d.uiTextureFormat = ui_fmt;
    d.inputWidth = in_w;
    d.inputHeight = in_h;
    d.outputWidth = out_w;
    d.outputHeight = out_h;
    id<MTLFXFrameInterpolator> fg = [d newFrameInterpolatorWithDevice:device];
    if (!fg) {
        static _Atomic u64 fg_fail;
        if (atomic_fetch_add(&fg_fail, 1) < 4)
            fprintf(stderr, "victory_metal: MTLFXFrameInterpolator creation failed (%lux%lu c=%lu d=%lu mv=%lu ui=%lu -> %lux%lu o=%lu)\n",
                    (unsigned long)in_w, (unsigned long)in_h, (unsigned long)color_fmt,
                    (unsigned long)depth_fmt, (unsigned long)motion_fmt, (unsigned long)ui_fmt,
                    (unsigned long)out_w, (unsigned long)out_h, (unsigned long)output_fmt);
        return nil;
    }
    struct mfx_fg_entry *slot = &mfx_fg_cache[victim];
    slot->used = 1;
    slot->color_fmt = (u64)color_fmt;
    slot->depth_fmt = (u64)depth_fmt;
    slot->motion_fmt = (u64)motion_fmt;
    slot->ui_fmt = (u64)ui_fmt;
    slot->output_fmt = (u64)output_fmt;
    slot->in_w = (u64)in_w;
    slot->in_h = (u64)in_h;
    slot->out_w = (u64)out_w;
    slot->out_h = (u64)out_h;
    slot->last_use = ++mfx_use_clock;
    slot->interp = fg;
    return fg;
}

// Opt-in hardware ray tracing prototype via Apple MTLAccelerationStructure +
// MSL 3.2 metal::raytracing::intersector<triangle_data, instancing> (AGE-21).
// Enable via VICTORY_METAL_RT=1 (direct bridge API is always available when
// device.supportsRaytracing is true).
static int rt_supported = 0;
static int rt_enabled = 0;
static id<MTLComputePipelineState> rt_trace_pso;
static os_unfair_lock rt_lock = OS_UNFAIR_LOCK_INIT;
static NSMutableDictionary<NSNumber *, NSArray<id<MTLAccelerationStructure>> *> *rt_tlas_blases;

static void rt_init(void)
{
    rt_supported = (device && device.supportsRaytracing) ? 1 : 0;
    const char *env = getenv("VICTORY_METAL_RT");
    rt_enabled = (env && env[0] && env[0] != '0') ? 1 : 0;
    rt_tlas_blases = [NSMutableDictionary new];
    if (rt_enabled) {
        fprintf(stderr, "victory_metal: hardware ray tracing enabled (supportsRaytracing=%d)\n", rt_supported);
    }
}

static void rt_remember_tlas(u64 handle, NSArray<id<MTLAccelerationStructure>> *blases)
{
    if (!handle || !blases) return;
    os_unfair_lock_lock(&rt_lock);
    if (!rt_tlas_blases) rt_tlas_blases = [NSMutableDictionary new];
    rt_tlas_blases[@(handle)] = [blases copy];
    os_unfair_lock_unlock(&rt_lock);
}

static NSArray<id<MTLAccelerationStructure>> *rt_get_tlas_blases(u64 handle)
{
    if (!handle) return nil;
    os_unfair_lock_lock(&rt_lock);
    NSArray<id<MTLAccelerationStructure>> *res = rt_tlas_blases[@(handle)];
    os_unfair_lock_unlock(&rt_lock);
    return res;
}

static void rt_forget_tlas(u64 handle)
{
    if (!handle || !rt_tlas_blases) return;
    os_unfair_lock_lock(&rt_lock);
    [rt_tlas_blases removeObjectForKey:@(handle)];
    os_unfair_lock_unlock(&rt_lock);
}

static NSString *const RT_SOURCE = @
    "#include <metal_stdlib>\n"
    "#include <metal_raytracing>\n"
    "using namespace metal;\n"
    "using namespace metal::raytracing;\n"
    "struct RtRay {\n"
    "    float ox, oy, oz, tmin;\n"
    "    float dx, dy, dz, tmax;\n"
    "};\n"
    "struct RtHit {\n"
    "    float t;\n"
    "    uint inst_id;\n"
    "    uint prim_id;\n"
    "    uint hit;\n"
    "    float bary_u;\n"
    "    float bary_v;\n"
    "    uint pad0;\n"
    "    uint pad1;\n"
    "};\n"
    "struct RtParams {\n"
    "    uint count;\n"
    "    uint mask;\n"
    "    uint any_hit;\n"
    "    uint pad;\n"
    "};\n"
    "kernel void rt_trace_rays(\n"
    "    instance_acceleration_structure tlas [[buffer(0)]],\n"
    "    device const RtRay *rays [[buffer(1)]],\n"
    "    device RtHit *hits [[buffer(2)]],\n"
    "    constant RtParams &p [[buffer(3)]],\n"
    "    uint gid [[thread_position_in_grid]])\n"
    "{\n"
    "    if (gid >= p.count) return;\n"
    "    RtRay r = rays[gid];\n"
    "    ray mr;\n"
    "    mr.origin = float3(r.ox, r.oy, r.oz);\n"
    "    mr.direction = float3(r.dx, r.dy, r.dz);\n"
    "    mr.min_distance = r.tmin;\n"
    "    mr.max_distance = r.tmax;\n"
    "    intersector<triangle_data, instancing> inter;\n"
    "    inter.assume_geometry_type(geometry_type::triangle);\n"
    "    inter.force_opacity(forced_opacity::opaque);\n"
    "    inter.accept_any_intersection(p.any_hit != 0u);\n"
    "    auto res = inter.intersect(mr, tlas, p.mask);\n"
    "    RtHit out;\n"
    "    out.pad0 = 0;\n"
    "    out.pad1 = 0;\n"
    "    if (res.type == intersection_type::triangle) {\n"
    "        out.t = res.distance;\n"
    "        out.inst_id = res.instance_id;\n"
    "        out.prim_id = res.primitive_id;\n"
    "        out.hit = 1u;\n"
    "        out.bary_u = res.triangle_barycentric_coord.x;\n"
    "        out.bary_v = res.triangle_barycentric_coord.y;\n"
    "    } else {\n"
    "        out.t = r.tmax;\n"
    "        out.inst_id = 0xFFFFFFFFu;\n"
    "        out.prim_id = 0xFFFFFFFFu;\n"
    "        out.hit = 0u;\n"
    "        out.bary_u = 0.0f;\n"
    "        out.bary_v = 0.0f;\n"
    "    }\n"
    "    hits[gid] = out;\n"
    "}\n";

static id<MTLComputePipelineState> rt_pipeline(void)
{
    if (!rt_supported) return nil;
    os_unfair_lock_lock(&rt_lock);
    id<MTLComputePipelineState> pso = rt_trace_pso;
    os_unfair_lock_unlock(&rt_lock);
    if (pso) return pso;
    NSError *err = nil;
    MTLCompileOptions *opts = [MTLCompileOptions new];
    opts.languageVersion = MTLLanguageVersion3_2;
    id<MTLLibrary> lib = [device newLibraryWithSource:RT_SOURCE options:opts error:&err];
    if (!lib) {
        fprintf(stderr, "victory_metal: rt shader compile failed: %s\n",
                err.localizedDescription.UTF8String ?: "?");
        return nil;
    }
    id<MTLFunction> fn = [lib newFunctionWithName:@"rt_trace_rays"];
    if (!fn) return nil;
    pso = [device newComputePipelineStateWithFunction:fn error:&err];
    if (!pso) {
        fprintf(stderr, "victory_metal: rt pipeline failed: %s\n",
                err.localizedDescription.UTF8String ?: "?");
        return nil;
    }
    os_unfair_lock_lock(&rt_lock);
    if (!rt_trace_pso) rt_trace_pso = pso;
    pso = rt_trace_pso;
    os_unfair_lock_unlock(&rt_lock);
    return pso;
}

// 3: presents frame `frame`: texture `texture` scaled to the drawable, or a
// clear to a colour that moves with the frame number when it is 0. The
// present is committed behind everything submitted before it. `cpu_ns` is
// the time in this call, `waited_ns` the part of it spent waiting for a
// drawable. Every `refit` frames the drawable size follows the window.
struct present_args { u64 frame, refit, texture, overlay, ok, width, height, cpu_ns, waited_ns; };
static NTSTATUS present(void *p)
{
    struct present_args *a = p;
    @autoreleasepool {
        if (!layer) return 0;
        u64 start = now_ns();
        if (a->refit) fit_layer();
        u64 asked = now_ns();
        id<CAMetalDrawable> drawable = [layer nextDrawable];
        a->waited_ns = now_ns() - asked;
        if (!drawable) {
            a->cpu_ns = now_ns() - start;
            return 0;
        }
        id<MTLTexture> target = drawable.texture;
        MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
        pass.colorAttachments[0].texture = target;
        pass.colorAttachments[0].storeAction = MTLStoreActionStore;
        id<MTLRenderPipelineState> pipeline = a->texture ? make_present_pipeline() : nil;
        if (!pipeline && fps_overlay_enabled()) make_present_pipeline();
        if (pipeline) {
            pass.colorAttachments[0].loadAction = MTLLoadActionDontCare;
        } else {
            double f = (double)(a->frame % 240) / 240.0;
            pass.colorAttachments[0].loadAction = MTLLoadActionClear;
            pass.colorAttachments[0].clearColor = MTLClearColorMake(0.1 + 0.5 * f, 0.25, 0.6 - 0.5 * f, 1.0);
        }
        // Encoded and committed under the submit lock: Metal orders a fence's
        // waits and updates as they are encoded, so a command buffer must
        // be committed in the order its fence waits were encoded, or one
        // waits for an update committed after it and the queue stalls.
        pthread_mutex_lock(&submit_lock);
        id<MTLCounterSampleBuffer> prof_sb = nil;
        struct prof_cb *pcb = NULL;
        if (__builtin_expect(prof_mode > 0, 0)) {
            int sb_slot = -1;
            prof_sb = prof_acquire_sb(&sb_slot);
            u64 fid = prof_frame_id++;
            pcb = prof_cb_new(fid, 1, sb_slot);
            int32_t s0 = -1, s1 = -1, s2 = -1, s3 = -1;
            if (prof_sb && pcb) {
                s0 = 0; s1 = 1; s2 = 2; s3 = 3;
                pcb->sample_count = 4;
                pass.sampleBufferAttachments[0].sampleBuffer = prof_sb;
                pass.sampleBufferAttachments[0].startOfVertexSampleIndex = s0;
                pass.sampleBufferAttachments[0].endOfVertexSampleIndex = s1;
                pass.sampleBufferAttachments[0].startOfFragmentSampleIndex = s2;
                pass.sampleBufferAttachments[0].endOfFragmentSampleIndex = s3;
            }
            if (pcb) {
                char pkey[64];
                snprintf(pkey, sizeof(pkey), "present:%lux%lu", (unsigned long)target.width, (unsigned long)target.height);
                prof_cb_push(pcb, PROF_PRESENT, s0, s1, s2, s3, 1, pkey);
                prof_on_commit(fid, 1);
            } else {
                prof_release_sb(sb_slot);
            }
        }
        id<MTLCommandBuffer> commands = [queue commandBuffer];
        if (__builtin_expect(inspect_frame > 0 && inspect_cur_frame == inspect_frame, 0)) {
            id<MTLTexture> wt = a->texture ? OBJ(a->texture) : nil;
            id<MTLTexture> ot = a->overlay ? OBJ(a->overlay) : nil;
            fprintf(stderr,
                    "victory_metal: inspect[f=%llu PRESENT] drawable=%lux%lu world=%#llx(%lux%lu %s/%lu) overlay=%#llx(%lux%lu %s/%lu) passes=%llu\n",
                    inspect_cur_frame,
                    (unsigned long)target.width, (unsigned long)target.height,
                    a->texture, (unsigned long)(wt ? wt.width : 0), (unsigned long)(wt ? wt.height : 0),
                    wt ? inspect_fmt_name(wt.pixelFormat) : "none", (unsigned long)(wt ? wt.pixelFormat : 0),
                    a->overlay, (unsigned long)(ot ? ot.width : 0), (unsigned long)(ot ? ot.height : 0),
                    ot ? inspect_fmt_name(ot.pixelFormat) : "none", (unsigned long)(ot ? ot.pixelFormat : 0),
                    inspect_pass_seq);
        }
        if (inspect_frame > 0) inspect_cur_frame++;
        // Opt-in MetalFX Spatial Upscaling (`VICTORY_METALFX=spatial`): upscale the 3D world plane
        // to the drawable resolution via MTLFXSpatialScaler before compositing crisp UI overlay on top.
        id<MTLTexture> present_src = a->texture ? OBJ(a->texture) : nil;
        NSUInteger scaled_input_w = 0, scaled_input_h = 0;
        if (__builtin_expect(mfx_mode == 1 && pipeline != nil && present_src != nil, 0)) {
            NSUInteger iw = present_src.width, ih = present_src.height;
            NSUInteger ow = target.width, oh = target.height;
            if (iw > 0 && ih > 0 && ow >= iw && oh >= ih && (ow != iw || oh != ih)) {
                id<MTLFXSpatialScaler> sc = mfx_get_spatial_scaler(
                    present_src.pixelFormat, MTLPixelFormatBGRA8Unorm, iw, ih, ow, oh, mfx_color_mode);
                if (sc) {
                    MTLTextureUsage out_u = MTLTextureUsageShaderRead | MTLTextureUsageRenderTarget | sc.outputTextureUsage;
                    id<MTLTexture> out_t = mfx_ensure_private_tex(
                        &mfx_present_out, &mfx_present_out_w, &mfx_present_out_h,
                        &mfx_present_out_fmt, &mfx_present_out_usage,
                        ow, oh, MTLPixelFormatBGRA8Unorm, out_u);
                    id<MTLTexture> in_t = present_src;
                    if (out_t && (in_t.usage & sc.colorTextureUsage) != sc.colorTextureUsage) {
                        MTLTextureUsage in_u = MTLTextureUsageShaderRead | sc.colorTextureUsage;
                        id<MTLTexture> tmp_in = mfx_ensure_private_tex(
                            &mfx_present_in, &mfx_present_in_w, &mfx_present_in_h,
                            &mfx_present_in_fmt, &mfx_present_in_usage,
                            iw, ih, in_t.pixelFormat, in_u);
                        if (tmp_in) {
                            id<MTLBlitCommandEncoder> mblit = [commands blitCommandEncoder];
                            [mblit waitForFence:fence];
                            [mblit copyFromTexture:in_t sourceSlice:0 sourceLevel:0
                                      sourceOrigin:MTLOriginMake(0, 0, 0) sourceSize:MTLSizeMake(iw, ih, 1)
                                         toTexture:tmp_in destinationSlice:0 destinationLevel:0
                                 destinationOrigin:MTLOriginMake(0, 0, 0)];
                            [mblit updateFence:fence];
                            [mblit endEncoding];
                            in_t = tmp_in;
                        } else {
                            out_t = nil;
                        }
                    }
                    if (out_t) {
                        os_unfair_lock_lock(&residency_lock);
                        if (residency_dirty) { [residency commit]; residency_dirty = 0; }
                        os_unfair_lock_unlock(&residency_lock);
                        sc.colorTexture = in_t;
                        sc.outputTexture = out_t;
                        sc.inputContentWidth = iw;
                        sc.inputContentHeight = ih;
                        sc.fence = fence;
                        [sc encodeToCommandBuffer:commands];
                        if (mfx_trace && !atomic_load(&mfx_traced_success)) {
                            scaled_input_w = iw;
                            scaled_input_h = ih;
                        }
                        sc.colorTexture = nil;
                        sc.outputTexture = nil;
                        present_src = out_t;
                    }
                }
            }
        }
        // Optional HUD-free lossless frame capture (VICTORY_METAL_CAPTURE): composites
        // world (or MetalFX-upscaled world) + UI overlay before the FPS HUD pill is drawn.
        id<MTLBuffer> cap_buf = nil;
        uint32_t cap_w = 0, cap_h = 0;
        size_t cap_bpr = 0;
        u64 cap_frame = a->frame;
        if (__builtin_expect(cap_mode > 0 && pipeline != nil && present_src != nil && cap_wanted(cap_frame), 0)) {
            u64 cw = present_src.width, ch = present_src.height;
            id<MTLTexture> ct = (cw > 0 && ch > 0) ? cap_ensure_texture(cw, ch) : nil;
            if (ct) {
                size_t bpr = ((size_t)cw * 4 + 255) & ~(size_t)255;
                size_t bytes = bpr * (size_t)ch;
                id<MTLBuffer> cb = [device newBufferWithLength:bytes options:MTLResourceStorageModeShared];
                if (cb) {
                    MTLRenderPassDescriptor *cpass = [MTLRenderPassDescriptor renderPassDescriptor];
                    cpass.colorAttachments[0].texture = ct;
                    cpass.colorAttachments[0].loadAction = MTLLoadActionDontCare;
                    cpass.colorAttachments[0].storeAction = MTLStoreActionStore;
                    id<MTLRenderCommandEncoder> cenc = [commands renderCommandEncoderWithDescriptor:cpass];
                    [cenc waitForFence:fence beforeStages:MTLRenderStageFragment];
                    [cenc setRenderPipelineState:pipeline];
                    [cenc setFragmentTexture:present_src atIndex:0];
                    [cenc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
                    if (a->overlay && overlay_pipeline) {
                        [cenc setRenderPipelineState:overlay_pipeline];
                        [cenc setFragmentTexture:OBJ(a->overlay) atIndex:0];
                        [cenc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
                    }
                    [cenc updateFence:fence afterStages:MTLRenderStageFragment];
                    [cenc endEncoding];
                    id<MTLBlitCommandEncoder> cblit = [commands blitCommandEncoder];
                    [cblit copyFromTexture:ct sourceSlice:0 sourceLevel:0
                              sourceOrigin:MTLOriginMake(0, 0, 0) sourceSize:MTLSizeMake(cw, ch, 1)
                                  toBuffer:cb destinationOffset:0
                      destinationBytesPerRow:bpr destinationBytesPerImage:bytes];
                    [cblit endEncoding];
                    cap_buf = cb;
                    cap_w = (uint32_t)cw;
                    cap_h = (uint32_t)ch;
                    cap_bpr = bpr;
                }
            }
        }
        id<MTLRenderCommandEncoder> encoder = [commands renderCommandEncoderWithDescriptor:pass];
        // After every encoder submitted before it, and before the next frame
        // overwrites the presented texture (all untracked).
        [encoder waitForFence:fence beforeStages:MTLRenderStageFragment];
        if (pipeline) {
            [encoder setRenderPipelineState:pipeline];
            [encoder setFragmentTexture:present_src atIndex:0];
            [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
            if (a->overlay && overlay_pipeline) {
                [encoder setRenderPipelineState:overlay_pipeline];
                [encoder setFragmentTexture:OBJ(a->overlay) atIndex:0];
                [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
            }
        }
        if (fps_overlay_enabled() && fps_hud_pipeline) {
            struct fps_hud_uniform hud;
            fill_fps_hud(&hud, (float)target.width, (float)target.height);
            [encoder setRenderPipelineState:fps_hud_pipeline];
            [encoder setVertexBytes:&hud length:sizeof(hud) atIndex:0];
            [encoder setFragmentBytes:&hud length:sizeof(hud) atIndex:0];
            [encoder drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:6];
        }
        [encoder updateFence:fence afterStages:MTLRenderStageFragment];
        [encoder endEncoding];
        NSUInteger scaled_output_w = target.width, scaled_output_h = target.height;
        u64 presented_frame = a->frame;
        [commands addCompletedHandler:^(id<MTLCommandBuffer> done) {
            if (pcb) prof_on_complete(pcb, prof_sb, done);
            if (scaled_input_w && done.status == MTLCommandBufferStatusCompleted &&
                !atomic_exchange(&mfx_traced_success, 1)) {
                fprintf(stderr, "victory_metal: MetalFX spatial completed frame %llu (%lux%lu -> %lux%lu)\n",
                        presented_frame, (unsigned long)scaled_input_w, (unsigned long)scaled_input_h,
                        (unsigned long)scaled_output_w, (unsigned long)scaled_output_h);
            }
            if (cap_buf && done.status == MTLCommandBufferStatusCompleted && cap_write_queue && cap_dir) {
                NSString *out_file = [cap_dir stringByAppendingPathComponent:
                    [NSString stringWithFormat:@"frame-%06llu.png", cap_frame]];
                dispatch_async(cap_write_queue, ^{
                    if (cap_write_bgra_png(out_file.UTF8String, (const uint8_t *)cap_buf.contents, cap_w, cap_h, cap_bpr))
                        atomic_fetch_add(&cap_saved_count, 1);
                });
            }
            if (done.status == MTLCommandBufferStatusError) {
                static _Atomic u64 psaid;
                if (atomic_fetch_add(&psaid, 1) < 4)
                    fprintf(stderr, "victory_metal: present command buffer failed: code %ld, %s\n",
                            (long)done.error.code, done.error.localizedDescription.UTF8String ?: "?");
            }
        }];
        [commands presentDrawable:drawable];
        [commands commit];
        pthread_mutex_unlock(&submit_lock);
        a->width = target.width;
        a->height = target.height;
        a->cpu_ns = now_ns() - start;
        a->ok = 1;
    }
    return 0;
}

// 4: wraps PE memory [va, va + len) as a shared, untracked Metal buffer with
// no copy, and makes it resident. Both ends must be page-aligned.
struct wrap_args { u64 va, len, ok, handle, gpu; };
static NTSTATUS wrap(void *p)
{
    struct wrap_args *a = p;
    @autoreleasepool {
        // Wine implements MEM_WRITE_WATCH by keeping untouched pages at Mach
        // VM_PROT_READ while VirtualQuery reports PAGE_READWRITE (and
        // VirtualProtect(PAGE_READWRITE) leaves VPROT_WRITEWATCH pages
        // VM_PROT_READ). On Apple Silicon, newBufferWithBytesNoCopy maps
        // VM_PROT_READ pages read-only in the GPU MMU, so a GPU write there
        // faults. Lift any writable-max read-only Mach subregions before
        // wrapping so every page receives a read-write GPU mapping.
        mach_vm_address_t cur = (mach_vm_address_t)a->va;
        mach_vm_address_t end = cur + (mach_vm_address_t)a->len;
        natural_t depth = 0;
        while (cur < end) {
            mach_vm_address_t reg_addr = cur;
            mach_vm_size_t reg_size = 0;
            vm_region_submap_info_data_64_t info;
            mach_msg_type_number_t count = VM_REGION_SUBMAP_INFO_COUNT_64;
            kern_return_t kr = mach_vm_region_recurse(mach_task_self(), &reg_addr, &reg_size, &depth,
                                                      (vm_region_recurse_info_t)&info, &count);
            if (kr != KERN_SUCCESS || reg_size == 0) break;
            if (info.is_submap) {
                depth++;
                continue;
            }
            if (reg_addr >= end) break;
            mach_vm_address_t seg_start = reg_addr > cur ? reg_addr : cur;
            mach_vm_address_t seg_end = reg_addr + reg_size;
            if (seg_end > end) seg_end = end;
            if (seg_end <= cur) break;
            if ((info.protection & VM_PROT_READ) && !(info.protection & VM_PROT_WRITE)
                && (info.max_protection & VM_PROT_WRITE)) {
                mach_vm_protect(mach_task_self(), seg_start, seg_end - seg_start, FALSE,
                                info.protection | VM_PROT_WRITE);
            }
            cur = seg_end;
            depth = 0;
        }
        id<MTLBuffer> b = [device newBufferWithBytesNoCopy:(void *)(uintptr_t)a->va length:a->len
                                                    options:MTLResourceStorageModeShared | MTLResourceHazardTrackingModeUntracked
                                                deallocator:nil];
        if (!b) {
            if (atomic_fetch_add(&wrap_refused_total, 1) < 4) say_memory("a refused wrap");
            return 0;
        }
        make_resident(b);
        a->handle = hand_out(b);
        a->gpu = b.gpuAddress;
        a->ok = 1;
    }
    return 0;
}

// 5: releases a handle (any object this library handed out); a buffer or
// texture also leaves the residency set.
static void prune_empty_tex_heaps(void);
struct release_args { u64 handle; };
static NTSTATUS release_handle(void *p)
{
    struct release_args *a = p;
    @autoreleasepool {
        if (__builtin_expect(prof_mode > 0, 0)) prof_label_del(a->handle);
        rt_forget_tlas(a->handle);
        id object = (__bridge_transfer id)(void *)(uintptr_t)a->handle;
        // Heap-backed resources stay resident via their owning MTLHeap and are
        // never added to or removed from the residency set individually.
        int from_heap = [object conformsToProtocol:@protocol(MTLResource)] && [(id<MTLResource>)object heap] != nil;
        if (!from_heap && [object conformsToProtocol:@protocol(MTLAllocation)]) {
            os_unfair_lock_lock(&residency_lock);
            [residency removeAllocation:object];
            residency_dirty = 1;
            os_unfair_lock_unlock(&residency_lock);
        }
        object = nil;
        if (from_heap) {
            static _Atomic u64 heap_releases = 0;
            if ((atomic_fetch_add(&heap_releases, 1) & 63) == 63)
                prune_empty_tex_heaps();
        }
    }
    return 0;
}

// The converter's C API (Apple's Metal shader converter), loaded at run time
// from VICTORY_MSC_LIB. The shader's DXIL container carries its root
// signature, which the converter honours.
typedef struct IRCompiler IRCompiler;
typedef struct IRObject IRObject;
typedef struct IRError IRError;
typedef struct IRMetalLibBinary IRMetalLibBinary;
typedef struct IRShaderReflection IRShaderReflection;
static struct {
    IRCompiler *(*CompilerCreate)(void);
    void (*CompilerDestroy)(IRCompiler *);
    IRObject *(*ObjectCreateFromDXIL)(const uint8_t *, size_t, int);
    IRObject *(*CompileAndLink)(IRCompiler *, const char *, const IRObject *, IRError **);
    int (*ObjectStage)(const IRObject *);
    IRMetalLibBinary *(*LibCreate)(void);
    bool (*ObjectLib)(const IRObject *, int, IRMetalLibBinary *);
    size_t (*LibSize)(const IRMetalLibBinary *);
    size_t (*LibBytes)(const IRMetalLibBinary *, uint8_t *);
    void (*LibDestroy)(IRMetalLibBinary *);
    uint32_t (*ErrorCode)(const IRError *);
    void (*ErrorDestroy)(IRError *);
    IRShaderReflection *(*ReflCreate)(void);
    bool (*ObjectRefl)(const IRObject *, int, IRShaderReflection *);
    const char *(*ReflEntry)(const IRShaderReflection *);
    const char *(*ReflJSON)(const IRShaderReflection *);
    void (*ReflReleaseString)(const char *);
    void (*ReflDestroy)(IRShaderReflection *);
    void (*ObjectDestroy)(IRObject *);
    // Geometry emulation; may be missing (then kind 3 pipelines are refused).
    void (*EnableEmulation)(IRCompiler *, bool);
    void (*HasGeometryShader)(IRCompiler *, bool);
    void (*InputTopology)(IRCompiler *, int);
    // Dual-source blending (IRDualSourceBlendingConfiguration); may be missing.
    void (*DualSource)(IRCompiler *, int);
    // The settings D3DMetal makes (`configure`); each may be missing.
    void (*CompatibilityFlags)(IRCompiler *, uint64_t);
    void (*MinimumFamily)(IRCompiler *, int);
    void (*Yield)(IRCompiler *, bool, int, uint16_t, uint16_t);
    void (*GloballyCoherent)(IRCompiler *, bool);
    void (*FP64Emulation)(IRCompiler *, bool);
    void (*FloatToUnorm)(IRCompiler *, bool);
    void (*PayloadReadWA)(IRCompiler *, bool);
    void (*ShaderDetection)(IRCompiler *, bool);
} ir;
static pthread_mutex_t converter_lock = PTHREAD_MUTEX_INITIALIZER;

static int load_converter(char *err, size_t errlen)
{
    pthread_mutex_lock(&converter_lock);
    int ok = ir.CompilerCreate != NULL;
    if (!ok) {
        const char *path = getenv("VICTORY_MSC_LIB");
        void *h = path ? dlopen(path, RTLD_NOW | RTLD_LOCAL) : NULL;
        ok = h != NULL;
        if (!h) snprintf(err, errlen, "dlopen %s: %s", path ? path : "(VICTORY_MSC_LIB unset)", dlerror());
#define SYM(field, name) if (ok && !(*(void **)&ir.field = dlsym(h, name))) { snprintf(err, errlen, "missing %s", name); ok = 0; }
        SYM(CompilerDestroy, "IRCompilerDestroy")
        SYM(ObjectCreateFromDXIL, "IRObjectCreateFromDXIL") SYM(CompileAndLink, "IRCompilerAllocCompileAndLink")
        SYM(ObjectStage, "IRObjectGetMetalIRShaderStage") SYM(LibCreate, "IRMetalLibBinaryCreate")
        SYM(ObjectLib, "IRObjectGetMetalLibBinary") SYM(LibSize, "IRMetalLibGetBytecodeSize")
        SYM(LibBytes, "IRMetalLibGetBytecode") SYM(LibDestroy, "IRMetalLibBinaryDestroy")
        SYM(ErrorCode, "IRErrorGetCode") SYM(ErrorDestroy, "IRErrorDestroy")
        SYM(ReflCreate, "IRShaderReflectionCreate") SYM(ObjectRefl, "IRObjectGetReflection")
        SYM(ReflEntry, "IRShaderReflectionGetEntryPointFunctionName") SYM(ReflDestroy, "IRShaderReflectionDestroy")
        SYM(ReflJSON, "IRShaderReflectionCopyJSONString") SYM(ReflReleaseString, "IRShaderReflectionReleaseString")
        SYM(ObjectDestroy, "IRObjectDestroy")
        if (ok) {
            *(void **)&ir.EnableEmulation = dlsym(h, "IRCompilerEnableGeometryAndTessellationEmulation");
            *(void **)&ir.HasGeometryShader = dlsym(h, "IRCompilerSetHasGeometryShader");
            *(void **)&ir.InputTopology = dlsym(h, "IRCompilerSetInputTopology");
            *(void **)&ir.DualSource = dlsym(h, "IRCompilerSetDualSourceBlendingConfiguration");
            *(void **)&ir.CompatibilityFlags = dlsym(h, "IRCompilerSetCompatibilityFlags");
            *(void **)&ir.MinimumFamily = dlsym(h, "IRCompilerSetMinimumGPUFamily");
            // C++ entries of the converter D3DMetal ships, by their mangled names.
            *(void **)&ir.Yield = dlsym(h, "_Z21IRCompilerEnableYieldP10IRCompilerb17DXIL2AIRYieldModett");
            *(void **)&ir.GloballyCoherent = dlsym(h, "_Z33IRCompilerSupportGloballyCoherentP10IRCompilerb");
            *(void **)&ir.FP64Emulation = dlsym(h, "_Z29IRCompilerEnableFP64EmulationP10IRCompilerb");
            *(void **)&ir.FloatToUnorm = dlsym(h, "_Z27IRCompilerPatchFloatToUnormP10IRCompilerb");
            *(void **)&ir.PayloadReadWA = dlsym(h, "_Z32IRCompilerEnableGOSPayloadReadWAP10IRCompilerb");
            *(void **)&ir.ShaderDetection = dlsym(h, "_Z31IRCompilerEnableShaderDetectionP10IRCompilerb");
        }
        // Last: the other calls test this one to know the table is whole.
        SYM(CompilerCreate, "IRCompilerCreate")
#undef SYM
    }
    pthread_mutex_unlock(&converter_lock);
    return ok;
}

// Configure the shader converter with bounds checks, loop yield on Apple 9/10,
// globally coherent views, FP64 emulation, and family workarounds for the
// highest GPU family supported by the device (up to Apple 10).
static void configure(IRCompiler *compiler)
{
    int family = gpu_family;
    int yield = (family == 1009 || family == 1010);
    // Bounds check 1, positions inf to NaN 2, minimum LOD clamp 4, LOD bias 8
    // (below Apple 10), position invariance 16, sample NaN to zero 32 (below
    // Apple 10), D3DMetal's 0x80 and 0x100 (below Apple 10), and 0x600.
    uint64_t flags = 1 | 2 | 4 | 16 | 0x80 | 0x600;
    if (family < 1010) flags |= 8 | 32 | 0x100;
    if (ir.CompatibilityFlags) ir.CompatibilityFlags(compiler, flags);
    if (ir.MinimumFamily) ir.MinimumFamily(compiler, family);
    if (ir.Yield) ir.Yield(compiler, yield, yield ? 3 : 0, yield ? 128 : 0, yield ? 2048 : 0);
    if (ir.GloballyCoherent) ir.GloballyCoherent(compiler, 1);
    if (ir.FP64Emulation) ir.FP64Emulation(compiler, 1);
    if (ir.FloatToUnorm) ir.FloatToUnorm(compiler, 1);
    if (ir.PayloadReadWA) ir.PayloadReadWA(compiler, 1);
    if (ir.ShaderDetection) ir.ShaderDetection(compiler, family >= 1008);
}

// How convert() takes a program: by itself, or as one of the converter's
// geometry emulation: a vertex program feeding a geometry program (its
// object function) or the geometry program (a mesh function).
enum { PLAIN = 0, EMULATED_VERTEX = 1, EMULATED_GEOMETRY = 2 };

// The attribute index the converter gave vertex input `name` (its
// "vertex_inputs" entry's "index"), or -1 if the program reads no such input.
static long vertex_input_index(NSString *json, const char *name)
{
    const char *text = json.UTF8String;
    const char *start = text ? strstr(text, "\"vertex_inputs\":[") : NULL;
    if (!start) return -1;
    const char *end = strchr(start, ']');
    char key[64];
    snprintf(key, sizeof(key), "\"name\":\"%s\"", name);
    const char *at = strstr(start, key);
    if (!at || (end && at > end)) return -1;
    const char *object = at;
    while (object > start && *object != '{') object--;
    const char *index = strstr(object, "\"index\":");
    return index && index < at ? strtol(index + 8, NULL, 10) : -1;
}

// "name":number in a reflection's text, else `otherwise`.
static long number(NSString *json, const char *name, long otherwise)
{
    const char *text = json.UTF8String;
    char key[96];
    snprintf(key, sizeof(key), "\"%s\":", name);
    const char *at = text ? strstr(text, key) : NULL;
    long value;
    return at && sscanf(at + strlen(key), "%ld", &value) == 1 ? value : otherwise;
}

static NSString *ir_cache_key(u64 dxil, u64 len, int mode, int dual)
{
    CC_SHA256_CTX ctx;
    CC_SHA256_Init(&ctx);
    uint32_t hdr[3] = {(uint32_t)mode, (uint32_t)dual, (uint32_t)gpu_family};
    CC_SHA256_Update(&ctx, hdr, sizeof(hdr));
    CC_SHA256_Update(&ctx, (const void *)(uintptr_t)dxil, (CC_LONG)len);
    unsigned char digest[CC_SHA256_DIGEST_LENGTH];
    CC_SHA256_Final(digest, &ctx);
    char hex[CC_SHA256_DIGEST_LENGTH * 2 + 1];
    static const char d[] = "0123456789abcdef";
    for (int i = 0; i < CC_SHA256_DIGEST_LENGTH; i++) {
        hex[i * 2] = d[digest[i] >> 4];
        hex[i * 2 + 1] = d[digest[i] & 15];
    }
    hex[CC_SHA256_DIGEST_LENGTH * 2] = 0;
    return [NSString stringWithUTF8String:hex];
}

static void on_big_stack(void (^body)(void));

// Converts one DXIL container (carrying its root signature) to a Metal
// function; with `json`, the converter's reflection as text. The emulated
// programs are specialized with the vertex program's output size,
// `*vertex_output` (the vertex program sets it). A pixel program for
// dual-source blending (`dual`) writes its second target as the first
// target's second source. Uses an in-memory and on-disk IR cache; only
// cache misses invoke `libmetalirconverter` (on a big stack).
static id<MTLFunction> convert_as(u64 dxil, u64 len, int mode, long *vertex_output, int dual, char *err, size_t errlen, NSString **json)
{
    static const uint32_t IR_MAGIC = 0x564D4952u; // "VMIR"
    NSString *key = ir_cache_key(dxil, len, mode, dual);
    id<MTLLibrary> library = nil;
    NSString *entry = nil, *reflected = nil;

    // 1. In-memory IR cache lookup.
    os_unfair_lock_lock(&ir_cache_lock);
    NSArray *cached = ir_cache[key];
    os_unfair_lock_unlock(&ir_cache_lock);
    if (cached) {
        library = cached[0];
        entry = cached[1];
        NSString *r = cached[2];
        reflected = r.length ? r : nil;
    }

    // 2. On-disk IR cache lookup.
    NSString *file_path = (!library && ir_cache_dir) ? [ir_cache_dir stringByAppendingPathComponent:[key stringByAppendingString:@".ir"]] : nil;
    if (!library && file_path) {
        NSData *blob = [NSData dataWithContentsOfFile:file_path];
        if (blob.length >= 16) {
            const uint8_t *p = (const uint8_t *)blob.bytes;
            uint32_t h[4];
            memcpy(h, p, 16);
            if (h[0] == IR_MAGIC && (size_t)16 + h[1] + h[2] + h[3] == blob.length && h[1] > 0 && h[3] > 0) {
                NSString *e_str = [[NSString alloc] initWithBytes:p + 16 length:h[1] encoding:NSUTF8StringEncoding];
                NSString *j_str = h[2] ? [[NSString alloc] initWithBytes:p + 16 + h[1] length:h[2] encoding:NSUTF8StringEncoding] : nil;
                dispatch_data_t data = dispatch_data_create(p + 16 + h[1] + h[2], h[3], NULL, DISPATCH_DATA_DESTRUCTOR_DEFAULT);
                NSError *lib_err = nil;
                id<MTLLibrary> lib = [device newLibraryWithData:data error:&lib_err];
                if (lib && e_str) {
                    library = lib;
                    entry = e_str;
                    reflected = j_str;
                    os_unfair_lock_lock(&ir_cache_lock);
                    if (ir_cache_dir && ir_cache.count >= 512) [ir_cache removeAllObjects];
                    ir_cache[key] = @[library, entry, reflected ?: @""];
                    os_unfair_lock_unlock(&ir_cache_lock);
                }
            }
        }
    }

    // 3. Cache miss: run Apple's DXIL-to-Metal-IR converter.
    if (!library) {
        if (!load_converter(err, errlen)) return nil;
        IRCompiler *compiler = ir.CompilerCreate();
        configure(compiler);
        if (dual) {
            if (!ir.DualSource) {
                snprintf(err, errlen, "this converter has no dual-source blending");
                ir.CompilerDestroy(compiler);
                return nil;
            }
            // IRDualSourceBlendingConfigurationForceEnabled.
            ir.DualSource(compiler, 1);
        }
        if (mode != PLAIN) {
            if (!ir.EnableEmulation || !ir.HasGeometryShader || !ir.InputTopology) {
                snprintf(err, errlen, "this converter has no geometry emulation");
                ir.CompilerDestroy(compiler);
                return nil;
            }
            ir.EnableEmulation(compiler, true);
            if (mode == EMULATED_VERTEX) {
                ir.HasGeometryShader(compiler, true);
                // Triangles: the only input the recorder feeds a geometry program.
                ir.InputTopology(compiler, 3);
            }
        }
        IRObject *in = ir.ObjectCreateFromDXIL((const uint8_t *)(uintptr_t)dxil, len, 0);
        __block IRError *e = NULL;
        __block IRObject *out = NULL;
        if (in) {
            on_big_stack(^{
                out = ir.CompileAndLink(compiler, NULL, in, &e);
            });
        }
        if (!out) {
            snprintf(err, errlen, "the converter refused it (error %u)", e ? ir.ErrorCode(e) : 0);
            if (e) ir.ErrorDestroy(e);
            if (in) ir.ObjectDestroy(in);
            ir.CompilerDestroy(compiler);
            return nil;
        }
        int stage = ir.ObjectStage(out);
        IRMetalLibBinary *lib = ir.LibCreate();
        NSMutableData *bytes = nil;
        if (ir.ObjectLib(out, stage, lib)) {
            bytes = [NSMutableData dataWithLength:ir.LibSize(lib)];
            ir.LibBytes(lib, bytes.mutableBytes);
        }
        entry = @"main";
        IRShaderReflection *r = ir.ReflCreate();
        if (ir.ObjectRefl(out, stage, r)) {
            if (ir.ReflEntry(r)) entry = [NSString stringWithUTF8String:ir.ReflEntry(r)];
            // Always capture reflection JSON so cache hits serve any caller needing it.
            const char *text = ir.ReflJSON(r);
            if (text) {
                reflected = [NSString stringWithUTF8String:text];
                ir.ReflReleaseString(text);
            }
        }
        ir.ReflDestroy(r);
        ir.LibDestroy(lib);
        ir.ObjectDestroy(out);
        ir.ObjectDestroy(in);
        ir.CompilerDestroy(compiler);
        if (!bytes) {
            snprintf(err, errlen, "no metallib for stage %d", stage);
            return nil;
        }
        NSError *lib_err = nil;
        dispatch_data_t data = dispatch_data_create(bytes.bytes, bytes.length, NULL, DISPATCH_DATA_DESTRUCTOR_DEFAULT);
        library = [device newLibraryWithData:data error:&lib_err];
        if (!library) {
            snprintf(err, errlen, "newLibraryWithData: %s", lib_err.localizedDescription.UTF8String ?: "?");
            return nil;
        }
        os_unfair_lock_lock(&ir_cache_lock);
        if (ir_cache_dir && ir_cache.count >= 512) [ir_cache removeAllObjects];
        ir_cache[key] = @[library, entry, reflected ?: @""];
        os_unfair_lock_unlock(&ir_cache_lock);
        if (file_path) {
            NSData *e_data = [entry dataUsingEncoding:NSUTF8StringEncoding];
            NSData *j_data = reflected ? [reflected dataUsingEncoding:NSUTF8StringEncoding] : [NSData data];
            uint32_t h[4] = {IR_MAGIC, (uint32_t)e_data.length, (uint32_t)j_data.length, (uint32_t)bytes.length};
            NSMutableData *out_blob = [NSMutableData dataWithCapacity:16 + e_data.length + j_data.length + bytes.length];
            [out_blob appendBytes:h length:16];
            [out_blob appendData:e_data];
            [out_blob appendData:j_data];
            [out_blob appendData:bytes];
            NSString *tmp = [NSString stringWithFormat:@"%@.tmp.%d.%llu", file_path, (int)getpid(), (u64)(uintptr_t)pthread_self()];
            if ([out_blob writeToFile:tmp atomically:NO]) {
                rename(tmp.UTF8String, file_path.UTF8String);
            } else {
                unlink(tmp.UTF8String);
            }
        }
    }

    if (json) *json = reflected;
    NSError *error = nil;
    if (mode == PLAIN) {
        id<MTLFunction> function = [library newFunctionWithName:entry];
        if (!function) snprintf(err, errlen, "no function: %s", error.localizedDescription.UTF8String ?: "");
        return function;
    }
    if (mode == EMULATED_VERTEX) {
        *vertex_output = number(reflected, "vertex_output_size_in_bytes", 0);
        entry = [entry stringByAppendingString:@".dxil_irconverter_object_shader"];
    }
    MTLFunctionConstantValues *constants = [MTLFunctionConstantValues new];
    bool tessellation = false;
    int size = (int)*vertex_output;
    [constants setConstantValue:&tessellation type:MTLDataTypeBool withName:@"tessellationEnabled"];
    [constants setConstantValue:&size type:MTLDataTypeInt withName:@"vertex_shader_output_size_fc"];
    id<MTLFunction> function = [library newFunctionWithName:entry constantValues:constants error:&error];
    if (!function) snprintf(err, errlen, "no %s: %s", entry.UTF8String, error.localizedDescription.UTF8String ?: "");
    return function;
}

static id<MTLFunction> convert(u64 dxil, u64 len, char *err, size_t errlen, NSString **json)
{
    return convert_as(dxil, len, PLAIN, NULL, 0, err, errlen, json);
}

// "name":[x,y,z] in a reflection's text, into `out`.
static void three(NSString *json, const char *name, u64 *out)
{
    const char *text = json.UTF8String;
    char key[64];
    snprintf(key, sizeof(key), "\"%s\":[", name);
    const char *at = text ? strstr(text, key) : NULL;
    unsigned x = 0, y = 0, z = 0;
    if (at && sscanf(at + strlen(key), "%u,%u,%u", &x, &y, &z) == 3) {
        out[0] = x;
        out[1] = y;
        out[2] = z;
    }
}

// Runs `body` on a thread with a 16 MiB stack (the converter recurses
// deeply; the unix-call stack is 1 MiB).
static void *run_block(void *p)
{
    void (^body)(void) = (__bridge void (^)(void))p;
    body();
    return NULL;
}
static void on_big_stack(void (^body)(void))
{
    pthread_attr_t attr;
    pthread_t thread;
    pthread_attr_init(&attr);
    pthread_attr_setstacksize(&attr, 16 << 20);
    if (pthread_create(&thread, &attr, run_block, (__bridge void *)body) == 0) pthread_join(thread, NULL);
    pthread_attr_destroy(&attr);
}

// 6: a compute pipeline from a DXIL container that carries its root
// signature; `threads` is its thread-group size.
struct pipeline_args { u64 kind, dxil, len, ok, handle, threads_x, threads_y, threads_z, convert_us, build_us; char label[48]; char err[256]; };
static int use_binary_archive(void)
{
    static int on = -1;
    if (on < 0) on = !getenv("MTL_SHADER_VALIDATION");
    return on && binary_archive != nil;
}

static NTSTATUS make_pipeline(void *p)
{
    struct pipeline_args *a = p;
    if (a->kind != 0 && a->kind != 100) {
        SAY(a->err, "pipeline kind %llu: use the graphics entry", a->kind);
        return 0;
    }
    @autoreleasepool {
        u64 t = now_ns();
        NSError *error = nil;
        id<MTLFunction> function = nil;
        if (a->kind == 100) {
            // Direct MSL compute shader (`VICTORY_METAL_DIRECT_MSL=1`, AGE-20):
            // compiles UTF-8 MSL source directly via Metal, bypassing DXIL + libmetalirconverter.
            NSString *src = [[NSString alloc] initWithBytes:(const void *)(uintptr_t)a->dxil
                                                     length:(NSUInteger)a->len
                                                   encoding:NSUTF8StringEncoding];
            MTLCompileOptions *opts = [MTLCompileOptions new];
            opts.languageVersion = MTLLanguageVersion3_2;
            id<MTLLibrary> lib = src ? [device newLibraryWithSource:src options:opts error:&error] : nil;
            if (!lib) {
                SAY(a->err, "msl compile: %s", error.localizedDescription.UTF8String ?: "?");
                return 0;
            }
            function = [lib newFunctionWithName:@"cs_main"];
            a->convert_us = (now_ns() - t) / 1000;
            if (!function) {
                SAY(a->err, "msl: missing cs_main entry point");
                return 0;
            }
        } else {
            NSString *json = nil;
            function = convert(a->dxil, a->len, a->err, sizeof(a->err), &json);
            a->convert_us = (now_ns() - t) / 1000;
            if (!function) return 0;
            three(json, "tg_size", &a->threads_x);
        }
        t = now_ns();
        id<MTLComputePipelineState> pipeline = nil;
        if (use_binary_archive()) {
            MTLComputePipelineDescriptor *cd = [MTLComputePipelineDescriptor new];
            cd.computeFunction = function;
            cd.binaryArchives = @[binary_archive];
            pthread_rwlock_rdlock(&archive_lock);
            pipeline = [device newComputePipelineStateWithDescriptor:cd options:MTLPipelineOptionFailOnBinaryArchiveMiss reflection:nil error:nil];
            pthread_rwlock_unlock(&archive_lock);
            if (!pipeline) {
                cd.binaryArchives = nil;
                pipeline = [device newComputePipelineStateWithDescriptor:cd options:MTLPipelineOptionNone reflection:nil error:&error];
                if (pipeline) {
                    pthread_rwlock_wrlock(&archive_lock);
                    [binary_archive addComputePipelineFunctionsWithDescriptor:cd error:nil];
                    pthread_rwlock_unlock(&archive_lock);
                    mark_archive_dirty();
                }
            }
        } else {
            pipeline = [device newComputePipelineStateWithFunction:function error:&error];
        }
        a->build_us = (now_ns() - t) / 1000;
        if (!pipeline) {
            SAY(a->err, "pipeline: %s", error.localizedDescription.UTF8String ?: "?");
            return 0;
        }
        a->handle = hand_out(pipeline);
        if (__builtin_expect(prof_mode > 0, 0)) {
            char lbuf[49];
            memcpy(lbuf, a->label, 48);
            lbuf[48] = 0;
            prof_label_put(a->handle, lbuf, "cs", (const void *)(uintptr_t)a->dxil, (size_t)a->len);
        }
        a->ok = 1;
    }
    return 0;
}

// 12: a render pipeline: kind 1, a vertex and a fragment program; kind 2, a
// mesh and a fragment program (no object stage); kind 3, a vertex, a
// geometry and a fragment program, through the converter's geometry
// emulation (the vertex program as an object function, the geometry
// program as a mesh function). `fragment` may be 0 (depth only). Formats are MTLPixelFormat values; each `blend` word packs
// one target's state: enabled (bit 0), source and destination factors and
// operation for colour (bits 1-5, 6-10, 11-13) and alpha (14-18, 19-23,
// 24-26), and the MTLColorWriteMask (27-30). `topology` is the input
// MTLPrimitiveTopologyClass of a vertex pipeline. `threads` returns a mesh
// program's thread-group size; for kind 3, the vertices an object thread
// group runs (whole triangles whose outputs fit the payload), the input
// triangles a mesh thread group takes and the geometry program's instances.
// A vertex input of an input layout: the converter's name for it (the
// semantic in lower case and its index), MTLVertexFormat, byte offset, the
// title's vertex buffer slot, per instance, instance step rate.
struct vertex_input { char name[40]; u64 format, offset, slot, instanced, step_rate; };
struct graphics_args {
    u64 kind, first, first_len, geometry, geometry_len, fragment, fragment_len;
    u64 colors[8], depth, stencil, samples, alpha_to_coverage, topology, blend[8];
    u64 inputs;
    struct vertex_input input[16];
    u64 ok, handle, threads[3], convert_us, build_us;
    char label[48];
    char err[256];
};
static NTSTATUS make_graphics(void *p)
{
    struct graphics_args *a = p;
    @autoreleasepool {
        u64 t = now_ns();
        NSString *json = nil;
        long vertex_output = 0;
        id<MTLFunction> first = a->kind == 3
            ? convert_as(a->first, a->first_len, EMULATED_VERTEX, &vertex_output, 0, a->err, sizeof(a->err), NULL)
            : convert(a->first, a->first_len, a->err, sizeof(a->err), &json);
        id<MTLFunction> geometry = first && a->kind == 3
            ? convert_as(a->geometry, a->geometry_len, EMULATED_GEOMETRY, &vertex_output, 0, a->err, sizeof(a->err), &json)
            : nil;
        // Dual-source blending: the first target's blending reads the
        // second source (MTLBlendFactorSource1Color to
        // OneMinusSource1Alpha, 15 to 18).
        static const int factors_at[] = {1, 6, 14, 19};
        int dual = 0;
        for (int i = 0; i < 4 && (a->blend[0] & 1); i++) {
            u64 factor = a->blend[0] >> factors_at[i] & 31;
            dual |= factor >= 15 && factor <= 18;
        }
        id<MTLFunction> fragment = first && (a->kind != 3 || geometry) && a->fragment
            ? convert_as(a->fragment, a->fragment_len, PLAIN, NULL, dual, a->err, sizeof(a->err), NULL) : nil;
        a->convert_us = (now_ns() - t) / 1000;
        if (!first || (a->kind == 3 && !geometry) || (a->fragment && !fragment)) return 0;
            t = now_ns();
            NSError *error = nil;
            id<MTLRenderPipelineState> pipeline = nil;
            void (^targets)(MTLRenderPipelineColorAttachmentDescriptorArray *) = ^(MTLRenderPipelineColorAttachmentDescriptorArray *colors) {
                for (int i = 0; i < 8; i++) {
                    if (!a->colors[i]) continue;
                    MTLRenderPipelineColorAttachmentDescriptor *c = colors[i];
                    u64 b = a->blend[i];
                    c.pixelFormat = (MTLPixelFormat)a->colors[i];
                    c.blendingEnabled = b & 1;
                    c.sourceRGBBlendFactor = (MTLBlendFactor)(b >> 1 & 31);
                    c.destinationRGBBlendFactor = (MTLBlendFactor)(b >> 6 & 31);
                    c.rgbBlendOperation = (MTLBlendOperation)(b >> 11 & 7);
                    c.sourceAlphaBlendFactor = (MTLBlendFactor)(b >> 14 & 31);
                    c.destinationAlphaBlendFactor = (MTLBlendFactor)(b >> 19 & 31);
                    c.alphaBlendOperation = (MTLBlendOperation)(b >> 24 & 7);
                    c.writeMask = (MTLColorWriteMask)(b >> 27 & 15);
                }
            };
            if (a->kind == 1) {
                MTLRenderPipelineDescriptor *d = [MTLRenderPipelineDescriptor new];
                d.vertexFunction = first;
                d.fragmentFunction = fragment;
                targets(d.colorAttachments);
                d.depthAttachmentPixelFormat = (MTLPixelFormat)a->depth;
                d.stencilAttachmentPixelFormat = (MTLPixelFormat)a->stencil;
                d.rasterSampleCount = a->samples ? a->samples : 1;
                d.alphaToCoverageEnabled = a->alpha_to_coverage != 0;
                d.inputPrimitiveTopology = (MTLPrimitiveTopologyClass)a->topology;
                // An input layout: Metal's vertex fetch, the converter's
                // stage-in attributes from 11, the title's slot s at buffer
                // 6 + s, strides given with each draw's buffers.
                if (a->inputs) {
                    MTLVertexDescriptor *v = [MTLVertexDescriptor vertexDescriptor];
                    for (u64 i = 0; i < a->inputs && i < 16; i++) {
                        const struct vertex_input *e = &a->input[i];
                        char name[41];
                        memcpy(name, e->name, 40);
                        name[40] = 0;
                        long index = vertex_input_index(json, name);
                        if (index < 0) continue;
                        MTLVertexAttributeDescriptor *at = v.attributes[11 + index];
                        at.format = (MTLVertexFormat)e->format;
                        at.offset = e->offset;
                        at.bufferIndex = 6 + e->slot;
                        MTLVertexBufferLayoutDescriptor *l = v.layouts[6 + e->slot];
                        l.stride = MTLBufferLayoutStrideDynamic;
                        if (!e->instanced) {
                            l.stepFunction = MTLVertexStepFunctionPerVertex;
                        } else if (e->step_rate) {
                            l.stepFunction = MTLVertexStepFunctionPerInstance;
                            l.stepRate = e->step_rate;
                        } else {
                            l.stepFunction = MTLVertexStepFunctionConstant;
                            l.stepRate = 0;
                        }
                    }
                    d.vertexDescriptor = v;
                }
                if (use_binary_archive()) {
                    d.binaryArchives = @[binary_archive];
                    pthread_rwlock_rdlock(&archive_lock);
                    pipeline = [device newRenderPipelineStateWithDescriptor:d options:MTLPipelineOptionFailOnBinaryArchiveMiss reflection:nil error:nil];
                    pthread_rwlock_unlock(&archive_lock);
                    if (!pipeline) {
                        d.binaryArchives = nil;
                        pipeline = [device newRenderPipelineStateWithDescriptor:d error:&error];
                        if (pipeline) {
                            pthread_rwlock_wrlock(&archive_lock);
                            [binary_archive addRenderPipelineFunctionsWithDescriptor:d error:nil];
                            pthread_rwlock_unlock(&archive_lock);
                            mark_archive_dirty();
                        }
                    }
                } else {
                    pipeline = [device newRenderPipelineStateWithDescriptor:d error:&error];
                }
            } else if (a->kind == 2) {
                three(json, "num_threads", a->threads);
                MTLMeshRenderPipelineDescriptor *d = [MTLMeshRenderPipelineDescriptor new];
                d.meshFunction = first;
                d.fragmentFunction = fragment;
                targets(d.colorAttachments);
                d.depthAttachmentPixelFormat = (MTLPixelFormat)a->depth;
                d.stencilAttachmentPixelFormat = (MTLPixelFormat)a->stencil;
                d.rasterSampleCount = a->samples ? a->samples : 1;
                d.alphaToCoverageEnabled = a->alpha_to_coverage != 0;
                u64 threads = a->threads[0] * (a->threads[1] ? a->threads[1] : 1) * (a->threads[2] ? a->threads[2] : 1);
                if (threads) d.maxTotalThreadsPerMeshThreadgroup = threads;
                if (use_binary_archive()) {
                    d.binaryArchives = @[binary_archive];
                    pthread_rwlock_rdlock(&archive_lock);
                    pipeline = [device newRenderPipelineStateWithMeshDescriptor:d options:MTLPipelineOptionFailOnBinaryArchiveMiss reflection:nil error:nil];
                    pthread_rwlock_unlock(&archive_lock);
                    if (!pipeline) {
                        d.binaryArchives = nil;
                        pipeline = [device newRenderPipelineStateWithMeshDescriptor:d options:MTLPipelineOptionNone reflection:nil error:&error];
                        if (pipeline) {
                            pthread_rwlock_wrlock(&archive_lock);
                            [binary_archive addMeshRenderPipelineFunctionsWithDescriptor:d error:nil];
                            pthread_rwlock_unlock(&archive_lock);
                            mark_archive_dirty();
                        }
                    }
                } else {
                    pipeline = [device newRenderPipelineStateWithMeshDescriptor:d options:MTLPipelineOptionNone reflection:nil error:&error];
                }
            } else if (a->kind == 3) {
                long payload = number(json, "max_payload_size_in_bytes", 0);
                long prims = number(json, "max_input_primitives_per_mesh_threadgroup", 0);
                if (vertex_output <= 0 || payload <= 0 || prims <= 0) {
                    SAY(a->err, "geometry emulation sizes: vertex output %ld, payload %ld, primitives %ld", vertex_output, payload, prims);
                    return 0;
                }
                MTLMeshRenderPipelineDescriptor *d = [MTLMeshRenderPipelineDescriptor new];
                d.objectFunction = first;
                d.meshFunction = geometry;
                d.fragmentFunction = fragment;
                targets(d.colorAttachments);
                d.depthAttachmentPixelFormat = (MTLPixelFormat)a->depth;
                d.stencilAttachmentPixelFormat = (MTLPixelFormat)a->stencil;
                d.rasterSampleCount = a->samples ? a->samples : 1;
                d.alphaToCoverageEnabled = a->alpha_to_coverage != 0;
                if (use_binary_archive()) {
                    d.binaryArchives = @[binary_archive];
                    pthread_rwlock_rdlock(&archive_lock);
                    pipeline = [device newRenderPipelineStateWithMeshDescriptor:d options:MTLPipelineOptionFailOnBinaryArchiveMiss reflection:nil error:nil];
                    pthread_rwlock_unlock(&archive_lock);
                    if (!pipeline) {
                        d.binaryArchives = nil;
                        pipeline = [device newRenderPipelineStateWithMeshDescriptor:d options:MTLPipelineOptionNone reflection:nil error:&error];
                        if (pipeline) {
                            pthread_rwlock_wrlock(&archive_lock);
                            [binary_archive addMeshRenderPipelineFunctionsWithDescriptor:d error:nil];
                            pthread_rwlock_unlock(&archive_lock);
                            mark_archive_dirty();
                        }
                    }
                } else {
                    pipeline = [device newRenderPipelineStateWithMeshDescriptor:d options:MTLPipelineOptionNone reflection:nil error:&error];
                }
                // Whole triangles: as many as the payload holds and an
                // object thread group runs.
                long most = pipeline ? (long)pipeline.maxTotalThreadsPerObjectThreadgroup : 0;
                long vertices = payload / vertex_output / 3 * 3;
                if (vertices > most / 3 * 3) vertices = most / 3 * 3;
                if (pipeline && vertices < 3) {
                    SAY(a->err, "geometry emulation: a %ld-byte vertex leaves no triangle in %ld payload bytes", vertex_output, payload);
                    return 0;
                }
                a->threads[0] = (u64)vertices;
                a->threads[1] = (u64)prims;
                a->threads[2] = (u64)number(json, "instance_count", 1);
            } else {
                SAY(a->err, "graphics kind %llu unknown", a->kind);
                return 0;
            }
            a->build_us = (now_ns() - t) / 1000;
            if (!pipeline) {
                SAY(a->err, "pipeline: %s", error.localizedDescription.UTF8String ?: "?");
                return 0;
            }
            a->handle = hand_out(pipeline);
            if (__builtin_expect(prof_mode > 0, 0)) {
                char lbuf[49];
                memcpy(lbuf, a->label, 48);
                lbuf[48] = 0;
                const char *pfx = a->kind == 3 ? "gs" : (a->kind == 2 ? "ms" : "vs");
                prof_label_put(a->handle, lbuf, pfx, (const void *)(uintptr_t)a->first, (size_t)a->first_len);
            }
            a->ok = 1;
        }
    return 0;
}

// 13: a depth-stencil state. Compares are MTLCompareFunction values, the
// stencil operations MTLStencilOperation values (front, then back face:
// fail, depth fail, pass, compare).
struct depth_args { u64 compare, write, stencil, front[4], back[4], read_mask, write_mask, ok, handle; };
static NTSTATUS make_depth(void *p)
{
    struct depth_args *a = p;
    @autoreleasepool {
        MTLDepthStencilDescriptor *d = [MTLDepthStencilDescriptor new];
        d.depthCompareFunction = (MTLCompareFunction)a->compare;
        d.depthWriteEnabled = a->write != 0;
        if (a->stencil) {
            MTLStencilDescriptor *faces[2] = {[MTLStencilDescriptor new], [MTLStencilDescriptor new]};
            const u64 *ops[2] = {a->front, a->back};
            for (int f = 0; f < 2; f++) {
                faces[f].stencilFailureOperation = (MTLStencilOperation)ops[f][0];
                faces[f].depthFailureOperation = (MTLStencilOperation)ops[f][1];
                faces[f].depthStencilPassOperation = (MTLStencilOperation)ops[f][2];
                faces[f].stencilCompareFunction = (MTLCompareFunction)ops[f][3];
                faces[f].readMask = (uint32_t)a->read_mask;
                faces[f].writeMask = (uint32_t)a->write_mask;
            }
            d.frontFaceStencil = faces[0];
            d.backFaceStencil = faces[1];
        }
        id<MTLDepthStencilState> state = [device newDepthStencilStateWithDescriptor:d];
        if (!state) return 0;
        a->handle = hand_out(state);
        a->ok = 1;
    }
    return 0;
}

// The command stream: 64-bit words, each command a header word (kind in
// bits 0-15, its length in words, header included, in bits 16-31) and its
// operands. Kinds (crates/victory-gpu/src/metal/stream.rs keeps the same):
enum {
    K_DISPATCH = 1,  // pipeline, resource heap, sampler heap, tlab address, tlab bytes, groups x y z, threads x y z
    K_BARRIER = 2,   // (nothing): earlier writes are visible to later commands
    K_COPY = 3,      // source buffer, source offset, destination buffer, destination offset, bytes
    K_FILL = 4,      // buffer, offset, bytes, byte value
    K_PASS = 5,      // a render pass: 8 colours (texture, level | slice << 16, load | store << 8,
                     // clear red | green << 32, clear blue | alpha << 32, as float bits), depth
                     // (texture, level | slice << 16, load | store << 8, clear depth bits), stencil
                     // (texture, level | slice << 16, load | store << 8, clear value), width,
                     // height, samples, layers. Load: 0 load, 1 clear, 2 don't care. Store: 0
                     // store, 1 don't care.
    K_END_PASS = 6,  // (nothing)
    K_RENDER_PIPELINE = 7, // pipeline, depth-stencil state (0: none)
    K_RASTER = 8,    // cull, winding, fill, depth bias, slope, clamp (float bits), depth clip mode
    K_VIEWPORTS = 9, // count, then x | y << 32, width | height << 32, near | far << 32 (float bits) each
    K_SCISSORS = 10, // count, then x | y << 32, width | height << 32 each
    K_BLEND_COLOR = 11, // red | green << 32, blue | alpha << 32 (float bits)
    K_STENCIL_REF = 12, // front, back
    K_ARGS = 13,     // stage (0 vertex, 1 fragment, 2 mesh, 3 object), tlab address, tlab bytes, resource heap, sampler heap
    K_DRAW = 14,     // primitive, vertex start, vertex count, instances, base instance
    K_DRAW_INDEXED = 15, // primitive, index count, index type (0 16-bit, 1 32-bit), index buffer,
                     // index offset, instances, base vertex, base instance
    K_DRAW_MESH = 16, // groups x y z, threads per mesh group x y z
    K_UPLOAD = 17,   // buffer, offset, row bytes, image bytes, texture, level, slice, x, y, z, width, height, depth
    K_DOWNLOAD = 18, // texture, level, slice, x, y, z, width, height, depth, buffer, offset, row bytes, image bytes
    K_DRAW_GEOMETRY = 19, // through a kind 3 pipeline: index type (0 none, 1 16-bit, 2 32-bit), index
                     // buffer GPU address, count, instances, first vertex or index, base vertex,
                     // base instance, vertices per object group, triangles per mesh group, instances
                     // of the geometry program
    K_COPY_TEXTURE = 20, // source texture, slice, level, x, y, z, width, height, depth, destination
                     // texture, slice, level, x, y, z
    K_VERTEX_BUFFERS = 22, // count, then per buffer: the title's slot, buffer, offset, stride
    K_INDIRECT = 21, // ExecuteIndirect of one argument: kind (0 draw, 1 indexed draw, 2 dispatch, 3 mesh
                     // dispatch), records buffer, offset, stride, most records, count buffer (0: none),
                     // offset, the most groups in x; then a draw's primitive, an indexed draw's primitive,
                     // index type (0 16-bit, 1 32-bit), index buffer and offset, a dispatch's pipeline,
                     // resource heap, sampler heap, tlab address, tlab bytes, threads x y z, a mesh
                     // dispatch's threads x y z (16 operands in all)
    K_SYNC_DEPTH = 23, // mode (0 u16->d, 1 d->u16, 2 u32->d, 3 d->u32, 4 u8->s, 5 s->u8), src tex, dst tex, w, h
    K_AMBIENT = 24, // pass (0 keep..6 hold), uav tex, srv tex, sky tex, gx, gy, gz, const_ptr, const_len
    K_CLEAR_UAV = 25, // mode (0 buf, 1..9 tex), handle, p2, p3, p4, v0|v1, v2|v3
    K_EXPAND_RECTS_INDIRECT = 26, // slot, src_buf, src_off, stride, max_rects, elems_len, elems...
    K_RESOLVE = 27, // src tex, src_lvl | src_slc<<16, dst tex, dst_lvl | dst_slc<<16, format (0: src), flags (bit0: depth)
    K_DETILE_UPLOAD = 28, // src_buf, src_buf_off, src_bias, src_len, tex, slice_size, mip_off, dst_row, dst_img,
                          // w|rows, depth|row_start, first_slice|pitch, tail_x|tail_y, x_bits|y_bits, z_bits|meta,
                          // mip|slice, ox|oy, oz|sx, sy|sz (19 operands)
    K_METALFX_UPSCALE = 29, // mode_flags, color_tex, depth_tex, motion_tex, reactive_tex, exposure_tex,
                            // output_tex, content_w|h, jitter_x|y, mv_scale_x|y, pre_exposure, reserved (12 operands)
    K_METALFX_INTERPOLATE = 30, // flags, color_tex, prev_color_tex, depth_tex, motion_tex, ui_tex, output_tex,
                                // mv_scale_x|y, jitter_x|y, dt|near, far|fov, aspect, reserved (13 operands)
    K_RT_TRACE = 31, // tlas, ray_buf, ray_off, out_buf, out_off, ray_count, flags (7 operands)
};

// Indirect records are clamped on the GPU before they run, as the D3D12
// path clamps them (src/indirect-clamp.hlsl, the same rules): vertex and
// index counts to 2^24, instances to 2^26 vertex instances, groups to
// 65,535 a dimension (x up to `widest`) and 2^20 a dispatch, mesh
// dispatches one-dimensional, and a budget of 2^27 vertex instances or
// threads per command buffer past which records run empty. Records past
// the count run empty too. The clamped records go to the command buffer's
// scratch, 20 bytes each (a budget word first); indirect draws are clamped
// before their render pass, so that nothing comes between its draws.
static const char *CLAMP_SOURCE =
    "#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "static uint clamped(device const uint *a, device uint *d, uint kind, uint widest, uint vertices) {\n"
    "    if (kind <= 1 || kind >= 4) {\n"
    "        uint indexed = (kind == 1 || kind == 5) ? 1u : 0u;\n"
    "        uint count = min(a[0], 1u << 24);\n"
    "        uint instances = min(a[1], (1u << 26) / max(count, 1u));\n"
    "        d[0] = count; d[1] = instances; d[2] = a[2]; d[3] = a[3]; d[4] = indexed ? a[4] : 0;\n"
    "        if (kind >= 4) {\n"
    "            uint gx = (count && instances && vertices) ? (count + vertices - 1u) / vertices : 0u;\n"
    "            d[5] = gx; d[6] = gx ? instances : 0u; d[7] = gx ? 1u : 0u;\n"
    "        }\n"
    "        return count * instances;\n"
    "    }\n"
    "    uint3 g = uint3(a[0], a[1], a[2]);\n"
    "    if (kind == 2) {\n"
    "        g = uint3(g.x <= widest ? g.x : 65535u, min(g.y, 65535u), min(g.z, 65535u));\n"
    "        if ((g.y != 0 && g.x > (1u << 20) / g.y) || (g.z != 0 && g.x * g.y > (1u << 20) / g.z)) g = uint3(0);\n"
    "    } else {\n"
    "        g = uint3(min(g.x, 65535u), min(g.y, 1u), min(g.z, 1u));\n"
    "    }\n"
    "    d[0] = g.x; d[1] = g.y; d[2] = g.z; d[3] = 0; d[4] = 0;\n"
    "    return g.x * g.y * g.z * (kind == 2 ? 64u : 128u);\n"
    "}\n"
    "struct ClampJob {\n"
    "    ulong in_gpu;\n"
    "    ulong count_gpu;\n"
    "    uint out_off, kind, stride, records, counted, widest, vertices, _pad;\n"
    "};\n"
    "kernel void clamp_batch(device const ClampJob *jobs [[buffer(0)]], device atomic_uint *budget [[buffer(1)]],\n"
    "                        device uchar *dest_base [[buffer(2)]], uint tg [[threadgroup_position_in_grid]],\n"
    "                        uint lane [[thread_index_in_threadgroup]]) {\n"
    "    ClampJob r = jobs[tg];\n"
    "    device const uchar *args = (device const uchar *)r.in_gpu;\n"
    "    device const uint *count = (device const uint *)r.count_gpu;\n"
    "    device uint *dest = (device uint *)(dest_base + r.out_off);\n"
    "    threadgroup uint costs[64];\n"
    "    uint walked = r.counted ? min(r.records, count[0]) : r.records;\n"
    "    uint words = r.kind >= 4 ? 8u : 5u;\n"
    "    for (uint tile = 0; tile < (r.records + 63) / 64; tile++) {\n"
    "        uint record = tile * 64 + lane;\n"
    "        device uint *d = dest + record * words;\n"
    "        uint cost = 0;\n"
    "        if (record < walked) cost = clamped((device const uint *)(args + record * r.stride), d, r.kind, r.widest, r.vertices);\n"
    "        else if (record < r.records) {\n"
    "            for (uint j = 0; j < words; j++) d[j] = 0;\n"
    "        }\n"
    "        costs[lane] = cost;\n"
    "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    "        if (lane == 0 && tile * 64 < walked) {\n"
    "            uint used = atomic_load_explicit(budget, memory_order_relaxed);\n"
    "            uint left = (1u << 27) - min(used, 1u << 27);\n"
    "            uint spent = 0;\n"
    "            for (uint i = 0; i < 64; i++) {\n"
    "                if (costs[i] > left) { costs[i] = 0xffffffffu; left = 0; } else { left -= costs[i]; spent += costs[i]; }\n"
    "            }\n"
    "            if (spent) atomic_fetch_add_explicit(budget, spent, memory_order_relaxed);\n"
    "        }\n"
    "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    "        if (costs[lane] == 0xffffffffu) {\n"
    "            d[0] = 0;\n"
    "            if (r.kind >= 4) { d[5] = 0; d[6] = 0; d[7] = 0; }\n"
    "        }\n"
    "    }\n"
    "}\n";

// Compute kernels that sync a depth/stencil texture with its compute-writable twin
// (matching crates/victory-gpu/src/twin.rs, including the 16-bit 0x37800080 scale).
// Apple Silicon forbids compute `access::write` on depth/stencil pixel formats, so
// twin -> depth/stencil copies go through a scratch buffer + MTLBlitCommandEncoder
// (with `u16_to_f32_buf` converting R16_UINT -> float32 for upgraded D16 -> Depth32Float).
static const char *SYNC_DEPTH_SOURCE =
    "#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "kernel void u16_to_f32_buf(texture2d<uint, access::read> s [[texture(0)]], device float *d [[buffer(0)]], constant uint &stride [[buffer(1)]], uint2 p [[thread_position_in_grid]]) {\n"
    "    if (p.x < s.get_width() && p.y < s.get_height()) d[p.y * stride + p.x] = float(s.read(p).x) * as_type<float>(0x37800080u);\n"
    "}\n"
    "kernel void depth_to_u16(texture2d<float, access::read> s [[texture(0)]], texture2d<uint, access::write> d [[texture(1)]], uint2 p [[thread_position_in_grid]]) {\n"
    "    if (p.x < d.get_width() && p.y < d.get_height()) d.write(uint4(uint(saturate(s.read(p).x) * 65535.0f + 0.5f), 0, 0, 0), p);\n"
    "}\n"
    "kernel void depth_to_u32(texture2d<float, access::read> s [[texture(0)]], texture2d<uint, access::write> d [[texture(1)]], uint2 p [[thread_position_in_grid]]) {\n"
    "    if (p.x < d.get_width() && p.y < d.get_height()) d.write(uint4(as_type<uint>(s.read(p).x), 0, 0, 0), p);\n"
    "}\n"
    "kernel void u8_copy(texture2d<uint, access::read> s [[texture(0)]], texture2d<uint, access::write> d [[texture(1)]], uint2 p [[thread_position_in_grid]]) {\n"
    "    if (p.x < d.get_width() && p.y < d.get_height()) d.write(uint4(s.read(p).x, 0, 0, 0), p);\n"
    "}\n";

static id<MTLComputePipelineState> sync_depth_pipeline(u64 mode)
{
    static id<MTLComputePipelineState> made[4];
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        NSError *e = nil;
        id<MTLLibrary> l = [device newLibraryWithSource:[NSString stringWithUTF8String:SYNC_DEPTH_SOURCE] options:nil error:&e];
        static NSString *names[4] = {@"u16_to_f32_buf", @"depth_to_u16", @"depth_to_u32", @"u8_copy"};
        for (int i = 0; i < 4; i++) {
            id<MTLFunction> f = [l newFunctionWithName:names[i]];
            made[i] = f ? [device newComputePipelineStateWithFunction:f error:&e] : nil;
            if (!made[i]) fprintf(stderr, "victory_metal: sync_depth[%d] failed: %s\n", i, e.localizedDescription.UTF8String ?: "?");
        }
    });
    return mode < 4 ? made[mode] : nil;
}

// Serial-ring pool of private scratch MTLBuffers (never overwritten while in-flight on GPU).
static id<MTLBuffer> acquire_private_scratch(
    __strong id<MTLBuffer> *ring, u64 *serials, int cap_slots,
    u64 bytes, u64 done_serial, int *out_slot)
{
    *out_slot = -1;
    for (int i = 0; i < cap_slots; i++) {
        if (ring[i] && serials[i] <= done_serial && ring[i].length >= bytes) {
            *out_slot = i;
            return ring[i];
        }
    }
    u64 want = (bytes + 65535ull) & ~65535ull;
    if (want < (1ull << 20)) want = 1ull << 20;
    id<MTLBuffer> next = [device newBufferWithLength:want
                                             options:MTLResourceStorageModePrivate | MTLResourceHazardTrackingModeUntracked];
    if (!next) return nil;
    for (int i = 0; i < cap_slots; i++) {
        if (!ring[i] || serials[i] <= done_serial) {
            ring[i] = next;
            *out_slot = i;
            break;
        }
    }
    return next;
}

// Compute kernels for ClearUnorderedAccessViewUint / Float (buffers & 2D/2DArray/3D textures).
static const char *CLEAR_UAV_SOURCE =
    "#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "struct ClearUavArgs { uint4 v; uint x0; uint y0; uint w; uint h; uint slices; uint channels; uint z0; uint _pad; };\n"
    "kernel void clear_buf_u32(device uint *dst [[buffer(0)]], constant ClearUavArgs &a [[buffer(1)]], uint id [[thread_position_in_grid]]) {\n"
    "    if (id < a.w) { uint ch = max(a.channels, 1u); dst[id] = a.v[id % ch]; }\n"
    "}\n"
    "kernel void clear_tex2d_f(texture2d<float, access::write> d [[texture(0)]], constant ClearUavArgs &a [[buffer(0)]], uint2 p [[thread_position_in_grid]]) {\n"
    "    if (p.x < a.w && p.y < a.h) d.write(as_type<float4>(a.v), uint2(a.x0 + p.x, a.y0 + p.y));\n"
    "}\n"
    "kernel void clear_tex2d_u(texture2d<uint, access::write> d [[texture(0)]], constant ClearUavArgs &a [[buffer(0)]], uint2 p [[thread_position_in_grid]]) {\n"
    "    if (p.x < a.w && p.y < a.h) d.write(a.v, uint2(a.x0 + p.x, a.y0 + p.y));\n"
    "}\n"
    "kernel void clear_tex2d_i(texture2d<int, access::write> d [[texture(0)]], constant ClearUavArgs &a [[buffer(0)]], uint2 p [[thread_position_in_grid]]) {\n"
    "    if (p.x < a.w && p.y < a.h) d.write(as_type<int4>(a.v), uint2(a.x0 + p.x, a.y0 + p.y));\n"
    "}\n"
    "kernel void clear_tex2da_f(texture2d_array<float, access::write> d [[texture(0)]], constant ClearUavArgs &a [[buffer(0)]], uint3 p [[thread_position_in_grid]]) {\n"
    "    if (p.x < a.w && p.y < a.h && p.z < a.slices) d.write(as_type<float4>(a.v), uint2(a.x0 + p.x, a.y0 + p.y), p.z);\n"
    "}\n"
    "kernel void clear_tex2da_u(texture2d_array<uint, access::write> d [[texture(0)]], constant ClearUavArgs &a [[buffer(0)]], uint3 p [[thread_position_in_grid]]) {\n"
    "    if (p.x < a.w && p.y < a.h && p.z < a.slices) d.write(a.v, uint2(a.x0 + p.x, a.y0 + p.y), p.z);\n"
    "}\n"
    "kernel void clear_tex2da_i(texture2d_array<int, access::write> d [[texture(0)]], constant ClearUavArgs &a [[buffer(0)]], uint3 p [[thread_position_in_grid]]) {\n"
    "    if (p.x < a.w && p.y < a.h && p.z < a.slices) d.write(as_type<int4>(a.v), uint2(a.x0 + p.x, a.y0 + p.y), p.z);\n"
    "}\n"
    "kernel void clear_tex3d_f(texture3d<float, access::write> d [[texture(0)]], constant ClearUavArgs &a [[buffer(0)]], uint3 p [[thread_position_in_grid]]) {\n"
    "    if (p.x < a.w && p.y < a.h && p.z < a.slices) d.write(as_type<float4>(a.v), uint3(a.x0 + p.x, a.y0 + p.y, a.z0 + p.z));\n"
    "}\n"
    "kernel void clear_tex3d_u(texture3d<uint, access::write> d [[texture(0)]], constant ClearUavArgs &a [[buffer(0)]], uint3 p [[thread_position_in_grid]]) {\n"
    "    if (p.x < a.w && p.y < a.h && p.z < a.slices) d.write(a.v, uint3(a.x0 + p.x, a.y0 + p.y, a.z0 + p.z));\n"
    "}\n"
    "kernel void clear_tex3d_i(texture3d<int, access::write> d [[texture(0)]], constant ClearUavArgs &a [[buffer(0)]], uint3 p [[thread_position_in_grid]]) {\n"
    "    if (p.x < a.w && p.y < a.h && p.z < a.slices) d.write(as_type<int4>(a.v), uint3(a.x0 + p.x, a.y0 + p.y, a.z0 + p.z));\n"
    "}\n"
    "kernel void scale_tex3d_f(texture3d<float, access::read_write> d [[texture(0)]], constant ClearUavArgs &a [[buffer(0)]], uint3 p [[thread_position_in_grid]]) {\n"
    "    if (p.x < a.w && p.y < a.h && p.z < a.slices) { uint3 c = uint3(a.x0 + p.x, a.y0 + p.y, a.z0 + p.z); d.write(d.read(c) * as_type<float>(a.v.x), c); }\n"
    "}\n";

struct clear_uav_args { uint32_t v[4]; uint32_t x0, y0, w, h, slices, channels, z0, _pad; };

static id<MTLComputePipelineState> clear_uav_pipeline(u64 mode)
{
    static id<MTLComputePipelineState> made[11];
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        NSError *e = nil;
        id<MTLLibrary> l = [device newLibraryWithSource:[NSString stringWithUTF8String:CLEAR_UAV_SOURCE] options:nil error:&e];
        static NSString *names[11] = {
            @"clear_buf_u32",
            @"clear_tex2d_f", @"clear_tex2d_u", @"clear_tex2d_i",
            @"clear_tex2da_f", @"clear_tex2da_u", @"clear_tex2da_i",
            @"clear_tex3d_f", @"clear_tex3d_u", @"clear_tex3d_i",
            @"scale_tex3d_f"
        };
        for (int i = 0; i < 11; i++) {
            id<MTLFunction> f = [l newFunctionWithName:names[i]];
            made[i] = f ? [device newComputePipelineStateWithFunction:f error:&e] : nil;
            if (!made[i]) fprintf(stderr, "victory_metal: clear_uav[%d] failed: %s\n", i, e.localizedDescription.UTF8String ?: "?");
        }
    });
    return mode < 11 ? made[mode] : nil;
}

// Compute kernels for GPU-side indirect RECTANGLE_LIST vertex expansion (3 corners -> 6 triangle vertices).
static const char *EXPAND_RECTS_SOURCE =
    "#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "struct RectExpandParams {\n"
    "    uint stride; uint max_rects; uint elems_len; uint indexed; uint src_verts;\n"
    "    uint elem_off[16]; uint elem_kind[16]; uint elem_n[16];\n"
    "};\n"
    "struct RectRewriteParams { uint max_rects; uint is_indexed; };\n"
    "static inline uint elem_bytes(uint k) { return k == 0 ? 4u : ((k == 1 || k == 2 || k == 4) ? 2u : 1u); }\n"
    "static inline float read_comp(const device uchar *p, uint k) {\n"
    "    if (k == 0) { uint u = uint(p[0]) | (uint(p[1]) << 8) | (uint(p[2]) << 16) | (uint(p[3]) << 24); return as_type<float>(u); }\n"
    "    if (k == 1) { ushort u = ushort(p[0]) | (ushort(p[1]) << 8); return float(as_type<half>(u)); }\n"
    "    if (k == 2) { ushort u = ushort(p[0]) | (ushort(p[1]) << 8); return float(u) / 65535.0f; }\n"
    "    if (k == 3) { return float(p[0]) / 255.0f; }\n"
    "    if (k == 4) { short s = as_type<short>(ushort(uint(p[0]) | (uint(p[1]) << 8))); return max(float(s) / 32767.0f, -1.0f); }\n"
    "    char s = as_type<char>(p[0]); return max(float(s) / 127.0f, -1.0f);\n"
    "}\n"
    "static inline void write_comp(device uchar *p, uint k, float v) {\n"
    "    if (k == 0) { uint u = as_type<uint>(v); p[0]=u&255; p[1]=(u>>8)&255; p[2]=(u>>16)&255; p[3]=(u>>24)&255; }\n"
    "    else if (k == 1) { ushort u = as_type<ushort>(half(v)); p[0]=u&255; p[1]=(u>>8)&255; }\n"
    "    else if (k == 2) { ushort u = ushort(rint(clamp(v, 0.0f, 1.0f) * 65535.0f)); p[0]=u&255; p[1]=(u>>8)&255; }\n"
    "    else if (k == 3) { p[0] = uchar(rint(clamp(v, 0.0f, 1.0f) * 255.0f)); }\n"
    "    else if (k == 4) { ushort u = as_type<ushort>(short(rint(clamp(v, -1.0f, 1.0f) * 32767.0f))); p[0]=u&255; p[1]=(u>>8)&255; }\n"
    "    else { p[0] = as_type<uchar>(char(rint(clamp(v, -1.0f, 1.0f) * 127.0f))); }\n"
    "}\n"
    "static inline uint fetch_index(const device uchar *ib, uint idx, uint indexed, int base_v, uint max_v) {\n"
    "    uint raw = (indexed == 2u)\n"
    "        ? (uint(ib[idx*4u]) | (uint(ib[idx*4u+1u]) << 8) | (uint(ib[idx*4u+2u]) << 16) | (uint(ib[idx*4u+3u]) << 24))\n"
    "        : (uint(ib[idx*2u]) | (uint(ib[idx*2u+1u]) << 8));\n"
    "    int v = int(raw) + base_v;\n"
    "    return uint(clamp(v, 0, max(int(max_v) - 1, 0)));\n"
    "}\n"
    "kernel void expand_rects_indirect(\n"
    "    const device uint *args [[buffer(0)]],\n"
    "    const device uchar *src [[buffer(1)]],\n"
    "    device uchar *dst [[buffer(2)]],\n"
    "    constant RectExpandParams &p [[buffer(3)]],\n"
    "    const device uchar *ib [[buffer(4)]],\n"
    "    uint rid [[thread_position_in_grid]]\n"
    ") {\n"
    "    uint rects = min(args[0] / 3u, p.max_rects);\n"
    "    if (rid >= rects || p.stride == 0 || p.src_verts == 0) return;\n"
    "    uint start_i = args[2];\n"
    "    uint v0, v1, v2;\n"
    "    if (p.indexed == 0u) {\n"
    "        uint last = p.src_verts - 1u;\n"
    "        v0 = min(start_i + rid * 3u, last);\n"
    "        v1 = min(v0 + 1u, last);\n"
    "        v2 = min(v0 + 2u, last);\n"
    "    } else {\n"
    "        int bv = as_type<int>(args[3]);\n"
    "        v0 = fetch_index(ib, start_i + rid * 3u, p.indexed, bv, p.src_verts);\n"
    "        v1 = fetch_index(ib, start_i + rid * 3u + 1u, p.indexed, bv, p.src_verts);\n"
    "        v2 = fetch_index(ib, start_i + rid * 3u + 2u, p.indexed, bv, p.src_verts);\n"
    "    }\n"
    "    uint s0 = v0 * p.stride;\n"
    "    uint s1 = v1 * p.stride;\n"
    "    uint s2 = v2 * p.stride;\n"
    "    uint right = 1u;\n"
    "    for (uint e = 0; e < p.elems_len; e++) {\n"
    "        uint k = p.elem_kind[e], off = p.elem_off[e], n = p.elem_n[e];\n"
    "        uint eb = elem_bytes(k);\n"
    "        if (k <= 1u && n >= 2u && off + 2u * eb <= p.stride) {\n"
    "            float2 q0 = float2(read_comp(src + s0 + off, k), read_comp(src + s0 + off + eb, k));\n"
    "            float2 q1 = float2(read_comp(src + s1 + off, k), read_comp(src + s1 + off + eb, k));\n"
    "            float2 q2 = float2(read_comp(src + s2 + off, k), read_comp(src + s2 + off + eb, k));\n"
    "            float d0 = abs(dot(q1 - q0, q2 - q0));\n"
    "            float d1 = abs(dot(q0 - q1, q2 - q1));\n"
    "            float d2 = abs(dot(q0 - q2, q1 - q2));\n"
    "            right = (d0 <= d1 && d0 <= d2) ? 0u : ((d1 <= d2) ? 1u : 2u);\n"
    "            break;\n"
    "        }\n"
    "    }\n"
    "    uint a = (right + 2u) % 3u, b = (right + 1u) % 3u;\n"
    "    uint sv[3] = { s0, s1, s2 };\n"
    "    uint map[6] = { 0u, 1u, 2u, a, b, a };\n"
    "    uint db = rid * 6u * p.stride;\n"
    "    for (uint slot = 0; slot < 6u; slot++) {\n"
    "        uint sp = sv[map[slot]], dp = db + slot * p.stride;\n"
    "        for (uint i = 0; i < p.stride; i++) dst[dp + i] = src[sp + i];\n"
    "    }\n"
    "    uint d5 = db + 5u * p.stride;\n"
    "    for (uint e = 0; e < p.elems_len; e++) {\n"
    "        uint k = p.elem_kind[e], off = p.elem_off[e], n = p.elem_n[e];\n"
    "        uint eb = elem_bytes(k);\n"
    "        uint inside = (off < p.stride) ? ((p.stride - off) / eb) : 0u;\n"
    "        uint cnt = min(n, inside);\n"
    "        for (uint c = 0; c < cnt; c++) {\n"
    "            uint co = off + c * eb;\n"
    "            float va = read_comp(src + sv[a] + co, k);\n"
    "            float vb = read_comp(src + sv[b] + co, k);\n"
    "            float vr = read_comp(src + sv[right] + co, k);\n"
    "            write_comp(dst + d5 + co, k, va + vb - vr);\n"
    "        }\n"
    "    }\n"
    "}\n"
    "kernel void rewrite_rect_indirect(device uint *args [[buffer(0)]], constant RectRewriteParams &rw [[buffer(1)]]) {\n"
    "    uint rects = min(args[0] / 3u, rw.max_rects);\n"
    "    args[0] = rects * 6u;\n"
    "    args[2] = 0u;\n"
    "    if (rw.is_indexed != 0u) args[3] = args[4];\n"
    "}\n";

struct rect_expand_params {
    uint32_t stride, max_rects, elems_len, indexed, src_verts;
    uint32_t elem_off[16], elem_kind[16], elem_n[16];
};
struct rect_rewrite_params { uint32_t max_rects, is_indexed; };

static id<MTLComputePipelineState> expand_rects_pipeline(int rewrite)
{
    static id<MTLComputePipelineState> made[2];
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        NSError *e = nil;
        id<MTLLibrary> l = [device newLibraryWithSource:[NSString stringWithUTF8String:EXPAND_RECTS_SOURCE] options:nil error:&e];
        static NSString *names[2] = {@"expand_rects_indirect", @"rewrite_rect_indirect"};
        for (int i = 0; i < 2; i++) {
            id<MTLFunction> f = [l newFunctionWithName:names[i]];
            made[i] = f ? [device newComputePipelineStateWithFunction:f error:&e] : nil;
            if (!made[i]) fprintf(stderr, "victory_metal: expand_rects[%d] failed: %s\n", i, e.localizedDescription.UTF8String ?: "?");
        }
    });
    return made[rewrite ? 1 : 0];
}

// GPU compute kernel for Xbox RDNA 2 non-XOR texture detiling (VICTORY_METAL_GPU_DETILE=1).
// Reads directly from zero-copy wrapped title memory into a pooled private linear scratch buffer,
// followed by a GPU blit into the private MTLTexture (supports all formats including BC1-BC7, sRGB,
// 1D/2D/2DArray/3D thick/thin, mip tails, and partial row bands).
static const char *DETILE_SOURCE =
    "#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "struct DetileParams {\n"
    "    ulong src_bias;\n"
    "    ulong src_len;\n"
    "    ulong slice_size;\n"
    "    ulong mip_offset;\n"
    "    ulong dst_row_bytes;\n"
    "    ulong dst_image_bytes;\n"
    "    uint src_sub_off;\n"
    "    uint width;\n"
    "    uint rows;\n"
    "    uint depth;\n"
    "    uint row_start;\n"
    "    uint first_slice;\n"
    "    uint pitch;\n"
    "    uint tail_x;\n"
    "    uint tail_y;\n"
    "    uint x_bits;\n"
    "    uint y_bits;\n"
    "    uint z_bits;\n"
    "    uint meta;\n"
    "    uint _pad;\n"
    "};\n"
    "static inline uint spread_bits(uint coord, uint bit_map, uint nbits) {\n"
    "    uint out = 0u;\n"
    "    for (uint i = 0u; i < nbits; i++) {\n"
    "        out |= ((coord >> i) & 1u) << ((bit_map >> (i * 4u)) & 15u);\n"
    "    }\n"
    "    return out;\n"
    "}\n"
    "kernel void detile_to_linear(device const uchar *src [[buffer(0)]],\n"
    "                             device uchar *dst [[buffer(1)]],\n"
    "                             constant DetileParams &p [[buffer(2)]],\n"
    "                             uint3 gid [[thread_position_in_grid]]) {\n"
    "    if (gid.x >= p.width || gid.y >= p.rows || gid.z >= p.depth) return;\n"
    "    uint elem_log2  = p.meta & 15u;\n"
    "    uint block_log2 = (p.meta >> 4u) & 31u;\n"
    "    uint bw_log2    = (p.meta >> 9u) & 15u;\n"
    "    uint bh_log2    = (p.meta >> 13u) & 15u;\n"
    "    uint bd_log2    = (p.meta >> 17u) & 15u;\n"
    "    bool is_linear  = ((p.meta >> 21u) & 1u) != 0u;\n"
    "    bool is_thick   = ((p.meta >> 22u) & 1u) != 0u;\n"
    "    uint elem_bytes = 1u << elem_log2;\n"
    "    uint x = gid.x;\n"
    "    uint y = p.row_start + gid.y;\n"
    "    uint z_abs = p.first_slice + gid.z;\n"
    "    uint slice = is_thick ? (z_abs >> bd_log2) : z_abs;\n"
    "    uint z_in  = is_thick ? (z_abs & ((1u << bd_log2) - 1u)) : 0u;\n"
    "    ulong base = ulong(slice) * p.slice_size + p.mip_offset;\n"
    "    ulong tiled_off;\n"
    "    if (is_linear) {\n"
    "        tiled_off = base + (ulong(y) * ulong(p.pitch) + ulong(x)) * ulong(elem_bytes);\n"
    "    } else {\n"
    "        uint tx = x + p.tail_x;\n"
    "        uint ty = y + p.tail_y;\n"
    "        uint bx = tx >> bw_log2;\n"
    "        uint by = ty >> bh_log2;\n"
    "        uint lx = tx & ((1u << bw_log2) - 1u);\n"
    "        uint ly = ty & ((1u << bh_log2) - 1u);\n"
    "        uint pitch_blocks = p.pitch >> bw_log2;\n"
    "        ulong blocks = ulong(by) * ulong(pitch_blocks) + ulong(bx);\n"
    "        uint intra = spread_bits(lx, p.x_bits, bw_log2)\n"
    "                   | spread_bits(ly, p.y_bits, bh_log2)\n"
    "                   | spread_bits(z_in, p.z_bits, bd_log2);\n"
    "        tiled_off = base + (blocks << block_log2) + ulong(intra);\n"
    "    }\n"
    "    if (tiled_off < p.src_bias || (tiled_off - p.src_bias) + ulong(elem_bytes) > p.src_len) return;\n"
    "    ulong s_off = (tiled_off - p.src_bias) + ulong(p.src_sub_off);\n"
    "    ulong d_off = ulong(gid.z) * p.dst_image_bytes\n"
    "                + ulong(gid.y) * p.dst_row_bytes\n"
    "                + ulong(gid.x) * ulong(elem_bytes);\n"
    "    if (elem_bytes == 16u) {\n"
    "        if (((s_off | d_off) & 15ul) == 0ul) {\n"
    "            *(device uint4 *)(dst + d_off) = *(device const uint4 *)(src + s_off);\n"
    "        } else if (((s_off | d_off) & 3ul) == 0ul) {\n"
    "            device const uint *sp = (device const uint *)(src + s_off);\n"
    "            device uint *dp = (device uint *)(dst + d_off);\n"
    "            dp[0] = sp[0]; dp[1] = sp[1]; dp[2] = sp[2]; dp[3] = sp[3];\n"
    "        } else {\n"
    "            for (uint i = 0u; i < 16u; i++) dst[d_off + i] = src[s_off + i];\n"
    "        }\n"
    "    } else if (elem_bytes == 8u) {\n"
    "        if (((s_off | d_off) & 7ul) == 0ul) {\n"
    "            *(device uint2 *)(dst + d_off) = *(device const uint2 *)(src + s_off);\n"
    "        } else if (((s_off | d_off) & 3ul) == 0ul) {\n"
    "            device const uint *sp = (device const uint *)(src + s_off);\n"
    "            device uint *dp = (device uint *)(dst + d_off);\n"
    "            dp[0] = sp[0]; dp[1] = sp[1];\n"
    "        } else {\n"
    "            for (uint i = 0u; i < 8u; i++) dst[d_off + i] = src[s_off + i];\n"
    "        }\n"
    "    } else if (elem_bytes == 4u) {\n"
    "        if (((s_off | d_off) & 3ul) == 0ul) {\n"
    "            *(device uint *)(dst + d_off) = *(device const uint *)(src + s_off);\n"
    "        } else {\n"
    "            for (uint i = 0u; i < 4u; i++) dst[d_off + i] = src[s_off + i];\n"
    "        }\n"
    "    } else if (elem_bytes == 2u) {\n"
    "        if (((s_off | d_off) & 1ul) == 0ul) {\n"
    "            *(device ushort *)(dst + d_off) = *(device const ushort *)(src + s_off);\n"
    "        } else {\n"
    "            dst[d_off] = src[s_off]; dst[d_off + 1u] = src[s_off + 1u];\n"
    "        }\n"
    "    } else {\n"
    "        dst[d_off] = src[s_off];\n"
    "    }\n"
    "}\n";

struct detile_params {
    uint64_t src_bias, src_len, slice_size, mip_offset, dst_row_bytes, dst_image_bytes;
    uint32_t src_sub_off, width, rows, depth, row_start, first_slice, pitch;
    uint32_t tail_x, tail_y, x_bits, y_bits, z_bits, meta, _pad;
};
_Static_assert(sizeof(struct detile_params) == 104, "detile_params layout matches MSL");

static id<MTLComputePipelineState> detile_pipeline(void)
{
    static id<MTLComputePipelineState> made;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        NSError *e = nil;
        id<MTLLibrary> l = [device newLibraryWithSource:[NSString stringWithUTF8String:DETILE_SOURCE] options:nil error:&e];
        id<MTLFunction> f = [l newFunctionWithName:@"detile_to_linear"];
        made = f ? [device newComputePipelineStateWithFunction:f error:&e] : nil;
        if (!made) fprintf(stderr, "victory_metal: detile_to_linear failed: %s\n", e.localizedDescription.UTF8String ?: "?");
    });
    return made;
}

// Compute kernels for VICTORY_AMBIENT=estimate (exact MSL mirror of ambient_estimate_set.rs::SOURCE).
static const char *AMBIENT_SOURCE =
    "#include <metal_stdlib>\n"
    "using namespace metal;\n"
    "constant uint CX = 64u, CY = 36u, CELLS = 2304u, PX = 160u, PY = 90u, FLOOR_AT = 2u * 2304u + 1u;\n"
    "constant uint CCX = 16u, CCY = 9u, CCELLS = 144u;\n"
    "constant uint COARSE_POS_AT = FLOOR_AT + 1u;\n"
    "constant uint COARSE_COL_AT = COARSE_POS_AT + CCELLS;\n"
    "constant uint BLOCK_POS_AT  = COARSE_COL_AT + CCELLS;\n"
    "constant uint BLOCK_COL_AT  = BLOCK_POS_AT + CELLS;\n"
    "struct AmbientSet {\n"
    "    float level; float strength; float radius; float near_z;\n"
    "    float tan_y; float follow; float most; uint width;\n"
    "    uint height; uint flat; float air; uint slices;\n"
    "    float jump; float fresh; float dt; float held;\n"
    "    float mean_part; float turn; float least_part; float most_part;\n"
    "    float sky_gain; float sky_least; float sky_power; float floor_r;\n"
    "    float floor_g; float floor_b; uint sky_width; uint sky_height;\n"
    "    float reflect_least;\n"
    "};\n"
    "static inline float luma(float3 c) { return dot(c, float3(0.2126f, 0.7152f, 0.0722f)); }\n"
    "static inline float3 seen(texture2d<float, access::read> depth, int2 p, float2 size, float near_z, float tan_y) {\n"
    "    int2 c = clamp(p, int2(0, 0), int2(size) - 1);\n"
    "    float d = depth.read(uint2(c)).x;\n"
    "    float z = min(near_z / max(d, 1e-7f), 1000.0f);\n"
    "    float2 ndc = (float2(p) + 0.5f) / size * 2.0f - 1.0f;\n"
    "    return float3(ndc.x * tan_y * size.x / size.y * z, -ndc.y * tan_y * z, z);\n"
    "}\n"
    "static inline float3 unpack9995(uint v) {\n"
    "    return float3(v & 511u, (v >> 9u) & 511u, (v >> 18u) & 511u) * exp2(float(v >> 27u) - 24.0f);\n"
    "}\n"
    "static inline uint pack9995(float3 c) {\n"
    "    c = clamp(c, 0.0f, 65408.0f);\n"
    "    float top = max(c.x, max(c.y, c.z));\n"
    "    int e = clamp(int(floor(log2(max(top, 1e-9f)))) + 16, 0, 31);\n"
    "    float scale = exp2(float(24 - e));\n"
    "    if (top * scale >= 511.5f) { e = min(e + 1, 31); scale = exp2(float(24 - e)); }\n"
    "    uint3 m = min(uint3(c * scale + 0.5f), uint3(511u));\n"
    "    return m.x | (m.y << 9u) | (m.z << 18u) | (uint(e) << 27u);\n"
    "}\n"
    "kernel void ambient_keep(device float4 *cells [[buffer(0)]], constant AmbientSet &s [[buffer(2)]],\n"
    "                         texture2d<float, access::read> radiance [[texture(1)]], uint2 at [[thread_position_in_grid]]) {\n"
    "    if (at.x >= CX || at.y >= CY) return;\n"
    "    float3 sum = float3(0.0f);\n"
    "    for (uint y = 0; y < 5; y++)\n"
    "        for (uint x = 0; x < 5; x++) {\n"
    "            uint2 p = uint2((float2(at) + (float2(x, y) + 0.5f) / 5.0f) * float2(s.width, s.height) / float2(CX, CY));\n"
    "            p = min(p, uint2(s.width - 1, s.height - 1));\n"
    "            float3 c = radiance.read(p).xyz;\n"
    "            bool sane = c.x >= 0.0f && c.y >= 0.0f && c.z >= 0.0f && c.x < 65100.0f && c.y < 65100.0f && c.z < 65100.0f;\n"
    "            if (!sane) c = float3(0.0f);\n"
    "            sum += c / max(1.0f, luma(c) / 20.0f);\n"
    "        }\n"
    "    cells[at.y * CX + at.x] = float4(sum / 25.0f, 1.0f);\n"
    "}\n"
    "kernel void ambient_mean(device float4 *cells [[buffer(0)]], constant AmbientSet &s [[buffer(2)]],\n"
    "                         texture2d<float, access::read> sky [[texture(2)]], uint lid [[thread_index_in_threadgroup]]) {\n"
    "    threadgroup float3 partial[256];\n"
    "    float3 local = float3(0.0f);\n"
    "    for (uint i = lid; i < CELLS; i += 256u) local += cells[i].xyz;\n"
    "    partial[lid] = local;\n"
    "    threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    "    for (uint stride = 128u; stride > 0u; stride >>= 1u) {\n"
    "        if (lid < stride) partial[lid] += partial[lid + stride];\n"
    "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    "    }\n"
    "    threadgroup float3 sky_partial[64];\n"
    "    bool do_sky = (s.sky_gain > 0.0f && s.sky_width > 0 && s.sky_height > 0);\n"
    "    if (do_sky && lid < 64u) {\n"
    "        const uint N = 8u;\n"
    "        uint x = lid & 7u, y = lid >> 3u;\n"
    "        uint2 sp = uint2((x * 2u + 1u) * s.sky_width / (N * 2u), (y * 2u + 1u) * s.sky_height / (N * 2u));\n"
    "        sky_partial[lid] = clamp(sky.read(sp).xyz, 0.0f, 8.0f);\n"
    "    }\n"
    "    if (do_sky) {\n"
    "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    "        for (uint stride = 32u; stride > 0u; stride >>= 1u) {\n"
    "            if (lid < stride) sky_partial[lid] += sky_partial[lid + stride];\n"
    "            threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    "        }\n"
    "    }\n"
    "    if (lid != 0u) return;\n"
    "    float4 was = cells[CELLS];\n"
    "    float3 mean = partial[0] / float(CELLS);\n"
    "    float a = max(luma(mean), 1e-5f), b = max(luma(was.xyz), 1e-5f);\n"
    "    bool jumped = s.jump > 0.0f && max(a / b, b / a) > s.jump;\n"
    "    float age = 0.001f;\n"
    "    if (was.w > 0.0f && !jumped) { age = was.w + s.dt; mean = mix(was.xyz, mean, s.follow); }\n"
    "    cells[CELLS] = float4(mean, age);\n"
    "    float3 least_light = float3(s.floor_r, s.floor_g, s.floor_b);\n"
    "    if (do_sky) {\n"
    "        float3 dome = sky_partial[0] / 64.0f;\n"
    "        float m = luma(dome);\n"
    "        const float3 NIGHT = float3(0.6f, 0.75f, 1.0f);\n"
    "        float3 hue = mix(NIGHT, mix(float3(1.0f), dome / max(m, 1e-6f), 0.5f), saturate(m / 0.05f));\n"
    "        least_light = hue * (s.sky_gain * pow(max(m, 0.0f), s.sky_power) + s.sky_least);\n"
    "    }\n"
    "    cells[FLOOR_AT] = float4(least_light, 1.0f);\n"
    "}\n"
    "kernel void ambient_place(device float4 *cells [[buffer(0)]], constant AmbientSet &s [[buffer(2)]],\n"
    "                          texture2d<float, access::read> depth [[texture(1)]], uint2 at [[thread_position_in_grid]]) {\n"
    "    if (at.x >= CX || at.y >= CY) return;\n"
    "    float2 size = float2(s.width, s.height);\n"
    "    float3 p = seen(depth, int2((float2(at) + 0.5f) * size / float2(CX, CY)), size, s.near_z, s.tan_y);\n"
    "    cells[CELLS + 1u + at.y * CX + at.x] = float4(p, p.z * p.z);\n"
    "}\n"
    "kernel void ambient_gather(device const float4 *cells [[buffer(0)]], device float4 *points [[buffer(1)]],\n"
    "                           constant AmbientSet &s [[buffer(2)]], texture2d<float, access::read> depth [[texture(1)]],\n"
    "                           uint2 at [[thread_position_in_grid]], uint lid [[thread_index_in_threadgroup]]) {\n"
    "    bool in_bounds = (at.x < PX && at.y < PY);\n"
    "    float3 p = float3(0.0f);\n"
    "    float r2 = 0.25f;\n"
    "    if (in_bounds) {\n"
    "        float2 size = float2(s.width, s.height);\n"
    "        p = seen(depth, int2((float2(at) + 0.5f) * size / float2(PX, PY)), size, s.near_z, s.tan_y);\n"
    "        r2 = 0.25f + 0.0025f * p.z * p.z;\n"
    "    }\n"
    "    float whole = 0.0f;\n"
    "    float3 toward = float3(0.0f), light = float3(0.0f), red = float3(0.0f), green = float3(0.0f), blue = float3(0.0f);\n"
    "    threadgroup float4 tpos[64];\n"
    "    threadgroup float4 tcol[64];\n"
    "    for (uint base = 0u; base < CELLS; base += 64u) {\n"
    "        tpos[lid]       = cells[CELLS + 1u + base + lid];\n"
    "        tcol[lid]       = cells[base + lid];\n"
    "        tpos[lid + 32u] = cells[CELLS + 1u + base + lid + 32u];\n"
    "        tcol[lid + 32u] = cells[base + lid + 32u];\n"
    "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    "        if (in_bounds) {\n"
    "            for (uint j = 0u; j < 64u; j++) {\n"
    "                float4 c = tpos[j];\n"
    "                float3 L = tcol[j].xyz;\n"
    "                float3 d = c.xyz - p;\n"
    "                float dd = dot(d, d);\n"
    "                float w = c.w / (dd + r2);\n"
    "                float3 dir = d * rsqrt(dd + 0.25f * r2);\n"
    "                whole += w; toward += w * dir; light += w * L;\n"
    "                red += w * L.x * dir; green += w * L.y * dir; blue += w * L.z * dir;\n"
    "            }\n"
    "        }\n"
    "        threadgroup_barrier(mem_flags::mem_threadgroup);\n"
    "    }\n"
    "    if (!in_bounds) return;\n"
    "    whole = max(whole, 1e-6f); light /= whole; toward /= whole;\n"
    "    uint at0 = (at.y * PX + at.x) * 3u;\n"
    "    points[at0]      = float4(red / whole - light.x * toward, light.x);\n"
    "    points[at0 + 1u] = float4(green / whole - light.y * toward, light.y);\n"
    "    points[at0 + 2u] = float4(blue / whole - light.z * toward, light.z);\n"
    "}\n"
    "// Two-level Barnes-Hut hierarchical ambient gather (`VICTORY_AMBIENT_FAST=1`, AGE-12):\n"
    "// collapses 64x36 fine cells into 16x9 coarse 4x4 super-cells + block-contiguous fine layout.\n"
    "kernel void ambient_coarsen(device float4 *cells [[buffer(0)]], uint bi [[thread_position_in_grid]]) {\n"
    "    if (bi >= CCELLS) return;\n"
    "    uint bx = bi & 15u, by = bi >> 4u;\n"
    "    float3 pos16[16];\n"
    "    float wsum = 0.0f;\n"
    "    float3 psum = float3(0.0f), lsum = float3(0.0f);\n"
    "    uint dst_base = bi * 16u;\n"
    "    for (uint dy = 0u; dy < 4u; dy++) {\n"
    "        uint row = (by * 4u + dy) * CX + (bx * 4u);\n"
    "        for (uint dx = 0u; dx < 4u; dx++) {\n"
    "            uint k = dy * 4u + dx;\n"
    "            uint fi = row + dx;\n"
    "            float4 cp = cells[CELLS + 1u + fi];\n"
    "            float4 cc = cells[fi];\n"
    "            cells[BLOCK_POS_AT + dst_base + k] = cp;\n"
    "            cells[BLOCK_COL_AT + dst_base + k] = cc;\n"
    "            pos16[k] = cp.xyz;\n"
    "            float w = cp.w;\n"
    "            wsum += w; psum += w * cp.xyz; lsum += w * cc.xyz;\n"
    "        }\n"
    "    }\n"
    "    float inv = 1.0f / max(wsum, 1e-6f);\n"
    "    float3 pavg = psum * inv;\n"
    "    float3 lavg = lsum * inv;\n"
    "    float spread2 = 0.0f;\n"
    "    for (uint k = 0u; k < 16u; k++) {\n"
    "        float3 dp = pos16[k] - pavg;\n"
    "        spread2 = max(spread2, dot(dp, dp));\n"
    "    }\n"
    "    cells[COARSE_POS_AT + bi] = float4(pavg, wsum);\n"
    "    cells[COARSE_COL_AT + bi] = float4(lavg, spread2);\n"
    "}\n"
    "kernel void ambient_gather_fast(device const float4 *cells [[buffer(0)]], device float4 *points [[buffer(1)]],\n"
    "                                constant AmbientSet &s [[buffer(2)]], texture2d<float, access::read> depth [[texture(1)]],\n"
    "                                uint2 at [[thread_position_in_grid]], uint lid [[thread_index_in_threadgroup]]) {\n"
    "    bool in_bounds = (at.x < PX && at.y < PY);\n"
    "    float3 p = float3(0.0f);\n"
    "    float r2 = 0.25f;\n"
    "    int my_bx = 0, my_by = 0;\n"
    "    if (in_bounds) {\n"
    "        float2 size = float2(s.width, s.height);\n"
    "        p = seen(depth, int2((float2(at) + 0.5f) * size / float2(PX, PY)), size, s.near_z, s.tan_y);\n"
    "        r2 = 0.25f + 0.0025f * p.z * p.z;\n"
    "        my_bx = int(min(at.x / 10u, CCX - 1u));\n"
    "        my_by = int(min(at.y / 10u, CCY - 1u));\n"
    "    }\n"
    "    threadgroup float4 cpos[144];\n"
    "    threadgroup float4 ccol[144];\n"
    "    threadgroup float4 fpos[16];\n"
    "    threadgroup float4 fcol[16];\n"
    "    for (uint idx = lid; idx < CCELLS; idx += 32u) {\n"
    "        cpos[idx] = cells[COARSE_POS_AT + idx];\n"
    "        ccol[idx] = cells[COARSE_COL_AT + idx];\n"
    "    }\n"
    "    simdgroup_barrier(mem_flags::mem_threadgroup);\n"
    "    float whole = 0.0f;\n"
    "    float3 toward = float3(0.0f), light = float3(0.0f), red = float3(0.0f), green = float3(0.0f), blue = float3(0.0f);\n"
    "    for (uint bi = 0u; bi < CCELLS; bi++) {\n"
    "        float4 cp = cpos[bi];\n"
    "        float4 cc = ccol[bi];\n"
    "        float3 dc = cp.xyz - p;\n"
    "        float ddc = dot(dc, dc);\n"
    "        int bx = int(bi & 15u), by = int(bi >> 4u);\n"
    "        bool near_screen = (abs(bx - my_bx) <= 1) && (abs(by - my_by) <= 1);\n"
    "        bool need_fine = in_bounds && (near_screen || cc.w > 0.25f * (ddc + r2));\n"
    "        if (simd_any(need_fine)) {\n"
    "            if (lid < 16u) {\n"
    "                uint off = bi * 16u + lid;\n"
    "                fpos[lid] = cells[BLOCK_POS_AT + off];\n"
    "                fcol[lid] = cells[BLOCK_COL_AT + off];\n"
    "            }\n"
    "            simdgroup_barrier(mem_flags::mem_threadgroup);\n"
    "            if (in_bounds) {\n"
    "                for (uint k = 0u; k < 16u; k++) {\n"
    "                    float4 c = fpos[k];\n"
    "                    float3 L = fcol[k].xyz;\n"
    "                    float3 d = c.xyz - p;\n"
    "                    float dd = dot(d, d);\n"
    "                    float w = c.w / (dd + r2);\n"
    "                    float3 dir = d * rsqrt(dd + 0.25f * r2);\n"
    "                    whole += w; toward += w * dir; light += w * L;\n"
    "                    red += w * L.x * dir; green += w * L.y * dir; blue += w * L.z * dir;\n"
    "                }\n"
    "            }\n"
    "        } else if (in_bounds) {\n"
    "            float w = cp.w / (ddc + r2);\n"
    "            float3 dir = dc * rsqrt(ddc + 0.25f * r2);\n"
    "            float3 L = cc.xyz;\n"
    "            whole += w; toward += w * dir; light += w * L;\n"
    "            red += w * L.x * dir; green += w * L.y * dir; blue += w * L.z * dir;\n"
    "        }\n"
    "    }\n"
    "    if (!in_bounds) return;\n"
    "    whole = max(whole, 1e-6f); light /= whole; toward /= whole;\n"
    "    uint at0 = (at.y * PX + at.x) * 3u;\n"
    "    points[at0]      = float4(red / whole - light.x * toward, light.x);\n"
    "    points[at0 + 1u] = float4(green / whole - light.y * toward, light.y);\n"
    "    points[at0 + 2u] = float4(blue / whole - light.z * toward, light.z);\n"
    "}\n"
    "kernel void ambient_raise(device const float4 *cells [[buffer(0)]], device const float4 *points [[buffer(1)]],\n"
    "                          constant AmbientSet &s [[buffer(2)]], texture2d<uint, access::read_write> light [[texture(0)]],\n"
    "                          texture2d<float, access::read> depth [[texture(1)]], uint2 at [[thread_position_in_grid]]) {\n"
    "    if (at.x >= s.width || at.y >= s.height) return;\n"
    "    float2 size = float2(s.width, s.height);\n"
    "    int2 p = int2(at);\n"
    "    float4 around = cells[CELLS];\n"
    "    float3 found = around.xyz * s.level;\n"
    "    float open = 1.0f;\n"
    "    if (s.flat == 0u) {\n"
    "        float3 c = seen(depth, p, size, s.near_z, s.tan_y);\n"
    "        float3 l = seen(depth, p + int2(-1, 0), size, s.near_z, s.tan_y);\n"
    "        float3 r = seen(depth, p + int2(1, 0), size, s.near_z, s.tan_y);\n"
    "        float3 u = seen(depth, p + int2(0, -1), size, s.near_z, s.tan_y);\n"
    "        float3 d = seen(depth, p + int2(0, 1), size, s.near_z, s.tan_y);\n"
    "        float3 dx = abs(l.z - c.z) < abs(r.z - c.z) ? c - l : r - c;\n"
    "        float3 dy = abs(u.z - c.z) < abs(d.z - c.z) ? c - u : d - c;\n"
    "        float3 n = normalize(cross(dy, dx) + float3(0.0f, 0.0f, -1e-9f));\n"
    "        if (dot(n, c) > 0.0f) n = -n;\n"
    "        float px = min(s.radius * size.y / (2.0f * s.tan_y * c.z), 128.0f);\n"
    "        float noise = fract(52.9829189f * fract(dot(float2(p), float2(0.06711056f, 0.00583715f))));\n"
    "        if (s.strength > 0.0f && px >= 1.5f && c.z < 400.0f) {\n"
    "            float shut = 0.0f;\n"
    "            const int N = 12;\n"
    "            for (int i = 0; i < N; i++) {\n"
    "                float a = float(i) * 2.399963f + noise * 6.2831853f;\n"
    "                float2 o = float2(cos(a), sin(a)) * (sqrt((float(i) + 0.5f) / float(N)) * px);\n"
    "                float3 v = seen(depth, p + int2(round(o)), size, s.near_z, s.tan_y) - c;\n"
    "                float vv = dot(v, v);\n"
    "                float over = dot(v, n) - 0.004f * c.z - 0.005f;\n"
    "                shut += max(over, 0.0f) * rsqrt(vv + 1e-6f) * saturate(1.0f - vv / (s.radius * s.radius));\n"
    "            }\n"
    "            open = saturate(1.0f - s.strength * 2.0f * shut / float(N));\n"
    "        }\n"
    "        float2 g = (float2(p) + 0.5f) / size * float2(PX, PY) - 0.5f + (noise - 0.5f) * 0.5f;\n"
    "        int2 g0 = int2(floor(g));\n"
    "        float2 f = g - float2(g0);\n"
    "        float4 sr = float4(0.0f), sg = float4(0.0f), sb = float4(0.0f);\n"
    "        float sum = 0.0f;\n"
    "        for (int k = 0; k < 4; k++) {\n"
    "            int2 q = clamp(g0 + int2(k & 1, k >> 1), int2(0, 0), int2(PX - 1, PY - 1));\n"
    "            float z = seen(depth, int2((float2(q) + 0.5f) * size / float2(PX, PY)), size, s.near_z, s.tan_y).z;\n"
    "            float bx = (k & 1) != 0 ? f.x : 1.0f - f.x;\n"
    "            float by = (k >> 1) != 0 ? f.y : 1.0f - f.y;\n"
    "            float w = (bx * by + 1e-3f) / (0.02f + abs(z - c.z) / c.z);\n"
    "            uint at0 = uint(q.y * int(PX) + q.x) * 3u;\n"
    "            sr += w * points[at0]; sg += w * points[at0 + 1u]; sb += w * points[at0 + 2u]; sum += w;\n"
    "        }\n"
    "        float3 all = float3(sr.w, sg.w, sb.w) / sum;\n"
    "        float3 lit = all + s.turn * float3(dot(sr.xyz, n), dot(sg.xyz, n), dot(sb.xyz, n)) / sum;\n"
    "        lit = clamp(lit, s.least_part * all, s.most_part * all);\n"
    "        found = mix(lit, around.xyz, s.mean_part) * s.level * open;\n"
    "    }\n"
    "    found = max(found, cells[FLOOR_AT].xyz * open);\n"
    "    float3 written = found;\n"
    "    if (s.most > 0.0f) {\n"
    "        float3 was = unpack9995(light.read(at).x);\n"
    "        float bound = s.most;\n"
    "        if (s.fresh > 0.0f) bound = mix(1.0f, s.most, saturate(around.w / s.fresh));\n"
    "        float top = max(luma(found) * bound, 1e-6f);\n"
    "        was *= min(1.0f, top / max(luma(was), 1e-6f));\n"
    "        written = max(was, found);\n"
    "    }\n"
    "    light.write(uint4(pack9995(written), 0u, 0u, 0u), at);\n"
    "}\n"
    "kernel void ambient_air(device const float4 *cells [[buffer(0)]], device const float4 *points [[buffer(1)]],\n"
    "                        constant AmbientSet &s [[buffer(2)]], texture3d<float, access::read_write> scattered [[texture(0)]],\n"
    "                        uint3 at [[thread_position_in_grid]]) {\n"
    "    if (at.x >= s.width || at.y >= s.height || at.z >= s.slices) return;\n"
    "    uint2 q = min(uint2((float2(at.xy) + 0.5f) / float2(s.width, s.height) * float2(PX, PY)), uint2(PX - 1u, PY - 1u));\n"
    "    uint at0 = (q.y * PX + q.x) * 3u;\n"
    "    float3 seen_there = float3(points[at0].w, points[at0 + 1u].w, points[at0 + 2u].w);\n"
    "    float away = float(at.z) / float(s.slices);\n"
    "    float cap = s.air * max(mix(luma(cells[CELLS].xyz), luma(seen_there), away), luma(cells[FLOOR_AT].xyz));\n"
    "    float4 c = scattered.read(at);\n"
    "    float has = luma(c.xyz);\n"
    "    if (has > cap) scattered.write(float4(c.xyz * (cap / has), c.w), at);\n"
    "}\n"
    "kernel void ambient_hold(device const float4 *cells [[buffer(0)]], device const float4 *points [[buffer(1)]],\n"
    "                         constant AmbientSet &s [[buffer(2)]], texture2d<uint, access::read_write> light [[texture(0)]],\n"
    "                         uint2 at [[thread_position_in_grid]]) {\n"
    "    if (at.x >= s.width || at.y >= s.height) return;\n"
    "    uint2 q = min(uint2((float2(at) + 0.5f) / float2(s.width, s.height) * float2(PX, PY)), uint2(PX - 1u, PY - 1u));\n"
    "    uint at0 = (q.y * PX + q.x) * 3u;\n"
    "    float3 seen_there = float3(points[at0].w, points[at0 + 1u].w, points[at0 + 2u].w);\n"
    "    float cap = max(luma(mix(seen_there, cells[CELLS].xyz, s.mean_part)) * s.level, luma(cells[FLOOR_AT].xyz)) * s.held;\n"
    "    float3 there = unpack9995(light.read(at).x);\n"
    "    float has = luma(there);\n"
    "    if (has > cap) {\n"
    "        light.write(uint4(pack9995(there * (cap / has)), 0u, 0u, 0u), at);\n"
    "    } else if (s.reflect_least > 0.0f) {\n"
    "        float3 around = mix(seen_there, cells[CELLS].xyz, s.mean_part) * s.level;\n"
    "        if (luma(around) < luma(cells[FLOOR_AT].xyz)) around = cells[FLOOR_AT].xyz;\n"
    "        float3 least = around * s.reflect_least;\n"
    "        if (has < luma(least)) light.write(uint4(pack9995(least), 0u, 0u, 0u), at);\n"
    "    }\n"
    "}\n";

static id<MTLComputePipelineState> ambient_pipeline(u64 pass)
{
    static id<MTLComputePipelineState> made[9];
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        // Layout: [0..2303] col, [2304] mean, [2305..4608] pos, [4609] floor,
        //         [4610..4753] coarse pos, [4754..4897] coarse col,
        //         [4898..7201] block-packed pos, [7202..9505] block-packed col.
        ambient_cells = [device newBufferWithLength:(4 * 2304 + 2 + 2 * 144) * 16 options:MTLResourceStorageModeShared | MTLResourceHazardTrackingModeUntracked];
        ambient_points = [device newBufferWithLength:160 * 90 * 48 options:MTLResourceStorageModeShared | MTLResourceHazardTrackingModeUntracked];
        if (ambient_cells) memset(ambient_cells.contents, 0, ambient_cells.length);
        if (ambient_points) memset(ambient_points.contents, 0, ambient_points.length);
        NSError *e = nil;
        id<MTLLibrary> l = [device newLibraryWithSource:[NSString stringWithUTF8String:AMBIENT_SOURCE] options:nil error:&e];
        if (!l) fprintf(stderr, "victory_metal: ambient library failed: %s\n", e.localizedDescription.UTF8String ?: "?");
        static NSString *names[9] = {
            @"ambient_keep", @"ambient_mean", @"ambient_place", @"ambient_gather",
            @"ambient_raise", @"ambient_air", @"ambient_hold",
            @"ambient_coarsen", @"ambient_gather_fast"
        };
        for (int i = 0; i < 9; i++) {
            id<MTLFunction> f = [l newFunctionWithName:names[i]];
            made[i] = f ? [device newComputePipelineStateWithFunction:f error:&e] : nil;
            if (!made[i]) fprintf(stderr, "victory_metal: ambient[%d] failed: %s\n", i, e.localizedDescription.UTF8String ?: "?");
        }
    });
    return pass < 9 ? made[pass] : nil;
}

static int ambient_fast_enabled(void)
{
    static int on = -1;
    if (on < 0) {
        const char *e = getenv("VICTORY_AMBIENT_FAST");
        on = (e && e[0] && strcmp(e, "0") != 0 && strcasecmp(e, "false") != 0 && strcasecmp(e, "off") != 0) ? 1 : 0;
        if (on) fprintf(stderr, "victory_metal: hierarchical ambient_gather enabled (VICTORY_AMBIENT_FAST=1)\n");
    }
    return on;
}

static id<MTLComputePipelineState> clamp_batch_pipeline(void)
{
    static id<MTLComputePipelineState> made;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        NSError *e = nil;
        id<MTLLibrary> l = [device newLibraryWithSource:[NSString stringWithUTF8String:CLAMP_SOURCE] options:nil error:&e];
        id<MTLFunction> f = [l newFunctionWithName:@"clamp_batch"];
        made = f ? [device newComputePipelineStateWithFunction:f error:&e] : nil;
        if (!made) fprintf(stderr, "victory_metal: indirect clamp did not build: %s\n", e.localizedDescription.UTF8String ?: "?");
    });
    return made;
}

struct clamp_job {
    u64 in_gpu;
    u64 count_gpu;
    uint32_t out_off, kind, stride, records, counted, widest, vertices, _pad;
};
_Static_assert(sizeof(struct clamp_job) == 48, "clamp_job must match MSL ClampJob (48 bytes)");

// Dispatches `n_jobs` clamp_job entries written at `scratch + jobs_off`.
static void dispatch_clamp_batch(id<MTLComputeCommandEncoder> compute, id<MTLBuffer> scratch, u64 jobs_off, u64 n_jobs)
{
    id<MTLComputePipelineState> p = clamp_batch_pipeline();
    if (!p || !scratch || !n_jobs) return;
    [compute setComputePipelineState:p];
    [compute setBuffer:scratch offset:jobs_off atIndex:0];
    [compute setBuffer:scratch offset:0 atIndex:1];
    [compute setBuffer:scratch offset:0 atIndex:2];
    [compute dispatchThreadgroups:MTLSizeMake(n_jobs, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
}

// What the converter's emulated stages read at buffer 5 (object and mesh).
struct __attribute__((packed)) draw_info {
    uint16_t index_type;
    uint8_t topology, threads_per_patch;
    uint16_t primitives_per_mesh_group, object_group_vertices, mesh_group_primitives;
    uint16_t geometry_instances, patches_per_object_group, control_points;
    uint64_t index_buffer;
};
_Static_assert(sizeof(struct draw_info) == 24, "the converter's draw info is 24 bytes");

static float as_float(u64 bits)
{
    uint32_t b = (uint32_t)bits;
    float f;
    memcpy(&f, &b, 4);
    return f;
}

// The stages a fence or barrier waits for or covers in a render pass.
static const MTLRenderStages ALL_RENDER = MTLRenderStageVertex | MTLRenderStageFragment | MTLRenderStageObject | MTLRenderStageMesh;

// Report the first few command buffers that caused GPU errors (not the victims
// of an earlier fault, code 1).
static void report_error(id<MTLCommandBuffer> done, u64 serial)
{
    static _Atomic u64 said, said_code1;
    NSError *e = done.error;
    if (e.code == 1) {
        if (atomic_fetch_add(&said_code1, 1) >= 4) return;
    } else if (atomic_fetch_add(&said, 1) >= 10) {
        return;
    }
    say_memory("a GPU error");
    fprintf(stderr, "victory_metal: command buffer %llu failed: code %ld, %s\n", serial, (long)e.code,
            e.localizedDescription.UTF8String ?: "?");
}

// Per-epoch resource hazard tracker for `VICTORY_METAL_CONCURRENT=1`
// (`sub == ~0ull` matches any subresource / whole buffer).
struct epoch_res_key { u64 handle; u64 sub; };
static inline int epoch_res_conflicts(const struct epoch_res_key *arr, uint32_t n, u64 h, u64 sub)
{
    if (!h) return 0;
    if (n >= 128) return 1;
    for (uint32_t i = 0; i < n; i++) {
        if (arr[i].handle == h && (arr[i].sub == ~0ull || sub == ~0ull || arr[i].sub == sub))
            return 1;
    }
    return 0;
}
static inline void epoch_res_add(struct epoch_res_key *arr, uint32_t *n, u64 h, u64 sub)
{
    if (!h || *n >= 128) return;
    for (uint32_t i = 0; i < *n; i++) {
        if (arr[i].handle == h && arr[i].sub == sub) return;
    }
    arr[(*n)++] = (struct epoch_res_key){ h, sub };
}

// 7: encodes one stream into one command buffer and commits it. `serial`
// gets the number the completion word reaches when the GPU has finished it.
// `bad` names the word where decoding stopped, when it did.
struct submit_args { u64 stream, words, ok, serial, bad; };
static NTSTATUS submit(void *p)
{
    struct submit_args *a = p;
    @autoreleasepool {
        const u64 *w = (const u64 *)(uintptr_t)a->stream;
        // Encoded and committed under the submit lock, in one piece: fence
        // waits are ordered as encoded (see `present`).
        pthread_mutex_lock(&submit_lock);
        id<MTLCommandBuffer> commands = nil;
        id<MTLComputeCommandEncoder> compute = nil;
        id<MTLBlitCommandEncoder> blit = nil;
        id<MTLRenderCommandEncoder> render = nil;
        u64 cur_cpipe = 0, cur_ch0 = 0, cur_ch1 = 0;
        int cur_ctlab = 0, cur_rtlab[4] = {0, 0, 0, 0};
        u64 cur_rpipe = 0, cur_rdstate = ~0ull, cur_rh[4][2] = {{0}};
        u64 cur_raster[7] = {0}, cur_blend[2] = {0}, cur_sref[2] = {0};
        int cur_has_raster = 0, cur_has_blend = 0, cur_has_sref = 0;
        int compute_dirty = 0, render_dirty = 0, rect_expanded_next = 0;
        // Dependency-tracked GPU concurrency (`VICTORY_METAL_CONCURRENT=1`, off by default):
        // relaxes the single global MTLFence between independent encoders in the same barrier
        // epoch and defaults compute encoders to MTLDispatchTypeConcurrent (override with
        // `VICTORY_METAL_SERIAL_COMPUTE=1` to A/B test relaxed fences alone).
        static int conc_mode = -1;
        static int serial_compute = -1;
        if (conc_mode < 0) {
            const char *c = getenv("VICTORY_METAL_CONCURRENT");
            conc_mode = (c && c[0] && strcmp(c, "0") != 0 && strcasecmp(c, "false") != 0 && strcasecmp(c, "off") != 0);
            const char *v = getenv("VICTORY_METAL_SERIAL_COMPUTE");
            if (v && v[0]) serial_compute = (strcmp(v, "0") != 0);
            else serial_compute = !conc_mode;
            if (conc_mode) {
                fprintf(stderr, "victory_metal: dependency-tracked GPU concurrency enabled (compute=%s)\n",
                        serial_compute ? "serial" : "concurrent");
            }
        }
        int wait_global = 1, wbank = 0, wait_bank = 0;
        uint32_t wait_mask = 0, written_mask = 0;
        int detile_scratch_dirty = 0;
        struct epoch_res_key epoch_res[128];
        uint32_t epoch_res_n = 0;
        static id<MTLDepthStencilState> default_depth = nil;
        if (!default_depth) {
            MTLDepthStencilDescriptor *dd = [MTLDepthStencilDescriptor new];
            dd.depthCompareFunction = MTLCompareFunctionAlways;
            dd.depthWriteEnabled = NO;
            default_depth = [device newDepthStencilStateWithDescriptor:dd];
        }
        u64 pass_w = 0, pass_h = 0;
        NSMutableArray *resolve_keep = nil;
        int prof_active = (prof_mode > 0);
        int prof_split = (prof_mode == 2);
        int prof_sb_slot = -1;
        id<MTLCounterSampleBuffer> prof_sb = prof_active ? prof_acquire_sb(&prof_sb_slot) : nil;
        struct prof_cb *pcb = prof_active ? prof_cb_new(prof_frame_id, 0, prof_sb_slot) : NULL;
        if (prof_active && !pcb) { prof_release_sb(prof_sb_slot); prof_sb = nil; prof_active = 0; prof_split = 0; }
        struct prof_compute_trk cprof = {0};
        struct prof_blit_trk bprof = {0};
        struct prof_render_trk rprof = {0};
#define RESET_COMPUTE_CACHE() do { cur_cpipe = 0; cur_ch0 = 0; cur_ch1 = 0; cur_ctlab = 0; } while (0)
#define RESET_RENDER_CACHE() do { cur_rpipe = 0; cur_rdstate = ~0ull; memset(cur_rh, 0, sizeof(cur_rh)); memset(cur_rtlab, 0, sizeof(cur_rtlab)); cur_has_raster = 0; cur_has_blend = 0; cur_has_sref = 0; } while (0)
#define EPOCH_BARRIER do { \
            if (conc_mode) { \
                if (written_mask) { \
                    wait_bank = wbank; wait_mask = written_mask; \
                    wbank ^= 1; written_mask = 0; wait_global = 0; \
                } \
                epoch_res_n = 0; \
            } \
        } while (0)
#define ENSURE_FENCE_SLOT if (conc_mode && written_mask == ((1u << CONC_FENCE_N) - 1u)) { EPOCH_BARRIER; }
#define WAIT_NONRENDER(enc) do { \
            if (!conc_mode || wait_global) { [enc waitForFence:fence]; } \
            else { for (int _fi = 0; _fi < CONC_FENCE_N; _fi++) if (wait_mask & (1u << _fi)) [enc waitForFence:conc_fences[wait_bank][_fi]]; } \
        } while (0)
#define UPDATE_NONRENDER(enc) do { \
            if (!conc_mode) { [enc updateFence:fence]; } \
            else { int _s = __builtin_ctz(~written_mask); [enc updateFence:conc_fences[wbank][_s]]; written_mask |= (1u << _s); } \
        } while (0)
#define WAIT_RENDER(enc) do { \
            if (!conc_mode || wait_global) { [enc waitForFence:fence beforeStages:ALL_RENDER]; } \
            else { for (int _fi = 0; _fi < CONC_FENCE_N; _fi++) if (wait_mask & (1u << _fi)) [enc waitForFence:conc_fences[wait_bank][_fi] beforeStages:ALL_RENDER]; } \
        } while (0)
#define UPDATE_RENDER(enc) do { \
            if (!conc_mode) { [enc updateFence:fence afterStages:ALL_RENDER]; } \
            else { int _s = __builtin_ctz(~written_mask); [enc updateFence:conc_fences[wbank][_s] afterStages:ALL_RENDER]; written_mask |= (1u << _s); } \
        } while (0)
#define END_COMPUTE if (compute) { UPDATE_NONRENDER(compute); [compute endEncoding]; compute = nil; compute_dirty = 0; RESET_COMPUTE_CACHE(); \
            if (__builtin_expect(prof_active, 0)) prof_finish_compute_trk(pcb, &cprof); }
#define END_BLIT if (blit) { UPDATE_NONRENDER(blit); [blit endEncoding]; blit = nil; \
            if (__builtin_expect(prof_active, 0)) prof_finish_blit_trk(pcb, &bprof); }
#define END_RENDER if (render) { UPDATE_RENDER(render); [render endEncoding]; render = nil; render_dirty = 0; rect_expanded_next = 0; pass_w = 0; pass_h = 0; RESET_RENDER_CACHE(); \
            if (__builtin_expect(prof_active, 0)) prof_finish_render_trk(pcb, &rprof); }
#define COMPUTE if (!compute) { END_BLIT END_RENDER ENSURE_FENCE_SLOT \
            if (__builtin_expect(prof_active, 0)) { \
                int32_t ps0 = -1, ps1 = -1; \
                if (prof_sb && pcb->sample_count + 2 <= PROF_MAX_SAMPLES) { \
                    ps0 = (int32_t)pcb->sample_count; ps1 = ps0 + 1; pcb->sample_count += 2; \
                    MTLComputePassDescriptor *cpd = [MTLComputePassDescriptor computePassDescriptor]; \
                    cpd.dispatchType = serial_compute ? MTLDispatchTypeSerial : MTLDispatchTypeConcurrent; \
                    cpd.sampleBufferAttachments[0].sampleBuffer = prof_sb; \
                    cpd.sampleBufferAttachments[0].startOfEncoderSampleIndex = (NSUInteger)ps0; \
                    cpd.sampleBufferAttachments[0].endOfEncoderSampleIndex = (NSUInteger)ps1; \
                    compute = [commands computeCommandEncoderWithDescriptor:cpd]; \
                } else { \
                    if (prof_sb) pcb->overflow++; \
                    compute = [commands computeCommandEncoderWithDispatchType:serial_compute ? MTLDispatchTypeSerial : MTLDispatchTypeConcurrent]; \
                } \
                memset(&cprof, 0, sizeof(cprof)); cprof.active = 1; cprof.s0 = ps0; cprof.s1 = ps1; \
            } else { \
                compute = [commands computeCommandEncoderWithDispatchType:serial_compute ? MTLDispatchTypeSerial : MTLDispatchTypeConcurrent]; \
            } \
            WAIT_NONRENDER(compute); }
#define BLIT if (!blit) { END_COMPUTE END_RENDER ENSURE_FENCE_SLOT \
            if (__builtin_expect(prof_active, 0)) { \
                int32_t ps0 = -1, ps1 = -1; \
                if (prof_sb && pcb->sample_count + 2 <= PROF_MAX_SAMPLES) { \
                    ps0 = (int32_t)pcb->sample_count; ps1 = ps0 + 1; pcb->sample_count += 2; \
                    MTLBlitPassDescriptor *bpd = [MTLBlitPassDescriptor blitPassDescriptor]; \
                    bpd.sampleBufferAttachments[0].sampleBuffer = prof_sb; \
                    bpd.sampleBufferAttachments[0].startOfEncoderSampleIndex = (NSUInteger)ps0; \
                    bpd.sampleBufferAttachments[0].endOfEncoderSampleIndex = (NSUInteger)ps1; \
                    blit = [commands blitCommandEncoderWithDescriptor:bpd]; \
                } else { \
                    if (prof_sb) pcb->overflow++; \
                    blit = [commands blitCommandEncoder]; \
                } \
                memset(&bprof, 0, sizeof(bprof)); bprof.active = 1; bprof.s0 = ps0; bprof.s1 = ps1; \
            } else { \
                blit = [commands blitCommandEncoder]; \
            } \
            WAIT_NONRENDER(blit); }
#define PROF_COMPUTE_STEP(pkind, ppipe, ptag) do { \
            if (__builtin_expect(prof_active, 0)) { \
                const char *_pt = (ptag); \
                if (prof_split && cprof.ops > 0 \
                    && (cprof.kind != (pkind) || cprof.last_pipe != (ppipe) || (_pt && strcmp(cprof.tag, _pt) != 0))) { \
                    END_COMPUTE COMPUTE \
                } \
                prof_note_compute_trk(&cprof, (pkind), (ppipe), _pt); \
            } \
        } while (0)
        // Indirect commands + TLAB arguments: pre-size pooled scratch and TLAB
        // shared buffers in one pass so dispatches/draws use `setBufferOffset:`
        // instead of per-call `setBytes:`.
        u64 indirect = 0, scratch_bytes = 16, tlab_bytes = 0;
        u64 rect_expands = 0, rect_scratch_bytes = 0, sync_depth_max_bytes = 0;
        u64 detile_total_bytes = 0, detile_max_single = 0;
        int has_metalfx = 0;
        for (u64 i = 0; i < a->words;) {
            u64 h = w[i], k = h & 0xffff, l = (h >> 16) & 0xffff;
            if (l == 0) break;
            if (k == K_DISPATCH && l == 12) {
                tlab_bytes += (w[i + 5] + 15) & ~15ull;
            } else if (k == K_ARGS && l == 6) {
                tlab_bytes += (w[i + 3] + 15) & ~15ull;
            } else if (k == K_INDIRECT && l == 17) {
                indirect++;
                u64 rec_bytes = w[i + 1] >= 4 ? 32 : 20;
                scratch_bytes += ((w[i + 5] * rec_bytes + 15) & ~15ull) + sizeof(struct clamp_job);
                if (w[i + 1] == 2) tlab_bytes += (w[i + 13] + 15) & ~15ull;
            } else if (k == K_EXPAND_RECTS_INDIRECT && l >= 9) {
                rect_expands++;
                u64 out_b = w[i + 5] * 6ull * (w[i + 4] & 0xffffffffu);
                rect_scratch_bytes += (out_b + 15) & ~15ull;
            } else if (k == K_SYNC_DEPTH && l == 6) {
                u64 smode = w[i + 1];
                if (smode == 0 || smode == 2 || smode == 4) {
                    u64 sw = w[i + 4], sh = w[i + 5];
                    u64 sbpp = (smode == 4) ? 1 : 4;
                    u64 sbpr = ((sw * sbpp) + 255ull) & ~255ull;
                    u64 sb = sbpr * sh;
                    if (sb > sync_depth_max_bytes) sync_depth_max_bytes = sb;
                }
            } else if (k == K_DETILE_UPLOAD && l == 20) {
                u64 img = w[i + 9];
                u64 depth = w[i + 11] & 0xffffffffu;
                u64 need = ((img * depth) + 255ull) & ~255ull;
                detile_total_bytes += need;
                if (need > detile_max_single) detile_max_single = need;
            } else if ((k == K_METALFX_UPSCALE && l == 13) || (k == K_METALFX_INTERPOLATE && l == 14) || (k == K_RT_TRACE && l == 8)) {
                has_metalfx = 1;
            }
            i += l;
        }
        commands = has_metalfx ? [queue commandBuffer] : [queue commandBufferWithUnretainedReferences];
        u64 detile_scratch_bytes = 0;
        if (detile_total_bytes > 0) {
            u64 cap = 32ull << 20;
            if (detile_max_single > cap) cap = detile_max_single;
            detile_scratch_bytes = detile_total_bytes < cap ? detile_total_bytes : cap;
        }
        static u64 rect_ring_serial[16], depth_ring_serial[16], detile_ring_serial[16];
        static __strong id<MTLBuffer> rect_ring_buf[16], depth_ring_buf[16], detile_ring_buf[16];
        static u64 scratch_serial[32];
        static __strong id<MTLBuffer> scratch_buf[32];
        id<MTLBuffer> scratch = nil;
        int scratch_slot = -1, rect_slot = -1, depth_slot = -1, detile_slot = -1;
        u64 *clamped_at = NULL, scratch_used = 16, indirect_seen = 0;
        u64 done_serial = (indirect || tlab_bytes || rect_scratch_bytes || sync_depth_max_bytes || detile_scratch_bytes) ? event.signaledValue : 0;
        id<MTLBuffer> rect_scratch = rect_scratch_bytes > 0
            ? acquire_private_scratch(rect_ring_buf, rect_ring_serial, 16, rect_scratch_bytes, done_serial, &rect_slot)
            : nil;
        id<MTLBuffer> depth_scratch = sync_depth_max_bytes > 0
            ? acquire_private_scratch(depth_ring_buf, depth_ring_serial, 16, sync_depth_max_bytes, done_serial, &depth_slot)
            : nil;
        id<MTLBuffer> detile_scratch = detile_scratch_bytes > 0
            ? acquire_private_scratch(detile_ring_buf, detile_ring_serial, 16, detile_scratch_bytes, done_serial, &detile_slot)
            : nil;
        u64 *rect_offs = rect_expands ? calloc(rect_expands, sizeof(u64)) : NULL;
        u64 rect_scratch_used = 0, rect_seen = 0, rect_prepped = 0;
        if (indirect) {
            for (int i = 0; i < 32; i++) {
                if (scratch_buf[i] && scratch_serial[i] <= done_serial && scratch_buf[i].length >= scratch_bytes) {
                    scratch = scratch_buf[i];
                    scratch_slot = i;
                    break;
                }
            }
            if (!scratch) {
                u64 want = (scratch_bytes + 65535) & ~65535ull;
                scratch = [device newBufferWithLength:want options:MTLResourceStorageModeShared | MTLResourceHazardTrackingModeUntracked];
                if (scratch) {
                    for (int i = 0; i < 32; i++) {
                        if (!scratch_buf[i] || scratch_serial[i] <= done_serial) {
                            scratch_buf[i] = scratch;
                            scratch_slot = i;
                            break;
                        }
                    }
                }
            }
            if (scratch) memset(scratch.contents, 0, 16);
            clamped_at = calloc(indirect, sizeof(u64));
        }
        static u64 tlab_serial[32];
        static __strong id<MTLBuffer> tlab_buf[32];
        id<MTLBuffer> tlab = nil;
        uint8_t *tlab_ptr = NULL;
        u64 tlab_cap = 0, tlab_used = 0;
        int tlab_slot = -1;
        if (tlab_bytes) {
            for (int i = 0; i < 32; i++) {
                if (tlab_buf[i] && tlab_serial[i] <= done_serial && tlab_buf[i].length >= tlab_bytes) {
                    tlab = tlab_buf[i];
                    tlab_slot = i;
                    break;
                }
            }
            if (!tlab) {
                u64 want = (tlab_bytes + 262143) & ~262143ull;
                if (want < 1048576) want = 1048576;
                tlab = [device newBufferWithLength:want options:MTLResourceStorageModeShared | MTLResourceHazardTrackingModeUntracked];
                if (tlab) {
                    for (int i = 0; i < 32; i++) {
                        if (!tlab_buf[i] || tlab_serial[i] <= done_serial) {
                            tlab_buf[i] = tlab;
                            tlab_slot = i;
                            break;
                        }
                    }
                }
            }
            if (tlab) {
                tlab_ptr = (uint8_t *)tlab.contents;
                tlab_cap = tlab.length;
            }
        }
        u64 at = 0;
        int ok = 1;
        while (at < a->words) {
            u64 header = w[at];
            u64 kind = header & 0xffff, len = (header >> 16) & 0xffff;
            if (len == 0 || at + len > a->words) { ok = 0; break; }
            const u64 *o = w + at + 1;
            switch (kind) {
            case K_INDIRECT: {
                if (len != 17) { ok = 0; break; }
                u64 k = indirect_seen++, records = o[4];
                if (!records) { rect_expanded_next = 0; break; }
                u64 off = ~0ull;
                if (o[0] == 2) {
                    COMPUTE
                    if (clamped_at && clamped_at[k]) {
                        off = clamped_at[k];
                    } else if (scratch && clamped_at) {
                        // Batch consecutive kind-2 K_INDIRECTs; under `conc_mode`, also batch
                        // across intervening K_DISPATCHes in the same barrier-free compute run
                        // (D3D12 mandates a ResourceBarrier before ExecuteIndirect reads GPU-written args).
                        u64 n_jobs = 0;
                        for (u64 si = at, sk = k; si < a->words;) {
                            u64 sh = w[si], sl = (sh >> 16) & 0xffff, skind = sh & 0xffff;
                            if (sl == 0) break;
                            if (skind == K_INDIRECT && sl == 17 && w[si + 1] == 2) {
                                if (!clamped_at[sk] && w[si + 5] && w[si + 2]) n_jobs++;
                                sk++;
                            } else if (conc_mode && skind == K_DISPATCH) {
                                // Continue scanning across barrier-free compute dispatches.
                            } else {
                                break;
                            }
                            si += sl;
                        }
                        if (n_jobs > 0) {
                            u64 jobs_off = scratch_used;
                            scratch_used += n_jobs * sizeof(struct clamp_job);
                            struct clamp_job *jobs = (struct clamp_job *)((uint8_t *)scratch.contents + jobs_off);
                            u64 ji = 0;
                            for (u64 si = at, sk = k; si < a->words && ji < n_jobs;) {
                                u64 sh = w[si], sl = (sh >> 16) & 0xffff, skind = sh & 0xffff;
                                if (sl == 0) break;
                                if (skind == K_INDIRECT && sl == 17 && w[si + 1] == 2) {
                                    const u64 *co = w + si + 1;
                                    if (!clamped_at[sk] && co[4] && co[1]) {
                                        u64 out_off = scratch_used;
                                        scratch_used += (co[4] * 20 + 15) & ~15ull;
                                        __unsafe_unretained id<MTLBuffer> inb = OBJ(co[1]);
                                        __unsafe_unretained id<MTLBuffer> cntb = co[5] ? OBJ(co[5]) : nil;
                                        jobs[ji++] = (struct clamp_job){
                                            .in_gpu = inb.gpuAddress + co[2],
                                            .count_gpu = cntb ? (cntb.gpuAddress + co[6]) : 0,
                                            .out_off = (uint32_t)out_off,
                                            .kind = 2,
                                            .stride = (uint32_t)co[3],
                                            .records = (uint32_t)co[4],
                                            .counted = co[5] != 0,
                                            .widest = (uint32_t)co[7],
                                            .vertices = 0,
                                            ._pad = 0,
                                        };
                                        clamped_at[sk] = out_off;
                                    }
                                    sk++;
                                } else if (conc_mode && skind == K_DISPATCH) {
                                } else {
                                    break;
                                }
                                si += sl;
                            }
                            if (compute_dirty) {
                                [compute memoryBarrierWithScope:MTLBarrierScopeBuffers | MTLBarrierScopeTextures];
                                compute_dirty = 0;
                            }
                            PROF_COMPUTE_STEP(PROF_CLAMP, 0, "clamp:compute");
                            dispatch_clamp_batch(compute, scratch, jobs_off, ji);
                            // End and restart the compute encoder so the indirect command
                            // processor waits on the MTLFence before reading clamped args
                            // from `scratch` (`MTLBarrierScopeBuffers` only orders shader
                            // buffer reads, not indirect dispatch fetches).
                            END_COMPUTE
                            EPOCH_BARRIER;
                            COMPUTE
                        }
                        off = clamped_at[k] ? clamped_at[k] : ~0ull;
                    }
                    if (off == ~0ull) break;
                    PROF_COMPUTE_STEP(PROF_COMPUTE, o[8], NULL);
                    if (cur_cpipe != o[8]) { [compute setComputePipelineState:OBJ(o[8])]; cur_cpipe = o[8]; }
                    if (o[9] && cur_ch0 != o[9]) { [compute setBuffer:OBJ(o[9]) offset:0 atIndex:0]; cur_ch0 = o[9]; }
                    if (o[10] && cur_ch1 != o[10]) { [compute setBuffer:OBJ(o[10]) offset:0 atIndex:1]; cur_ch1 = o[10]; }
                    if (tlab_ptr && o[12] && tlab_used + o[12] <= tlab_cap) {
                        u64 toff = tlab_used;
                        memcpy(tlab_ptr + toff, (const void *)(uintptr_t)o[11], o[12]);
                        tlab_used += (o[12] + 15) & ~15ull;
                        if (!cur_ctlab) { [compute setBuffer:tlab offset:toff atIndex:2]; cur_ctlab = 1; }
                        else [compute setBufferOffset:toff atIndex:2];
                    } else {
                        [compute setBytes:(const void *)(uintptr_t)o[11] length:o[12] atIndex:2];
                        cur_ctlab = 0;
                    }
                    for (u64 r = 0; r < records; r++)
                        [compute dispatchThreadgroupsWithIndirectBuffer:scratch indirectBufferOffset:off + 20 * r
                                                 threadsPerThreadgroup:MTLSizeMake(o[13], o[14], o[15])];
                    compute_dirty = 1;
                    break;
                }
                if (!render) { ok = 0; break; }
                off = clamped_at ? clamped_at[k] : 0;
                if (!off || off == ~0ull) { rect_expanded_next = 0; break; }
                render_dirty = 1;
                if (__builtin_expect(prof_active, 0)) {
                    prof_note_render_draw(&rprof, cur_rpipe);
                    if (records > 1) rprof.ops += records - 1;
                }
                if (o[0] == 4 || o[0] == 5) {
                    uint32_t vertices = (uint32_t)o[8], prims = (uint32_t)o[9];
                    if (!vertices || !prims) break;
                    struct draw_info info = {
                        .index_type = (uint16_t)(o[0] == 5 ? o[11] : 0), .topology = 3,
                        .primitives_per_mesh_group = (uint16_t)prims, .object_group_vertices = (uint16_t)vertices,
                        .mesh_group_primitives = (uint16_t)prims, .geometry_instances = (uint16_t)(o[10] ? o[10] : 1),
                        .index_buffer = o[0] == 5 ? o[12] : 0,
                    };
                    [render setObjectBytes:&info length:sizeof(info) atIndex:5];
                    [render setMeshBytes:&info length:sizeof(info) atIndex:5];
                    for (u64 r = 0; r < records; r++) {
                        u64 rec = off + 32 * r;
                        [render setObjectBuffer:scratch offset:rec atIndex:4];
                        [render drawMeshThreadgroupsWithIndirectBuffer:scratch indirectBufferOffset:rec + 20
                                           threadsPerObjectThreadgroup:MTLSizeMake(vertices, 1, 1)
                                             threadsPerMeshThreadgroup:MTLSizeMake(prims, 1, 1)];
                    }
                    break;
                }
                for (u64 r = 0; r < records; r++) {
                    u64 rec = off + 20 * r;
                    if (o[0] == 0 || (o[0] == 1 && rect_expanded_next))
                        [render drawPrimitives:(MTLPrimitiveType)o[8] indirectBuffer:scratch indirectBufferOffset:rec];
                    else if (o[0] == 1)
                        [render drawIndexedPrimitives:(MTLPrimitiveType)o[8] indexType:o[9] ? MTLIndexTypeUInt32 : MTLIndexTypeUInt16
                                          indexBuffer:OBJ(o[10]) indexBufferOffset:o[11] indirectBuffer:scratch indirectBufferOffset:rec];
                    else
                        [render drawMeshThreadgroupsWithIndirectBuffer:scratch indirectBufferOffset:rec
                                           threadsPerObjectThreadgroup:MTLSizeMake(1, 1, 1)
                                             threadsPerMeshThreadgroup:MTLSizeMake(o[8], o[9], o[10])];
                }
                rect_expanded_next = 0;
                break;
            }
            case K_DISPATCH:
                if (len != 12) { ok = 0; break; }
                COMPUTE
                PROF_COMPUTE_STEP(PROF_COMPUTE, o[0], NULL);
                if (cur_cpipe != o[0]) { [compute setComputePipelineState:OBJ(o[0])]; cur_cpipe = o[0]; }
                if (o[1] && cur_ch0 != o[1]) { [compute setBuffer:OBJ(o[1]) offset:0 atIndex:0]; cur_ch0 = o[1]; }
                if (o[2] && cur_ch1 != o[2]) { [compute setBuffer:OBJ(o[2]) offset:0 atIndex:1]; cur_ch1 = o[2]; }
                if (tlab_ptr && o[4] && tlab_used + o[4] <= tlab_cap) {
                    u64 toff = tlab_used;
                    memcpy(tlab_ptr + toff, (const void *)(uintptr_t)o[3], o[4]);
                    tlab_used += (o[4] + 15) & ~15ull;
                    if (!cur_ctlab) { [compute setBuffer:tlab offset:toff atIndex:2]; cur_ctlab = 1; }
                    else [compute setBufferOffset:toff atIndex:2];
                } else {
                    [compute setBytes:(const void *)(uintptr_t)o[3] length:o[4] atIndex:2];
                    cur_ctlab = 0;
                }
                [compute dispatchThreadgroups:MTLSizeMake(o[5], o[6], o[7])
                        threadsPerThreadgroup:MTLSizeMake(o[8], o[9], o[10])];
                compute_dirty = 1;
                break;
            case K_BARRIER:
                // Inside a compute encoder or a render pass, a memory barrier;
                // under `conc_mode`, close any open compute encoder and advance the
                // epoch so a following blit or render pass cannot overlap with it.
                if (compute) {
                    if (conc_mode) {
                        END_COMPUTE
                        EPOCH_BARRIER;
                    } else if (compute_dirty) {
                        [compute memoryBarrierWithScope:MTLBarrierScopeBuffers | MTLBarrierScopeTextures];
                        compute_dirty = 0;
                    }
                } else if (render) {
                    if (conc_mode && written_mask) {
                        for (int _fi = 0; _fi < CONC_FENCE_N; _fi++) {
                            if (written_mask & (1u << _fi))
                                [render waitForFence:conc_fences[wbank][_fi] beforeStages:ALL_RENDER];
                        }
                        wait_bank = wbank;
                        wait_mask = written_mask;
                        wbank ^= 1;
                        written_mask = 0;
                        wait_global = 0;
                    }
                    if (render_dirty) {
                        [render memoryBarrierWithScope:MTLBarrierScopeBuffers | MTLBarrierScopeTextures
                                           afterStages:ALL_RENDER
                                          beforeStages:ALL_RENDER];
                        render_dirty = 0;
                    }
                } else {
                    END_BLIT
                    EPOCH_BARRIER;
                }
                break;
            case K_COPY:
                if (len != 6) { ok = 0; break; }
                if (conc_mode && (!blit || written_mask)
                    && (epoch_res_conflicts(epoch_res, epoch_res_n, o[0], ~0ull)
                        || epoch_res_conflicts(epoch_res, epoch_res_n, o[2], ~0ull))) {
                    END_COMPUTE END_RENDER END_BLIT EPOCH_BARRIER;
                }
                BLIT
                if (conc_mode) {
                    epoch_res_add(epoch_res, &epoch_res_n, o[0], ~0ull);
                    epoch_res_add(epoch_res, &epoch_res_n, o[2], ~0ull);
                }
                if (__builtin_expect(prof_active, 0)) prof_note_blit_trk(&bprof, PROF_BLIT, 8);
                [blit copyFromBuffer:OBJ(o[0]) sourceOffset:o[1] toBuffer:OBJ(o[2]) destinationOffset:o[3] size:o[4]];
                break;
            case K_FILL:
                if (len != 5) { ok = 0; break; }
                if (conc_mode && (!blit || written_mask)
                    && epoch_res_conflicts(epoch_res, epoch_res_n, o[0], ~0ull)) {
                    END_COMPUTE END_RENDER END_BLIT EPOCH_BARRIER;
                }
                BLIT
                if (conc_mode) epoch_res_add(epoch_res, &epoch_res_n, o[0], ~0ull);
                if (__builtin_expect(prof_active, 0)) prof_note_blit_trk(&bprof, PROF_BLIT, 16);
                [blit fillBuffer:OBJ(o[0]) range:NSMakeRange(o[1], o[2]) value:(uint8_t)o[3]];
                break;
            case K_PASS: {
                if (len != 53) { ok = 0; break; }
                END_BLIT
                END_RENDER
                int did_prepass = 0;
                // The pass's indirect draws, clamped in one batched compute dispatch before it starts.
                if (clamped_at && scratch) {
                    u64 n_jobs = 0;
                    for (u64 i = at + len; i < a->words;) {
                        u64 h = w[i], l = (h >> 16) & 0xffff;
                        if (l == 0 || (h & 0xffff) == K_END_PASS || (h & 0xffff) == K_PASS) break;
                        if ((h & 0xffff) == K_INDIRECT && l == 17 && w[i + 1] != 2 && w[i + 5] && w[i + 2]) n_jobs++;
                        i += l;
                    }
                    if (n_jobs > 0) {
                        u64 jobs_off = scratch_used;
                        scratch_used += n_jobs * sizeof(struct clamp_job);
                        struct clamp_job *jobs = (struct clamp_job *)((uint8_t *)scratch.contents + jobs_off);
                        u64 ji = 0;
                        for (u64 i = at + len, k = indirect_seen; i < a->words && ji < n_jobs;) {
                            u64 h = w[i], l = (h >> 16) & 0xffff;
                            if (l == 0 || (h & 0xffff) == K_END_PASS || (h & 0xffff) == K_PASS) break;
                            if ((h & 0xffff) == K_INDIRECT && l == 17) {
                                const u64 *c = w + i + 1;
                                if (c[0] != 2 && c[4] && c[1]) {
                                    u64 rec_bytes = c[0] >= 4 ? 32 : 20;
                                    u64 out_off = scratch_used;
                                    scratch_used += (c[4] * rec_bytes + 15) & ~15ull;
                                    __unsafe_unretained id<MTLBuffer> inb = OBJ(c[1]);
                                    __unsafe_unretained id<MTLBuffer> cntb = c[5] ? OBJ(c[5]) : nil;
                                    jobs[ji++] = (struct clamp_job){
                                        .in_gpu = inb.gpuAddress + c[2],
                                        .count_gpu = cntb ? (cntb.gpuAddress + c[6]) : 0,
                                        .out_off = (uint32_t)out_off,
                                        .kind = (uint32_t)c[0],
                                        .stride = (uint32_t)c[3],
                                        .records = (uint32_t)c[4],
                                        .counted = c[5] != 0,
                                        .widest = (uint32_t)c[7],
                                        .vertices = (uint32_t)(c[0] >= 4 ? c[8] : 0),
                                        ._pad = 0,
                                    };
                                    clamped_at[k] = out_off;
                                }
                                k++;
                            }
                            i += l;
                        }
                        COMPUTE
                        if (compute_dirty) {
                            [compute memoryBarrierWithScope:MTLBarrierScopeBuffers | MTLBarrierScopeTextures];
                            compute_dirty = 0;
                        }
                        PROF_COMPUTE_STEP(PROF_CLAMP, 0, "clamp:render");
                        dispatch_clamp_batch(compute, scratch, jobs_off, ji);
                        did_prepass = 1;
                        RESET_COMPUTE_CACHE();
                    }
                    // GPU-side indirect RECTANGLE_LIST vertex expansion right after clamping.
                    if (rect_scratch && rect_offs) {
                        u64 n_rects_pass = 0;
                        for (u64 i = at + len; i < a->words;) {
                            u64 h = w[i], l = (h >> 16) & 0xffff;
                            if (l == 0 || (h & 0xffff) == K_END_PASS || (h & 0xffff) == K_PASS) break;
                            if ((h & 0xffff) == K_EXPAND_RECTS_INDIRECT && l >= 9) n_rects_pass++;
                            i += l;
                        }
                        if (n_rects_pass > 0) {
                            id<MTLComputePipelineState> ep = expand_rects_pipeline(0);
                            id<MTLComputePipelineState> rp = expand_rects_pipeline(1);
                            COMPUTE
                            PROF_COMPUTE_STEP(PROF_EXPAND_RECTS, 0, "expand_rects");
                            did_prepass = 1;
                            [compute memoryBarrierWithScope:MTLBarrierScopeBuffers];
                            for (u64 i = at + len, k = indirect_seen; i < a->words;) {
                                u64 h = w[i], l = (h >> 16) & 0xffff;
                                if (l == 0 || (h & 0xffff) == K_END_PASS || (h & 0xffff) == K_PASS) break;
                                if ((h & 0xffff) == K_EXPAND_RECTS_INDIRECT && l >= 9) {
                                    // Find the immediately following K_INDIRECT's clamped slot `k` and rewrite once.
                                    u64 group_start = i, group_end = i;
                                    u64 min_max_rects = ~0ull;
                                    uint32_t group_indexed = 0;
                                    while (group_end < a->words) {
                                        u64 gh = w[group_end], gl = (gh >> 16) & 0xffff;
                                        if (gl == 0 || (gh & 0xffff) != K_EXPAND_RECTS_INDIRECT || gl < 9) break;
                                        if (w[group_end + 5] < min_max_rects) min_max_rects = w[group_end + 5];
                                        if ((w[group_end + 1] >> 33) & 1u) group_indexed = 1;
                                        group_end += gl;
                                    }
                                    u64 args_off = (k < indirect) ? clamped_at[k] : 0;
                                    for (u64 gi = group_start; gi < group_end;) {
                                        u64 gl = (w[gi] >> 16) & 0xffff;
                                        const u64 *ro = w + gi + 1;
                                        u64 stride = ro[3] & 0xffffffffu, src_verts = ro[3] >> 32;
                                        u64 max_rects = ro[4], elen = ro[5];
                                        uint32_t is_idx = (uint32_t)((ro[0] >> 33) & 1u);
                                        uint32_t wide_idx = (uint32_t)((ro[0] >> 32) & 1u);
                                        if (elen > 16) elen = 16;
                                        u64 out_b = (max_rects * 6ull * stride + 15) & ~15ull;
                                        u64 out_off = rect_scratch_used;
                                        rect_scratch_used += out_b;
                                        if (rect_prepped < rect_expands) rect_offs[rect_prepped++] = out_off;
                                        if (ep && args_off && ro[1] && (!is_idx || ro[6]) && max_rects > 0 && stride > 0) {
                                            struct rect_expand_params prm = {0};
                                            prm.stride = (uint32_t)stride;
                                            prm.max_rects = (uint32_t)max_rects;
                                            prm.elems_len = (uint32_t)elen;
                                            prm.indexed = is_idx ? (wide_idx ? 2u : 1u) : 0u;
                                            prm.src_verts = (uint32_t)src_verts;
                                            for (u64 ei = 0; ei < elen; ei++) {
                                                u64 ew = ro[8 + ei];
                                                prm.elem_off[ei] = (uint32_t)(ew & 0xffffffffu);
                                                prm.elem_kind[ei] = (uint32_t)((ew >> 32) & 0xffu);
                                                prm.elem_n[ei] = (uint32_t)((ew >> 40) & 0xffu);
                                            }
                                            [compute setComputePipelineState:ep];
                                            [compute setBuffer:scratch offset:args_off atIndex:0];
                                            [compute setBuffer:OBJ(ro[1]) offset:ro[2] atIndex:1];
                                            [compute setBuffer:rect_scratch offset:out_off atIndex:2];
                                            [compute setBytes:&prm length:sizeof(prm) atIndex:3];
                                            [compute setBuffer:(is_idx ? OBJ(ro[6]) : scratch) offset:(is_idx ? ro[7] : 0) atIndex:4];
                                            [compute dispatchThreadgroups:MTLSizeMake((max_rects + 63) / 64, 1, 1)
                                                    threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
                                        }
                                        gi += gl;
                                    }
                                    if (rp && args_off && min_max_rects != ~0ull) {
                                        struct rect_rewrite_params rw = { (uint32_t)min_max_rects, group_indexed };
                                        [compute memoryBarrierWithScope:MTLBarrierScopeBuffers];
                                        [compute setComputePipelineState:rp];
                                        [compute setBuffer:scratch offset:args_off atIndex:0];
                                        [compute setBytes:&rw length:sizeof(rw) atIndex:1];
                                        [compute dispatchThreadgroups:MTLSizeMake(1, 1, 1)
                                                threadsPerThreadgroup:MTLSizeMake(1, 1, 1)];
                                        [compute memoryBarrierWithScope:MTLBarrierScopeBuffers];
                                    }
                                    RESET_COMPUTE_CACHE();
                                    i = group_end;
                                    continue;
                                }
                                if ((h & 0xffff) == K_INDIRECT && l == 17) k++;
                                i += l;
                            }
                        }
                    }
                }
                END_COMPUTE
                if (conc_mode) {
                    int conflict = did_prepass;
                    if (!conflict) {
                        for (int i = 0; i < 8 && !conflict; i++) {
                            const u64 *c = o + 5 * i;
                            if (c[0] && epoch_res_conflicts(epoch_res, epoch_res_n, c[0], c[1] & 0xffffffffu)) conflict = 1;
                        }
                        if (!conflict && o[40] && epoch_res_conflicts(epoch_res, epoch_res_n, o[40], o[41] & 0xffffffffu)) conflict = 1;
                        if (!conflict && o[44] && epoch_res_conflicts(epoch_res, epoch_res_n, o[44], o[45] & 0xffffffffu)) conflict = 1;
                    }
                    if (conflict) EPOCH_BARRIER;
                    for (int i = 0; i < 8; i++) {
                        const u64 *c = o + 5 * i;
                        if (c[0]) epoch_res_add(epoch_res, &epoch_res_n, c[0], c[1] & 0xffffffffu);
                    }
                    if (o[40]) epoch_res_add(epoch_res, &epoch_res_n, o[40], o[41] & 0xffffffffu);
                    if (o[44]) epoch_res_add(epoch_res, &epoch_res_n, o[44], o[45] & 0xffffffffu);
                    ENSURE_FENCE_SLOT
                }
                MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
                static const MTLLoadAction loads[3] = {MTLLoadActionLoad, MTLLoadActionClear, MTLLoadActionDontCare};
                static const MTLStoreAction stores[2] = {MTLStoreActionStore, MTLStoreActionDontCare};
                for (int i = 0; i < 8; i++) {
                    const u64 *c = o + 5 * i;
                    if (!c[0]) continue;
                    __unsafe_unretained MTLRenderPassColorAttachmentDescriptor *d = pass.colorAttachments[i];
                    __unsafe_unretained id<MTLTexture> ct = OBJ(c[0]);
                    d.texture = ct;
                    d.level = c[1] & 0xffff;
                    // A 3D texture's slices are its depth planes.
                    if (ct.textureType == MTLTextureType3D) d.depthPlane = c[1] >> 16 & 0xffff;
                    else d.slice = c[1] >> 16 & 0xffff;
                    d.loadAction = loads[(c[2] & 0xff) % 3];
                    d.storeAction = stores[(c[2] >> 8 & 0xff) % 2];
                    d.clearColor = MTLClearColorMake(as_float(c[3]), as_float(c[3] >> 32), as_float(c[4]), as_float(c[4] >> 32));
                }
                const u64 *dp = o + 40, *st = o + 44;
                if (dp[0]) {
                    __unsafe_unretained MTLRenderPassDepthAttachmentDescriptor *da = pass.depthAttachment;
                    da.texture = OBJ(dp[0]);
                    da.level = dp[1] & 0xffff;
                    da.slice = dp[1] >> 16 & 0xffff;
                    da.loadAction = loads[(dp[2] & 0xff) % 3];
                    da.storeAction = stores[(dp[2] >> 8 & 0xff) % 2];
                    da.clearDepth = as_float(dp[3]);
                }
                if (st[0]) {
                    __unsafe_unretained MTLRenderPassStencilAttachmentDescriptor *sa = pass.stencilAttachment;
                    sa.texture = OBJ(st[0]);
                    sa.level = st[1] & 0xffff;
                    sa.slice = st[1] >> 16 & 0xffff;
                    sa.loadAction = loads[(st[2] & 0xff) % 3];
                    sa.storeAction = stores[(st[2] >> 8 & 0xff) % 2];
                    sa.clearStencil = (uint32_t)st[3];
                }
                if (__builtin_expect(inspect_frame > 0 && inspect_cur_frame == inspect_frame, 0)) {
                    u64 pseq = ++inspect_pass_seq;
                    char line[512];
                    int pos = snprintf(line, sizeof(line), "victory_metal: inspect[f=%llu pass=%llu] %llux%llu",
                                       inspect_cur_frame, pseq, o[48], o[49]);
                    for (int i = 0; i < 8; i++) {
                        const u64 *c = o + 5 * i;
                        if (!c[0] || pos >= (int)sizeof(line) - 64) continue;
                        __unsafe_unretained id<MTLTexture> ct = OBJ(c[0]);
                        pos += snprintf(line + pos, sizeof(line) - (size_t)pos,
                                        " C%d=%#llx(%s/%lu %lux%lu%s)",
                                        i, c[0], inspect_fmt_name(ct.pixelFormat), (unsigned long)ct.pixelFormat,
                                        (unsigned long)ct.width, (unsigned long)ct.height,
                                        inspect_candidate_tag(ct.pixelFormat, ct.width, ct.height, 0));
                    }
                    if (dp[0] && pos < (int)sizeof(line) - 64) {
                        __unsafe_unretained id<MTLTexture> dt = OBJ(dp[0]);
                        pos += snprintf(line + pos, sizeof(line) - (size_t)pos,
                                        " D=%#llx(%s/%lu %lux%lu%s)",
                                        dp[0], inspect_fmt_name(dt.pixelFormat), (unsigned long)dt.pixelFormat,
                                        (unsigned long)dt.width, (unsigned long)dt.height,
                                        inspect_candidate_tag(dt.pixelFormat, dt.width, dt.height, 1));
                    }
                    fprintf(stderr, "%s\n", line);
                }
                // A pass with no attachment (rasterizing for its side effects)
                // needs its size and sample count given.
                pass.renderTargetWidth = o[48];
                pass.renderTargetHeight = o[49];
                pass.defaultRasterSampleCount = o[50] ? o[50] : 1;
                if (o[51] > 1) pass.renderTargetArrayLength = o[51];
                int32_t rs0 = -1, rs1 = -1, rs2 = -1, rs3 = -1;
                if (__builtin_expect(prof_active, 0)) {
                    if (prof_sb && pcb->sample_count + 4 <= PROF_MAX_SAMPLES) {
                        rs0 = (int32_t)pcb->sample_count; rs1 = rs0 + 1; rs2 = rs0 + 2; rs3 = rs0 + 3;
                        pcb->sample_count += 4;
                        pass.sampleBufferAttachments[0].sampleBuffer = prof_sb;
                        pass.sampleBufferAttachments[0].startOfVertexSampleIndex = (NSUInteger)rs0;
                        pass.sampleBufferAttachments[0].endOfVertexSampleIndex = (NSUInteger)rs1;
                        pass.sampleBufferAttachments[0].startOfFragmentSampleIndex = (NSUInteger)rs2;
                        pass.sampleBufferAttachments[0].endOfFragmentSampleIndex = (NSUInteger)rs3;
                    } else if (prof_sb) {
                        pcb->overflow++;
                    }
                }
                render = [commands renderCommandEncoderWithDescriptor:pass];
                if (!render) { ok = 0; break; }
                if (__builtin_expect(prof_active, 0)) {
                    memset(&rprof, 0, sizeof(rprof));
                    rprof.active = 1; rprof.w = o[48]; rprof.h = o[49];
                    rprof.s0 = rs0; rprof.s1 = rs1; rprof.s2 = rs2; rprof.s3 = rs3;
                }
                RESET_RENDER_CACHE();
                WAIT_RENDER(render);
                pass_w = o[48];
                pass_h = o[49];
                break;
            }
            case K_END_PASS:
                END_RENDER
                break;
            case K_RENDER_PIPELINE:
                if (len != 3 || !render) { ok = 0; break; }
                if (cur_rpipe != o[0]) { [render setRenderPipelineState:OBJ(o[0])]; cur_rpipe = o[0]; }
                if (cur_rdstate != o[1]) { [render setDepthStencilState:o[1] ? OBJ(o[1]) : default_depth]; cur_rdstate = o[1]; }
                break;
            case K_RASTER:
                if (len != 8 || !render) { ok = 0; break; }
                if (!cur_has_raster || memcmp(cur_raster, o, sizeof(cur_raster)) != 0) {
                    memcpy(cur_raster, o, sizeof(cur_raster));
                    cur_has_raster = 1;
                    [render setCullMode:(MTLCullMode)o[0]];
                    [render setFrontFacingWinding:(MTLWinding)o[1]];
                    [render setTriangleFillMode:(MTLTriangleFillMode)o[2]];
                    [render setDepthBias:as_float(o[3]) slopeScale:as_float(o[4]) clamp:as_float(o[5])];
                    [render setDepthClipMode:(MTLDepthClipMode)o[6]];
                }
                break;
            case K_VIEWPORTS: {
                if (len < 2 || !render || len != 2 + 3 * o[0] || o[0] > 16) { ok = 0; break; }
                MTLViewport v[16];
                for (u64 i = 0; i < o[0]; i++) {
                    const u64 *x = o + 1 + 3 * i;
                    v[i] = (MTLViewport){as_float(x[0]), as_float(x[0] >> 32), as_float(x[1]), as_float(x[1] >> 32),
                                         as_float(x[2]), as_float(x[2] >> 32)};
                }
                [render setViewports:v count:o[0]];
                break;
            }
            case K_SCISSORS: {
                if (len < 2 || !render || len != 2 + 2 * o[0] || o[0] > 16) { ok = 0; break; }
                MTLScissorRect r[16];
                for (u64 i = 0; i < o[0]; i++) {
                    const u64 *x = o + 1 + 2 * i;
                    NSUInteger sx = (NSUInteger)(x[0] & 0xffffffff), sy = (NSUInteger)(x[0] >> 32);
                    NSUInteger sw = (NSUInteger)(x[1] & 0xffffffff), sh = (NSUInteger)(x[1] >> 32);
                    if (pass_w && sx > pass_w) sx = pass_w;
                    if (pass_h && sy > pass_h) sy = pass_h;
                    if (pass_w && sx + sw > pass_w) sw = pass_w - sx;
                    if (pass_h && sy + sh > pass_h) sh = pass_h - sy;
                    r[i] = (MTLScissorRect){sx, sy, sw, sh};
                }
                [render setScissorRects:r count:o[0]];
                break;
            }
            case K_BLEND_COLOR:
                if (len != 3 || !render) { ok = 0; break; }
                if (!cur_has_blend || cur_blend[0] != o[0] || cur_blend[1] != o[1]) {
                    cur_blend[0] = o[0]; cur_blend[1] = o[1]; cur_has_blend = 1;
                    [render setBlendColorRed:as_float(o[0]) green:as_float(o[0] >> 32) blue:as_float(o[1]) alpha:as_float(o[1] >> 32)];
                }
                break;
            case K_STENCIL_REF:
                if (len != 3 || !render) { ok = 0; break; }
                if (!cur_has_sref || cur_sref[0] != o[0] || cur_sref[1] != o[1]) {
                    cur_sref[0] = o[0]; cur_sref[1] = o[1]; cur_has_sref = 1;
                    [render setStencilFrontReferenceValue:(uint32_t)o[0] backReferenceValue:(uint32_t)o[1]];
                }
                break;
            case K_ARGS: {
                if (len != 6 || !render) { ok = 0; break; }
                const void *bytes = (const void *)(uintptr_t)o[1];
                int use_tlab = (tlab_ptr && o[2] && tlab_used + o[2] <= tlab_cap);
                u64 toff = 0;
                if (use_tlab) {
                    toff = tlab_used;
                    memcpy(tlab_ptr + toff, bytes, o[2]);
                    tlab_used += (o[2] + 15) & ~15ull;
                }
                switch (o[0]) {
                case 0:
                    if (o[3] && cur_rh[0][0] != o[3]) { [render setVertexBuffer:OBJ(o[3]) offset:0 atIndex:0]; cur_rh[0][0] = o[3]; }
                    if (o[4] && cur_rh[0][1] != o[4]) { [render setVertexBuffer:OBJ(o[4]) offset:0 atIndex:1]; cur_rh[0][1] = o[4]; }
                    if (use_tlab) {
                        if (!cur_rtlab[0]) { [render setVertexBuffer:tlab offset:toff atIndex:2]; cur_rtlab[0] = 1; }
                        else [render setVertexBufferOffset:toff atIndex:2];
                    } else { [render setVertexBytes:bytes length:o[2] atIndex:2]; cur_rtlab[0] = 0; }
                    break;
                case 1:
                    if (o[3] && cur_rh[1][0] != o[3]) { [render setFragmentBuffer:OBJ(o[3]) offset:0 atIndex:0]; cur_rh[1][0] = o[3]; }
                    if (o[4] && cur_rh[1][1] != o[4]) { [render setFragmentBuffer:OBJ(o[4]) offset:0 atIndex:1]; cur_rh[1][1] = o[4]; }
                    if (use_tlab) {
                        if (!cur_rtlab[1]) { [render setFragmentBuffer:tlab offset:toff atIndex:2]; cur_rtlab[1] = 1; }
                        else [render setFragmentBufferOffset:toff atIndex:2];
                    } else { [render setFragmentBytes:bytes length:o[2] atIndex:2]; cur_rtlab[1] = 0; }
                    break;
                case 2:
                    if (o[3] && cur_rh[2][0] != o[3]) { [render setMeshBuffer:OBJ(o[3]) offset:0 atIndex:0]; cur_rh[2][0] = o[3]; }
                    if (o[4] && cur_rh[2][1] != o[4]) { [render setMeshBuffer:OBJ(o[4]) offset:0 atIndex:1]; cur_rh[2][1] = o[4]; }
                    if (use_tlab) {
                        if (!cur_rtlab[2]) { [render setMeshBuffer:tlab offset:toff atIndex:2]; cur_rtlab[2] = 1; }
                        else [render setMeshBufferOffset:toff atIndex:2];
                    } else { [render setMeshBytes:bytes length:o[2] atIndex:2]; cur_rtlab[2] = 0; }
                    break;
                case 3:
                    if (o[3] && cur_rh[3][0] != o[3]) { [render setObjectBuffer:OBJ(o[3]) offset:0 atIndex:0]; cur_rh[3][0] = o[3]; }
                    if (o[4] && cur_rh[3][1] != o[4]) { [render setObjectBuffer:OBJ(o[4]) offset:0 atIndex:1]; cur_rh[3][1] = o[4]; }
                    if (use_tlab) {
                        if (!cur_rtlab[3]) { [render setObjectBuffer:tlab offset:toff atIndex:2]; cur_rtlab[3] = 1; }
                        else [render setObjectBufferOffset:toff atIndex:2];
                    } else { [render setObjectBytes:bytes length:o[2] atIndex:2]; cur_rtlab[3] = 0; }
                    break;
                default:
                    ok = 0;
                }
                break;
            }
            case K_DRAW:
                if (len != 6 || !render) { ok = 0; break; }
                render_dirty = 1;
                if (__builtin_expect(prof_active, 0)) prof_note_render_draw(&rprof, cur_rpipe);
                [render drawPrimitives:(MTLPrimitiveType)o[0] vertexStart:o[1] vertexCount:o[2] instanceCount:o[3] baseInstance:o[4]];
                break;
            case K_DRAW_INDEXED:
                if (len != 9 || !render) { ok = 0; break; }
                render_dirty = 1;
                if (__builtin_expect(prof_active, 0)) prof_note_render_draw(&rprof, cur_rpipe);
                [render drawIndexedPrimitives:(MTLPrimitiveType)o[0] indexCount:o[1]
                                    indexType:o[2] ? MTLIndexTypeUInt32 : MTLIndexTypeUInt16
                                  indexBuffer:OBJ(o[3]) indexBufferOffset:o[4]
                                instanceCount:o[5] baseVertex:(NSInteger)o[6] baseInstance:o[7]];
                break;
            case K_UPLOAD:
                if (len != 14) { ok = 0; break; }
                if (conc_mode && (!blit || written_mask)
                    && (epoch_res_conflicts(epoch_res, epoch_res_n, o[0], ~0ull)
                        || epoch_res_conflicts(epoch_res, epoch_res_n, o[4], (o[5] & 0xffff) | ((o[6] & 0xffff) << 16)))) {
                    END_COMPUTE END_RENDER END_BLIT EPOCH_BARRIER;
                }
                BLIT
                if (conc_mode) {
                    epoch_res_add(epoch_res, &epoch_res_n, o[0], ~0ull);
                    epoch_res_add(epoch_res, &epoch_res_n, o[4], (o[5] & 0xffff) | ((o[6] & 0xffff) << 16));
                }
                if (__builtin_expect(prof_active, 0)) prof_note_blit_trk(&bprof, PROF_BLIT, 1);
                [blit copyFromBuffer:OBJ(o[0]) sourceOffset:o[1] sourceBytesPerRow:o[2] sourceBytesPerImage:o[3]
                          sourceSize:MTLSizeMake(o[10], o[11], o[12]) toTexture:OBJ(o[4]) destinationSlice:o[6]
                    destinationLevel:o[5] destinationOrigin:MTLOriginMake(o[7], o[8], o[9])];
                break;
            case K_COPY_TEXTURE:
                if (len != 16) { ok = 0; break; }
                if (conc_mode && (!blit || written_mask)
                    && (epoch_res_conflicts(epoch_res, epoch_res_n, o[0], (o[2] & 0xffff) | ((o[1] & 0xffff) << 16))
                        || epoch_res_conflicts(epoch_res, epoch_res_n, o[9], (o[11] & 0xffff) | ((o[10] & 0xffff) << 16)))) {
                    END_COMPUTE END_RENDER END_BLIT EPOCH_BARRIER;
                }
                BLIT
                if (conc_mode) {
                    epoch_res_add(epoch_res, &epoch_res_n, o[0], (o[2] & 0xffff) | ((o[1] & 0xffff) << 16));
                    epoch_res_add(epoch_res, &epoch_res_n, o[9], (o[11] & 0xffff) | ((o[10] & 0xffff) << 16));
                }
                if (__builtin_expect(prof_active, 0)) prof_note_blit_trk(&bprof, PROF_BLIT, 4);
                [blit copyFromTexture:OBJ(o[0]) sourceSlice:o[1] sourceLevel:o[2] sourceOrigin:MTLOriginMake(o[3], o[4], o[5])
                           sourceSize:MTLSizeMake(o[6], o[7], o[8]) toTexture:OBJ(o[9]) destinationSlice:o[10]
                     destinationLevel:o[11] destinationOrigin:MTLOriginMake(o[12], o[13], o[14])];
                break;
            case K_DOWNLOAD:
                if (len != 14) { ok = 0; break; }
                if (conc_mode && (!blit || written_mask)
                    && (epoch_res_conflicts(epoch_res, epoch_res_n, o[0], (o[1] & 0xffff) | ((o[2] & 0xffff) << 16))
                        || epoch_res_conflicts(epoch_res, epoch_res_n, o[9], ~0ull))) {
                    END_COMPUTE END_RENDER END_BLIT EPOCH_BARRIER;
                }
                BLIT
                if (conc_mode) {
                    epoch_res_add(epoch_res, &epoch_res_n, o[0], (o[1] & 0xffff) | ((o[2] & 0xffff) << 16));
                    epoch_res_add(epoch_res, &epoch_res_n, o[9], ~0ull);
                }
                if (__builtin_expect(prof_active, 0)) prof_note_blit_trk(&bprof, PROF_BLIT, 2);
                [blit copyFromTexture:OBJ(o[0]) sourceSlice:o[2] sourceLevel:o[1] sourceOrigin:MTLOriginMake(o[3], o[4], o[5])
                           sourceSize:MTLSizeMake(o[6], o[7], o[8]) toBuffer:OBJ(o[9]) destinationOffset:o[10]
               destinationBytesPerRow:o[11] destinationBytesPerImage:o[12]];
                break;
            case K_VERTEX_BUFFERS: {
                if (len < 2 || !render || len != 2 + 4 * o[0]) { ok = 0; break; }
                for (u64 i = 0; i < o[0]; i++) {
                    const u64 *b = o + 1 + 4 * i;
                    [render setVertexBuffer:OBJ(b[1]) offset:b[2] attributeStride:b[3] atIndex:6 + b[0]];
                }
                break;
            }
            case K_DRAW_GEOMETRY: {
                if (len != 11 || !render) { ok = 0; break; }
                uint32_t count = (uint32_t)o[2], instances = (uint32_t)o[3];
                uint32_t vertices = (uint32_t)o[7], prims = (uint32_t)o[8];
                if (!count || !instances || !vertices || !prims) break;
                // {count, instances, first, base instance} drawn, {count,
                // instances, first index, base vertex, base instance} indexed.
                uint32_t args[5] = {count, instances, (uint32_t)o[4], (uint32_t)(o[0] ? o[5] : o[6]), (uint32_t)(o[0] ? o[6] : 0)};
                struct draw_info info = {
                    .index_type = (uint16_t)o[0], .topology = 3,
                    .primitives_per_mesh_group = (uint16_t)prims, .object_group_vertices = (uint16_t)vertices,
                    .mesh_group_primitives = (uint16_t)prims, .geometry_instances = (uint16_t)(o[9] ? o[9] : 1),
                    .index_buffer = o[1],
                };
                [render setObjectBytes:args length:sizeof(args) atIndex:4];
                [render setObjectBytes:&info length:sizeof(info) atIndex:5];
                [render setMeshBytes:&info length:sizeof(info) atIndex:5];
                render_dirty = 1;
                if (__builtin_expect(prof_active, 0)) prof_note_render_draw(&rprof, cur_rpipe);
                [render drawMeshThreadgroups:MTLSizeMake((count + vertices - 1) / vertices, instances, 1)
                 threadsPerObjectThreadgroup:MTLSizeMake(vertices, 1, 1)
                   threadsPerMeshThreadgroup:MTLSizeMake(prims, 1, 1)];
                break;
            }
            case K_DRAW_MESH:
                if (len != 7 || !render) { ok = 0; break; }
                render_dirty = 1;
                if (__builtin_expect(prof_active, 0)) prof_note_render_draw(&rprof, cur_rpipe);
                [render drawMeshThreadgroups:MTLSizeMake(o[0], o[1], o[2])
                 threadsPerObjectThreadgroup:MTLSizeMake(1, 1, 1)
                   threadsPerMeshThreadgroup:MTLSizeMake(o[3], o[4], o[5])];
                break;
            case K_SYNC_DEPTH: {
                if (len != 6) { ok = 0; break; }
                u64 mode = o[0], w = o[3], h = o[4];
                if (!o[1] || !o[2] || !w || !h) break;
                END_COMPUTE
                END_BLIT
                END_RENDER
                EPOCH_BARRIER;
                static const char *const sync_tags[6] = {
                    "sync_depth:u16->d", "sync_depth:d->u16",
                    "sync_depth:u32->d", "sync_depth:d->u32",
                    "sync_depth:u8->s",  "sync_depth:s->u8",
                };
                if (mode == 1 || mode == 3 || mode == 5) {
                    // Depth/stencil -> color uint twin: compute read of depth/stencil is valid on Metal.
                    u64 pidx = mode == 1 ? 1 : (mode == 3 ? 2 : 3);
                    __unsafe_unretained id<MTLComputePipelineState> sp = sync_depth_pipeline(pidx);
                    if (!sp) break;
                    COMPUTE
                    PROF_COMPUTE_STEP(PROF_SYNC_DEPTH, 0, sync_tags[mode]);
                    if (compute_dirty) [compute memoryBarrierWithScope:MTLBarrierScopeTextures];
                    [compute setComputePipelineState:sp];
                    cur_cpipe = 0;
                    [compute setTexture:OBJ(o[1]) atIndex:0];
                    [compute setTexture:OBJ(o[2]) atIndex:1];
                    [compute dispatchThreadgroups:MTLSizeMake((w + 7) / 8, (h + 7) / 8, 1)
                            threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
                    [compute memoryBarrierWithScope:MTLBarrierScopeTextures];
                    END_COMPUTE
                    EPOCH_BARRIER;
                } else if (mode == 0 || mode == 2 || mode == 4) {
                    // Color uint twin -> depth/stencil: use blit via scratch buffer (Apple Silicon forbids
                    // compute shader writes directly to depth/stencil pixel formats).
                    __unsafe_unretained id<MTLTexture> sv = OBJ(o[1]);
                    __unsafe_unretained id<MTLTexture> dv = OBJ(o[2]);
                    __unsafe_unretained id<MTLTexture> st = sv.parentTexture ?: sv;
                    NSUInteger sl = sv.parentTexture ? sv.parentRelativeLevel : 0;
                    NSUInteger ss = sv.parentTexture ? sv.parentRelativeSlice : 0;
                    __unsafe_unretained id<MTLTexture> dt = dv.parentTexture ?: dv;
                    NSUInteger dl = dv.parentTexture ? dv.parentRelativeLevel : 0;
                    NSUInteger ds = dv.parentTexture ? dv.parentRelativeSlice : 0;
                    MTLPixelFormat dfmt = dt.pixelFormat;
                    MTLBlitOption bopt = MTLBlitOptionNone;
                    if (dfmt == MTLPixelFormatDepth32Float_Stencil8) {
                        bopt = (mode == 4) ? MTLBlitOptionStencilFromDepthStencil : MTLBlitOptionDepthFromDepthStencil;
                    }
                    if (mode == 0 && dfmt != MTLPixelFormatDepth16Unorm) {
                        // Upgraded D16 -> Depth32Float / Depth32Float_Stencil8: expand u16 to float32 in scratch.
                        __unsafe_unretained id<MTLComputePipelineState> sp = sync_depth_pipeline(0);
                        u64 bpr = ((w * 4) + 255ull) & ~255ull;
                        u64 bytes = bpr * h;
                        id<MTLBuffer> ds_buf = (sp && depth_scratch && depth_scratch.length >= bytes) ? depth_scratch : nil;
                        if (!ds_buf) break;
                        uint32_t stride = (uint32_t)(bpr / 4);
                        COMPUTE
                        PROF_COMPUTE_STEP(PROF_SYNC_DEPTH, 0, sync_tags[0]);
                        if (compute_dirty) [compute memoryBarrierWithScope:MTLBarrierScopeBuffers | MTLBarrierScopeTextures];
                        [compute setComputePipelineState:sp];
                        RESET_COMPUTE_CACHE();
                        [compute setTexture:sv atIndex:0];
                        [compute setBuffer:ds_buf offset:0 atIndex:0];
                        [compute setBytes:&stride length:sizeof(stride) atIndex:1];
                        [compute dispatchThreadgroups:MTLSizeMake((w + 7) / 8, (h + 7) / 8, 1)
                                threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
                        END_COMPUTE
                        EPOCH_BARRIER;
                        BLIT
                        if (__builtin_expect(prof_active, 0)) prof_note_blit_trk(&bprof, PROF_SYNC_DEPTH, 32);
                        [blit copyFromBuffer:ds_buf sourceOffset:0 sourceBytesPerRow:bpr sourceBytesPerImage:bytes
                                  sourceSize:MTLSizeMake(w, h, 1)
                                   toTexture:dt destinationSlice:ds destinationLevel:dl
                           destinationOrigin:MTLOriginMake(0, 0, 0) options:bopt];
                        END_BLIT
                        EPOCH_BARRIER;
                    } else {
                        u64 bpp = (mode == 0) ? 2 : (mode == 2 ? 4 : 1);
                        u64 bpr = ((w * bpp) + 255ull) & ~255ull;
                        u64 bytes = bpr * h;
                        id<MTLBuffer> ds_buf = (depth_scratch && depth_scratch.length >= bytes) ? depth_scratch : nil;
                        if (!ds_buf) break;
                        BLIT
                        if (__builtin_expect(prof_active, 0)) prof_note_blit_trk(&bprof, PROF_SYNC_DEPTH, 32);
                        [blit copyFromTexture:st sourceSlice:ss sourceLevel:sl
                                 sourceOrigin:MTLOriginMake(0, 0, 0) sourceSize:MTLSizeMake(w, h, 1)
                                     toBuffer:ds_buf destinationOffset:0
                         destinationBytesPerRow:bpr destinationBytesPerImage:bytes];
                        // Separate write and read on the untracked scratch buffer via a fence.
                        END_BLIT
                        EPOCH_BARRIER;
                        BLIT
                        if (__builtin_expect(prof_active, 0)) prof_note_blit_trk(&bprof, PROF_SYNC_DEPTH, 32);
                        [blit copyFromBuffer:ds_buf sourceOffset:0 sourceBytesPerRow:bpr sourceBytesPerImage:bytes
                                  sourceSize:MTLSizeMake(w, h, 1)
                                   toTexture:dt destinationSlice:ds destinationLevel:dl
                           destinationOrigin:MTLOriginMake(0, 0, 0) options:bopt];
                        END_BLIT
                        EPOCH_BARRIER;
                    }
                }
                break;
            }
            case K_AMBIENT: {
                if (len != 10) { ok = 0; break; }
                u64 apass = o[0];
                int use_fast = (apass == 7) || (apass == 3 && ambient_fast_enabled());
                if (use_fast) {
                    __unsafe_unretained id<MTLComputePipelineState> cp = ambient_pipeline(7);
                    __unsafe_unretained id<MTLComputePipelineState> gp = ambient_pipeline(8);
                    if (!cp || !gp || !ambient_cells || !ambient_points || !o[4] || !o[5] || !o[6]) break;
                    COMPUTE
                    PROF_COMPUTE_STEP(PROF_AMBIENT, 0, "ambient:gather_fast");
                    if (compute_dirty) [compute memoryBarrierWithScope:MTLBarrierScopeBuffers | MTLBarrierScopeTextures];
                    [compute setComputePipelineState:cp];
                    RESET_COMPUTE_CACHE();
                    [compute setBuffer:ambient_cells offset:0 atIndex:0];
                    [compute dispatchThreadgroups:MTLSizeMake(5, 1, 1) threadsPerThreadgroup:MTLSizeMake(32, 1, 1)];
                    [compute memoryBarrierWithScope:MTLBarrierScopeBuffers];
                    [compute setComputePipelineState:gp];
                    [compute setBuffer:ambient_cells offset:0 atIndex:0];
                    [compute setBuffer:ambient_points offset:0 atIndex:1];
                    [compute setBytes:(const void *)(uintptr_t)o[7] length:o[8] atIndex:2];
                    if (o[2]) [compute setTexture:OBJ(o[2]) atIndex:1];
                    [compute dispatchThreadgroups:MTLSizeMake(o[4], o[5], o[6])
                            threadsPerThreadgroup:MTLSizeMake(8, 4, 1)];
                    [compute memoryBarrierWithScope:MTLBarrierScopeBuffers | MTLBarrierScopeTextures];
                    compute_dirty = 0;
                    break;
                }
                __unsafe_unretained id<MTLComputePipelineState> ap = ambient_pipeline(apass);
                if (!ap || !ambient_cells || !ambient_points || !o[4] || !o[5] || !o[6]) break;
                static const MTLSize tgs[7] = {
                    {8, 4, 1}, {256, 1, 1}, {8, 4, 1}, {8, 4, 1}, {8, 8, 1}, {8, 8, 2}, {8, 8, 1}
                };
                static const char *const ambient_tags[7] = {
                    "ambient:keep", "ambient:mean", "ambient:place", "ambient:gather",
                    "ambient:raise", "ambient:air", "ambient:hold"
                };
                COMPUTE
                PROF_COMPUTE_STEP(PROF_AMBIENT, 0, ambient_tags[apass]);
                if (compute_dirty) [compute memoryBarrierWithScope:MTLBarrierScopeBuffers | MTLBarrierScopeTextures];
                [compute setComputePipelineState:ap];
                RESET_COMPUTE_CACHE();
                [compute setBuffer:ambient_cells offset:0 atIndex:0];
                [compute setBuffer:ambient_points offset:0 atIndex:1];
                [compute setBytes:(const void *)(uintptr_t)o[7] length:o[8] atIndex:2];
                if (o[1]) [compute setTexture:OBJ(o[1]) atIndex:0];
                if (o[2]) [compute setTexture:OBJ(o[2]) atIndex:1];
                if (o[3]) [compute setTexture:OBJ(o[3]) atIndex:2];
                [compute dispatchThreadgroups:MTLSizeMake(o[4], o[5], o[6])
                        threadsPerThreadgroup:tgs[apass]];
                [compute memoryBarrierWithScope:MTLBarrierScopeBuffers | MTLBarrierScopeTextures];
                compute_dirty = 0;
                break;
            }
            case K_CLEAR_UAV: {
                if (len != 8) { ok = 0; break; }
                u64 mode = o[0];
                __unsafe_unretained id<MTLComputePipelineState> cp = clear_uav_pipeline(mode);
                if (!cp || !o[1]) break;
                struct clear_uav_args ca = {
                    .v = { (uint32_t)o[5], (uint32_t)(o[5] >> 32), (uint32_t)o[6], (uint32_t)(o[6] >> 32) },
                    .x0 = (uint32_t)o[2],
                    .y0 = (uint32_t)(o[2] >> 32),
                    .w = (uint32_t)o[3],
                    .h = (uint32_t)(o[3] >> 32),
                    .slices = (uint32_t)o[4],
                    .channels = (uint32_t)(o[3] >> 32),
                    .z0 = (uint32_t)(o[4] >> 32),
                    ._pad = 0,
                };
                if (mode == 0) {
                    if (!ca.w) break;
                    COMPUTE
                    PROF_COMPUTE_STEP(PROF_CLEAR_UAV, 0, "clear_uav:buf");
                    if (compute_dirty) [compute memoryBarrierWithScope:MTLBarrierScopeBuffers];
                    [compute setComputePipelineState:cp];
                    RESET_COMPUTE_CACHE();
                    [compute setBuffer:OBJ(o[1]) offset:o[2] atIndex:0];
                    [compute setBytes:&ca length:sizeof(ca) atIndex:1];
                    [compute dispatchThreadgroups:MTLSizeMake((ca.w + 63) / 64, 1, 1)
                            threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
                    compute_dirty = 1;
                } else if (mode <= 10) {
                    if (!ca.w || !ca.h) break;
                    u64 z = (mode >= 4) ? (ca.slices ? ca.slices : 1) : 1;
                    const char *ctag = (mode <= 3) ? "clear_uav:tex2d"
                        : ((mode <= 6) ? "clear_uav:tex2da"
                        : ((mode <= 9) ? "clear_uav:tex3d" : "clear_uav:scale3d"));
                    COMPUTE
                    PROF_COMPUTE_STEP(PROF_CLEAR_UAV, 0, ctag);
                    if (compute_dirty) [compute memoryBarrierWithScope:MTLBarrierScopeTextures];
                    [compute setComputePipelineState:cp];
                    RESET_COMPUTE_CACHE();
                    [compute setTexture:OBJ(o[1]) atIndex:0];
                    [compute setBytes:&ca length:sizeof(ca) atIndex:0];
                    if (mode <= 3) {
                        [compute dispatchThreadgroups:MTLSizeMake((ca.w + 7) / 8, (ca.h + 7) / 8, 1)
                                threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
                    } else {
                        [compute dispatchThreadgroups:MTLSizeMake((ca.w + 7) / 8, (ca.h + 7) / 8, z)
                                threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
                    }
                    compute_dirty = 1;
                }
                break;
            }
            case K_EXPAND_RECTS_INDIRECT: {
                if (len < 9 || !render) { ok = 0; break; }
                if (rect_scratch && rect_offs && rect_seen < rect_expands) {
                    [render setVertexBuffer:rect_scratch
                                     offset:rect_offs[rect_seen++]
                            attributeStride:(o[3] & 0xffffffffu)
                                    atIndex:6 + (o[0] & 0xffffffffu)];
                    rect_expanded_next = 1;
                }
                break;
            }
            case K_RESOLVE: {
                if (len != 7) { ok = 0; break; }
                if (!o[0] || !o[2]) break;
                END_COMPUTE
                END_BLIT
                END_RENDER
                id<MTLTexture> src_t = OBJ(o[0]);
                id<MTLTexture> dst_t = OBJ(o[2]);
                NSUInteger slvl = (NSUInteger)(o[1] & 0xffff), sslc = (NSUInteger)((o[1] >> 16) & 0xffff);
                NSUInteger dlvl = (NSUInteger)(o[3] & 0xffff), dslc = (NSUInteger)((o[3] >> 16) & 0xffff);
                NSUInteger sw = src_t.width >> slvl; if (!sw) sw = 1;
                NSUInteger sh = src_t.height >> slvl; if (!sh) sh = 1;
                NSUInteger dw = dst_t.width >> dlvl; if (!dw) dw = 1;
                NSUInteger dh = dst_t.height >> dlvl; if (!dh) dh = 1;
                if (src_t.sampleCount <= 1) {
                    NSUInteger cw = sw < dw ? sw : dw, ch = sh < dh ? sh : dh;
                    BLIT
                    if (__builtin_expect(prof_active, 0)) prof_note_blit_trk(&bprof, PROF_BLIT, 4);
                    [blit copyFromTexture:src_t sourceSlice:sslc sourceLevel:slvl
                             sourceOrigin:MTLOriginMake(0, 0, 0) sourceSize:MTLSizeMake(cw, ch, 1)
                                toTexture:dst_t destinationSlice:dslc destinationLevel:dlvl
                        destinationOrigin:MTLOriginMake(0, 0, 0)];
                    break;
                }
                if (dst_t.sampleCount != 1 || !(src_t.usage & MTLTextureUsageRenderTarget)) break;
                MTLPixelFormat fmt = o[4] ? (MTLPixelFormat)o[4] : src_t.pixelFormat;
                id<MTLTexture> src_v = src_t;
                if (src_t.pixelFormat != fmt && (src_t.usage & MTLTextureUsagePixelFormatView)) {
                    id<MTLTexture> v = [src_t newTextureViewWithPixelFormat:fmt];
                    if (v) {
                        if (!resolve_keep) resolve_keep = [NSMutableArray new];
                        [resolve_keep addObject:v];
                        src_v = v;
                    } else {
                        fmt = src_t.pixelFormat;
                    }
                } else {
                    fmt = src_t.pixelFormat;
                }
                id<MTLTexture> tmp_t = nil;
                id<MTLTexture> target_dst = dst_t;
                NSUInteger target_lvl = dlvl, target_slc = dslc;
                int direct_ok = ((dst_t.usage & MTLTextureUsageRenderTarget) != 0) && (sw == dw && sh == dh);
                if (direct_ok && dst_t.pixelFormat != fmt) {
                    if (dst_t.usage & MTLTextureUsagePixelFormatView) {
                        id<MTLTexture> v = [dst_t newTextureViewWithPixelFormat:fmt];
                        if (v) {
                            if (!resolve_keep) resolve_keep = [NSMutableArray new];
                            [resolve_keep addObject:v];
                            target_dst = v;
                        } else {
                            direct_ok = 0;
                        }
                    } else {
                        direct_ok = 0;
                    }
                }
                if (!direct_ok) {
                    MTLTextureDescriptor *td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:fmt
                                                                                                  width:sw height:sh mipmapped:NO];
                    td.storageMode = MTLStorageModePrivate;
                    td.usage = MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead;
                    td.hazardTrackingMode = MTLHazardTrackingModeUntracked;
                    tmp_t = [device newTextureWithDescriptor:td];
                    if (!tmp_t) break;
                    if (!resolve_keep) resolve_keep = [NSMutableArray new];
                    [resolve_keep addObject:tmp_t];
                    target_dst = tmp_t;
                    target_lvl = 0;
                    target_slc = 0;
                }
                MTLRenderPassDescriptor *rpd = [MTLRenderPassDescriptor renderPassDescriptor];
                if (o[5] & 1) {
                    rpd.depthAttachment.texture = src_v;
                    rpd.depthAttachment.level = slvl;
                    rpd.depthAttachment.slice = sslc;
                    rpd.depthAttachment.loadAction = MTLLoadActionLoad;
                    rpd.depthAttachment.resolveTexture = target_dst;
                    rpd.depthAttachment.resolveLevel = target_lvl;
                    rpd.depthAttachment.resolveSlice = target_slc;
                    rpd.depthAttachment.depthResolveFilter = MTLMultisampleDepthResolveFilterSample0;
                    rpd.depthAttachment.storeAction = MTLStoreActionMultisampleResolve;
                } else {
                    rpd.colorAttachments[0].texture = src_v;
                    rpd.colorAttachments[0].level = slvl;
                    rpd.colorAttachments[0].slice = sslc;
                    rpd.colorAttachments[0].loadAction = MTLLoadActionLoad;
                    rpd.colorAttachments[0].resolveTexture = target_dst;
                    rpd.colorAttachments[0].resolveLevel = target_lvl;
                    rpd.colorAttachments[0].resolveSlice = target_slc;
                    rpd.colorAttachments[0].storeAction = MTLStoreActionMultisampleResolve;
                }
                int32_t rs0 = -1, rs1 = -1, rs2 = -1, rs3 = -1;
                if (__builtin_expect(prof_active, 0)) {
                    if (prof_sb && pcb->sample_count + 4 <= PROF_MAX_SAMPLES) {
                        rs0 = (int32_t)pcb->sample_count; rs1 = rs0 + 1; rs2 = rs0 + 2; rs3 = rs0 + 3;
                        pcb->sample_count += 4;
                        rpd.sampleBufferAttachments[0].sampleBuffer = prof_sb;
                        rpd.sampleBufferAttachments[0].startOfVertexSampleIndex = (NSUInteger)rs0;
                        rpd.sampleBufferAttachments[0].endOfVertexSampleIndex = (NSUInteger)rs1;
                        rpd.sampleBufferAttachments[0].startOfFragmentSampleIndex = (NSUInteger)rs2;
                        rpd.sampleBufferAttachments[0].endOfFragmentSampleIndex = (NSUInteger)rs3;
                    } else if (prof_sb) {
                        pcb->overflow++;
                    }
                }
                if (conc_mode) {
                    if (epoch_res_conflicts(epoch_res, epoch_res_n, o[0], o[1] & 0xffffffffu)
                        || epoch_res_conflicts(epoch_res, epoch_res_n, o[2], o[3] & 0xffffffffu)) {
                        EPOCH_BARRIER;
                    }
                    ENSURE_FENCE_SLOT
                }
                id<MTLRenderCommandEncoder> renc = [commands renderCommandEncoderWithDescriptor:rpd];
                if (!renc) { ok = 0; break; }
                WAIT_RENDER(renc);
                UPDATE_RENDER(renc);
                [renc endEncoding];
                if (__builtin_expect(prof_active, 0)) {
                    char rkey[64];
                    snprintf(rkey, sizeof(rkey), "resolve:%lux%lu (%lux)", (unsigned long)sw, (unsigned long)sh, (unsigned long)src_t.sampleCount);
                    prof_cb_push(pcb, PROF_RENDER, rs0, rs1, rs2, rs3, 1, rkey);
                }
                if (tmp_t) {
                    EPOCH_BARRIER;
                    NSUInteger cw = sw < dw ? sw : dw, ch = sh < dh ? sh : dh;
                    BLIT
                    if (__builtin_expect(prof_active, 0)) prof_note_blit_trk(&bprof, PROF_BLIT, 4);
                    [blit copyFromTexture:tmp_t sourceSlice:0 sourceLevel:0
                             sourceOrigin:MTLOriginMake(0, 0, 0) sourceSize:MTLSizeMake(cw, ch, 1)
                                toTexture:dst_t destinationSlice:dslc destinationLevel:dlvl
                        destinationOrigin:MTLOriginMake(0, 0, 0)];
                }
                if (conc_mode) {
                    epoch_res_add(epoch_res, &epoch_res_n, o[0], o[1] & 0xffffffffu);
                    epoch_res_add(epoch_res, &epoch_res_n, o[2], o[3] & 0xffffffffu);
                }
                break;
            }
            case K_DETILE_UPLOAD: {
                if (len != 20) { ok = 0; break; }
                __unsafe_unretained id<MTLComputePipelineState> dp = detile_pipeline();
                if (!dp || !detile_scratch) { ok = 0; break; }
                u64 cap = detile_scratch.length;
                // Batch contiguous K_DETILE_UPLOAD commands into disjoint slices of `detile_scratch`
                // so a streaming burst runs as ONE compute encoder + ONE fence + ONE blit encoder.
                u64 run_end = at, run_bytes = 0, run_count = 0;
                while (run_end < a->words) {
                    u64 rh = w[run_end], rk = rh & 0xffff, rl = (rh >> 16) & 0xffff;
                    if (rk != K_DETILE_UPLOAD || rl != 20) break;
                    const u64 *ro = w + run_end + 1;
                    u64 depth = ro[10] & 0xffffffffu;
                    u64 need = ((ro[8] * depth) + 255ull) & ~255ull;
                    if (run_count > 0 && run_bytes + need > cap) break;
                    if (need > cap) { ok = 0; break; }
                    run_bytes += need;
                    run_count++;
                    run_end += rl;
                }
                if (!ok || run_count == 0) break;
                if (conc_mode) {
                    int conflict = detile_scratch_dirty;
                    for (u64 ci = at; ci < run_end && !conflict; ci += 20) {
                        const u64 *ro = w + ci + 1;
                        u64 sub_key = (ro[15] & 0xffff) | (((ro[15] >> 32) & 0xffff) << 16);
                        if (epoch_res_conflicts(epoch_res, epoch_res_n, ro[0], ~0ull)
                            || epoch_res_conflicts(epoch_res, epoch_res_n, ro[4], sub_key)) {
                            conflict = 1;
                        }
                    }
                    if (conflict) {
                        END_COMPUTE END_BLIT END_RENDER EPOCH_BARRIER;
                        detile_scratch_dirty = 0;
                    }
                }
                COMPUTE
                PROF_COMPUTE_STEP(PROF_COMPUTE, 0, "detile:gpu");
                if (__builtin_expect(prof_active, 0) && run_count > 1) cprof.ops += run_count - 1;
                if (compute_dirty) {
                    [compute memoryBarrierWithScope:MTLBarrierScopeBuffers];
                    compute_dirty = 0;
                }
                [compute setComputePipelineState:dp];
                RESET_COMPUTE_CACHE();
                u64 dst_off = 0;
                for (u64 ci = at; ci < run_end; ci += 20) {
                    const u64 *ro = w + ci + 1;
                    u64 src_buf_h = ro[0];
                    u64 src_buf_off = ro[1];
                    u64 width_e = ro[9] & 0xffffffffu;
                    u64 rows_e = ro[9] >> 32;
                    u64 depth = ro[10] & 0xffffffffu;
                    u64 need = ((ro[8] * depth) + 255ull) & ~255ull;
                    if (src_buf_h && ro[4] && width_e && rows_e && depth) {
                        u64 aligned_src_off = src_buf_off & ~15ull;
                        struct detile_params prm = {
                            .src_bias = ro[2],
                            .src_len = ro[3],
                            .slice_size = ro[5],
                            .mip_offset = ro[6],
                            .dst_row_bytes = ro[7],
                            .dst_image_bytes = ro[8],
                            .src_sub_off = (uint32_t)(src_buf_off & 15ull),
                            .width = (uint32_t)width_e,
                            .rows = (uint32_t)rows_e,
                            .depth = (uint32_t)depth,
                            .row_start = (uint32_t)(ro[10] >> 32),
                            .first_slice = (uint32_t)(ro[11] & 0xffffffffu),
                            .pitch = (uint32_t)(ro[11] >> 32),
                            .tail_x = (uint32_t)(ro[12] & 0xffffffffu),
                            .tail_y = (uint32_t)(ro[12] >> 32),
                            .x_bits = (uint32_t)(ro[13] & 0xffffffffu),
                            .y_bits = (uint32_t)(ro[13] >> 32),
                            .z_bits = (uint32_t)(ro[14] & 0xffffffffu),
                            .meta = (uint32_t)(ro[14] >> 32),
                            ._pad = 0,
                        };
                        [compute setBuffer:OBJ(src_buf_h) offset:aligned_src_off atIndex:0];
                        [compute setBuffer:detile_scratch offset:dst_off atIndex:1];
                        [compute setBytes:&prm length:sizeof(prm) atIndex:2];
                        [compute dispatchThreadgroups:MTLSizeMake((width_e + 7) / 8, (rows_e + 7) / 8, depth)
                                threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
                    }
                    dst_off += need;
                }
                compute_dirty = 1;
                END_COMPUTE
                EPOCH_BARRIER;
                BLIT
                dst_off = 0;
                for (u64 ci = at; ci < run_end; ci += 20) {
                    const u64 *ro = w + ci + 1;
                    u64 width_e = ro[9] & 0xffffffffu;
                    u64 rows_e = ro[9] >> 32;
                    u64 depth = ro[10] & 0xffffffffu;
                    u64 need = ((ro[8] * depth) + 255ull) & ~255ull;
                    if (ro[0] && ro[4] && width_e && rows_e && depth) {
                        if (__builtin_expect(prof_active, 0)) prof_note_blit_trk(&bprof, PROF_BLIT, 1);
                        u64 dm = ro[15] & 0xffffffffu, ds = ro[15] >> 32;
                        u64 ox = ro[16] & 0xffffffffu, oy = ro[16] >> 32;
                        u64 oz = ro[17] & 0xffffffffu, sx = ro[17] >> 32;
                        u64 sy = ro[18] & 0xffffffffu, sz = ro[18] >> 32;
                        [blit copyFromBuffer:detile_scratch sourceOffset:dst_off
                           sourceBytesPerRow:ro[7] sourceBytesPerImage:ro[8]
                                  sourceSize:MTLSizeMake(sx, sy, sz)
                                   toTexture:OBJ(ro[4]) destinationSlice:ds destinationLevel:dm
                           destinationOrigin:MTLOriginMake(ox, oy, oz)];
                        if (conc_mode) {
                            epoch_res_add(epoch_res, &epoch_res_n, ro[4], (dm & 0xffff) | ((ds & 0xffff) << 16));
                        }
                    }
                    dst_off += need;
                }
                detile_scratch_dirty = 1;
                at = run_end - len;
                break;
            }
            case K_METALFX_UPSCALE: {
                if (len != 13) { ok = 0; break; }
                END_COMPUTE
                END_BLIT
                END_RENDER
                if (conc_mode && (written_mask || (!wait_global && wait_mask))) {
                    id<MTLBlitCommandEncoder> sync = [commands blitCommandEncoder];
                    if (!wait_global) {
                        for (int _fi = 0; _fi < CONC_FENCE_N; _fi++) {
                            if (wait_mask & (1u << _fi)) [sync waitForFence:conc_fences[wait_bank][_fi]];
                        }
                    }
                    for (int _fi = 0; _fi < CONC_FENCE_N; _fi++) {
                        if (written_mask & (1u << _fi)) [sync waitForFence:conc_fences[wbank][_fi]];
                    }
                    [sync updateFence:fence];
                    [sync endEncoding];
                    written_mask = 0;
                    wait_mask = 0;
                    wait_global = 1;
                    epoch_res_n = 0;
                }
                u64 mf = o[0];
                u64 umode = mf & 0xffu;
                int reset = ((mf >> 8) & 1u) != 0;
                int depth_rev = ((mf >> 9) & 1u) != 0;
                int auto_exp = ((mf >> 10) & 1u) != 0;
                int cproc = (int)((mf >> 11) & 3u);
                int sync_init = ((mf >> 13) & 1u) != 0;
                id<MTLTexture> color_t = o[1] ? OBJ(o[1]) : nil;
                id<MTLTexture> depth_t = o[2] ? OBJ(o[2]) : nil;
                id<MTLTexture> motion_t = o[3] ? OBJ(o[3]) : nil;
                id<MTLTexture> reactive_t = o[4] ? OBJ(o[4]) : nil;
                id<MTLTexture> exposure_t = o[5] ? OBJ(o[5]) : nil;
                id<MTLTexture> out_t = o[6] ? OBJ(o[6]) : nil;
                if (!color_t || !out_t) { ok = 0; break; }
                NSUInteger iw = color_t.width, ih = color_t.height;
                NSUInteger ow = out_t.width, oh = out_t.height;
                NSUInteger cw = (NSUInteger)(o[7] & 0xffffffffu);
                NSUInteger ch = (NSUInteger)(o[7] >> 32);
                if (!cw) cw = iw;
                if (!ch) ch = ih;
                if (umode == 0) {
                    id<MTLFXSpatialScaler> sc = mfx_get_spatial_scaler(
                        color_t.pixelFormat, out_t.pixelFormat, iw, ih, ow, oh, cproc);
                    if (!sc) { ok = 0; break; }
                    sc.colorTexture = color_t;
                    sc.outputTexture = out_t;
                    sc.inputContentWidth = cw;
                    sc.inputContentHeight = ch;
                    sc.fence = fence;
                    [sc encodeToCommandBuffer:commands];
                    sc.colorTexture = nil;
                    sc.outputTexture = nil;
                    if (!resolve_keep) resolve_keep = [NSMutableArray new];
                    [resolve_keep addObject:sc];
                } else if (umode == 1) {
                    if (!depth_t || !motion_t) { ok = 0; break; }
                    int dyn_res = (cw < iw || ch < ih) ? 1 : 0;
                    MTLPixelFormat rfmt = reactive_t ? reactive_t.pixelFormat : MTLPixelFormatInvalid;
                    id<MTLFXTemporalScaler> sc = mfx_get_temporal_scaler(
                        color_t.pixelFormat, depth_t.pixelFormat, motion_t.pixelFormat,
                        rfmt, out_t.pixelFormat, iw, ih, ow, oh, auto_exp, sync_init, dyn_res);
                    if (!sc) { ok = 0; break; }
                    sc.colorTexture = color_t;
                    sc.depthTexture = depth_t;
                    sc.motionTexture = motion_t;
                    sc.outputTexture = out_t;
                    if (reactive_t) sc.reactiveMaskTexture = reactive_t;
                    if (!auto_exp && exposure_t) sc.exposureTexture = exposure_t;
                    sc.inputContentWidth = cw;
                    sc.inputContentHeight = ch;
                    sc.jitterOffsetX = as_float(o[8] & 0xffffffffu);
                    sc.jitterOffsetY = as_float(o[8] >> 32);
                    sc.motionVectorScaleX = as_float(o[9] & 0xffffffffu);
                    sc.motionVectorScaleY = as_float(o[9] >> 32);
                    float pe = o[10] ? as_float(o[10] & 0xffffffffu) : 1.0f;
                    sc.preExposure = pe;
                    sc.reset = reset ? YES : NO;
                    sc.depthReversed = depth_rev ? YES : NO;
                    sc.fence = fence;
                    [sc encodeToCommandBuffer:commands];
                    sc.colorTexture = nil;
                    sc.depthTexture = nil;
                    sc.motionTexture = nil;
                    sc.outputTexture = nil;
                    sc.reactiveMaskTexture = nil;
                    sc.exposureTexture = nil;
                    if (!resolve_keep) resolve_keep = [NSMutableArray new];
                    [resolve_keep addObject:sc];
                } else {
                    ok = 0;
                }
                break;
            }
            case K_METALFX_INTERPOLATE: {
                if (len != 14) { ok = 0; break; }
                END_COMPUTE
                END_BLIT
                END_RENDER
                if (conc_mode && (written_mask || (!wait_global && wait_mask))) {
                    id<MTLBlitCommandEncoder> sync = [commands blitCommandEncoder];
                    if (!wait_global) {
                        for (int _fi = 0; _fi < CONC_FENCE_N; _fi++) {
                            if (wait_mask & (1u << _fi)) [sync waitForFence:conc_fences[wait_bank][_fi]];
                        }
                    }
                    for (int _fi = 0; _fi < CONC_FENCE_N; _fi++) {
                        if (written_mask & (1u << _fi)) [sync waitForFence:conc_fences[wbank][_fi]];
                    }
                    [sync updateFence:fence];
                    [sync endEncoding];
                    written_mask = 0;
                    wait_mask = 0;
                    wait_global = 1;
                    epoch_res_n = 0;
                }
                u64 fg_flags = o[0];
                int reset_hist = (fg_flags & 1u) != 0;
                int depth_rev = ((fg_flags >> 1) & 1u) != 0;
                int ui_comp = ((fg_flags >> 2) & 1u) != 0;
                id<MTLTexture> color_t = o[1] ? OBJ(o[1]) : nil;
                id<MTLTexture> prev_t = o[2] ? OBJ(o[2]) : nil;
                id<MTLTexture> depth_t = o[3] ? OBJ(o[3]) : nil;
                id<MTLTexture> motion_t = o[4] ? OBJ(o[4]) : nil;
                id<MTLTexture> ui_t = o[5] ? OBJ(o[5]) : nil;
                id<MTLTexture> out_t = o[6] ? OBJ(o[6]) : nil;
                if (!color_t || !out_t) { ok = 0; break; }
                int encoded = 0;
                if (@available(macOS 26.0, *)) {
                    if (mfx_fg_ok && prev_t && depth_t && motion_t) {
                        MTLPixelFormat uifmt = ui_t ? ui_t.pixelFormat : MTLPixelFormatInvalid;
                        id<MTLFXFrameInterpolator> fg = mfx_get_frame_interpolator(
                            color_t.pixelFormat, depth_t.pixelFormat, motion_t.pixelFormat,
                            uifmt, out_t.pixelFormat,
                            depth_t.width, depth_t.height, out_t.width, out_t.height);
                        if (fg) {
                            fg.colorTexture = color_t;
                            fg.prevColorTexture = prev_t;
                            fg.depthTexture = depth_t;
                            fg.motionTexture = motion_t;
                            if (ui_t) {
                                fg.uiTexture = ui_t;
                                fg.uiTextureComposited = ui_comp ? YES : NO;
                            } else {
                                fg.uiTexture = nil;
                                fg.uiTextureComposited = NO;
                            }
                            fg.outputTexture = out_t;
                            fg.motionVectorScaleX = as_float(o[7] & 0xffffffffu);
                            fg.motionVectorScaleY = as_float(o[7] >> 32);
                            fg.jitterOffsetX = as_float(o[8] & 0xffffffffu);
                            fg.jitterOffsetY = as_float(o[8] >> 32);
                            float dt = as_float(o[9] & 0xffffffffu);
                            float near_p = as_float(o[9] >> 32);
                            float far_p = as_float(o[10] & 0xffffffffu);
                            float fov = as_float(o[10] >> 32);
                            float aspect = as_float(o[11] & 0xffffffffu);
                            fg.deltaTime = dt > 0.0f ? dt : (1.0f / 30.0f);
                            fg.nearPlane = near_p > 0.0f ? near_p : 0.1f;
                            fg.farPlane = far_p > 0.0f ? far_p : 1000.0f;
                            fg.fieldOfView = fov > 0.0f ? fov : 60.0f;
                            fg.aspectRatio = aspect > 0.0f ? aspect : ((float)out_t.width / (float)out_t.height);
                            fg.shouldResetHistory = reset_hist ? YES : NO;
                            fg.depthReversed = depth_rev ? YES : NO;
                            fg.fence = fence;
                            [fg encodeToCommandBuffer:commands];
                            fg.colorTexture = nil;
                            fg.prevColorTexture = nil;
                            fg.depthTexture = nil;
                            fg.motionTexture = nil;
                            fg.uiTexture = nil;
                            fg.outputTexture = nil;
                            if (!resolve_keep) resolve_keep = [NSMutableArray new];
                            [resolve_keep addObject:fg];
                            encoded = 1;
                        }
                    }
                }
                if (!encoded) {
                    // Graceful fallback when Metal 4 / MTLFXFrameInterpolator is unavailable: copy color -> out.
                    if (color_t.pixelFormat == out_t.pixelFormat
                        && color_t.width == out_t.width && color_t.height == out_t.height) {
                        id<MTLBlitCommandEncoder> fb = [commands blitCommandEncoder];
                        [fb waitForFence:fence];
                        [fb copyFromTexture:color_t sourceSlice:0 sourceLevel:0
                               sourceOrigin:MTLOriginMake(0, 0, 0) sourceSize:MTLSizeMake(color_t.width, color_t.height, 1)
                                  toTexture:out_t destinationSlice:0 destinationLevel:0
                          destinationOrigin:MTLOriginMake(0, 0, 0)];
                        [fb updateFence:fence];
                        [fb endEncoding];
                    }
                }
                break;
            }
            case K_RT_TRACE: {
                if (len != 8) { ok = 0; break; }
                END_COMPUTE
                END_BLIT
                END_RENDER
                if (conc_mode && (written_mask || (!wait_global && wait_mask))) {
                    id<MTLBlitCommandEncoder> sync = [commands blitCommandEncoder];
                    if (!wait_global) {
                        for (int _fi = 0; _fi < CONC_FENCE_N; _fi++) {
                            if (wait_mask & (1u << _fi)) [sync waitForFence:conc_fences[wait_bank][_fi]];
                        }
                    }
                    for (int _fi = 0; _fi < CONC_FENCE_N; _fi++) {
                        if (written_mask & (1u << _fi)) [sync waitForFence:conc_fences[wbank][_fi]];
                    }
                    [sync updateFence:fence];
                    [sync endEncoding];
                    written_mask = 0;
                    wait_mask = 0;
                    wait_global = 1;
                    epoch_res_n = 0;
                }
                id<MTLComputePipelineState> pso = rt_pipeline();
                id<MTLAccelerationStructure> tlas = o[0] ? OBJ(o[0]) : nil;
                id<MTLBuffer> ray_b = o[1] ? OBJ(o[1]) : nil;
                u64 ray_off = o[2];
                id<MTLBuffer> out_b = o[3] ? OBJ(o[3]) : nil;
                u64 out_off = o[4];
                u64 ray_count = o[5];
                u64 rt_flags = o[6];
                if (!pso || !tlas || !ray_b || !out_b) { ok = 0; break; }
                if (ray_count > 0) {
                    NSArray<id<MTLAccelerationStructure>> *children = rt_get_tlas_blases(o[0]);
                    id<MTLComputeCommandEncoder> rce = [commands computeCommandEncoder];
                    [rce waitForFence:fence];
                    [rce setComputePipelineState:pso];
                    [rce setAccelerationStructure:tlas atBufferIndex:0];
                    for (id<MTLAccelerationStructure> b in children) {
                        [rce useResource:b usage:MTLResourceUsageRead];
                    }
                    [rce setBuffer:ray_b offset:ray_off atIndex:1];
                    [rce setBuffer:out_b offset:out_off atIndex:2];
                    struct { uint32_t count, mask, any_hit, pad; } rp;
                    rp.count = (uint32_t)ray_count;
                    rp.mask = (uint32_t)((rt_flags >> 8) & 0xFFu);
                    if (!rp.mask) rp.mask = 0xFFu;
                    rp.any_hit = (uint32_t)(rt_flags & 1u);
                    rp.pad = 0;
                    [rce setBytes:&rp length:sizeof(rp) atIndex:3];
                    NSUInteger tgw = pso.maxTotalThreadsPerThreadgroup;
                    if (tgw > 64) tgw = 64;
                    if (tgw == 0) tgw = 1;
                    [rce dispatchThreads:MTLSizeMake((NSUInteger)ray_count, 1, 1)
                   threadsPerThreadgroup:MTLSizeMake(tgw, 1, 1)];
                    [rce updateFence:fence];
                    [rce endEncoding];
                    if (children) {
                        if (!resolve_keep) resolve_keep = [NSMutableArray new];
                        [resolve_keep addObject:children];
                    }
                }
                break;
            }
            default:
                ok = 0;
            }
            if (!ok) break;
            at += len;
        }
        END_COMPUTE
        END_BLIT
        END_RENDER
        if (ok && conc_mode && (written_mask || (!wait_global && wait_mask))) {
            id<MTLBlitCommandEncoder> fin = [commands blitCommandEncoder];
            if (!wait_global) {
                for (int _fi = 0; _fi < CONC_FENCE_N; _fi++) {
                    if (wait_mask & (1u << _fi)) [fin waitForFence:conc_fences[wait_bank][_fi]];
                }
            }
            for (int _fi = 0; _fi < CONC_FENCE_N; _fi++) {
                if (written_mask & (1u << _fi)) [fin waitForFence:conc_fences[wbank][_fi]];
            }
            [fin updateFence:fence];
            [fin endEncoding];
        }
        free(clamped_at);
        free(rect_offs);
#undef RESET_COMPUTE_CACHE
#undef RESET_RENDER_CACHE
#undef EPOCH_BARRIER
#undef ENSURE_FENCE_SLOT
#undef WAIT_NONRENDER
#undef UPDATE_NONRENDER
#undef WAIT_RENDER
#undef UPDATE_RENDER
#undef END_COMPUTE
#undef END_BLIT
#undef END_RENDER
#undef COMPUTE
#undef BLIT
#undef PROF_COMPUTE_STEP
        if (!ok) {
            if (pcb) { prof_release_sb(pcb->sb_slot); prof_cb_free(pcb); pcb = NULL; }
            a->bad = at;
            pthread_mutex_unlock(&submit_lock);
            return 0;
        }
        os_unfair_lock_lock(&residency_lock);
        if (residency_dirty) {
            [residency commit];
            residency_dirty = 0;
        }
        os_unfair_lock_unlock(&residency_lock);
        u64 serial = ++last_serial;
        if (scratch_slot >= 0) scratch_serial[scratch_slot] = serial;
        if (tlab_slot >= 0) tlab_serial[tlab_slot] = serial;
        if (rect_slot >= 0) rect_ring_serial[rect_slot] = serial;
        if (depth_slot >= 0) depth_ring_serial[depth_slot] = serial;
        if (detile_slot >= 0) detile_ring_serial[detile_slot] = serial;
        if (pcb) prof_on_commit(pcb->frame_id, 0);
        [commands encodeSignalEvent:event value:serial];
        [commands addCompletedHandler:^(id<MTLCommandBuffer> done) {
            // Keep pooled scratch, TLAB, rect-expand, depth-sync, and detile buffers alive until the GPU finishes.
            (void)scratch;
            (void)tlab;
            (void)rect_scratch;
            (void)depth_scratch;
            (void)detile_scratch;
            (void)resolve_keep;
            if (pcb) prof_on_complete(pcb, prof_sb, done);
            if (done.status == MTLCommandBufferStatusError && error_word) {
                atomic_fetch_add(error_word, 1);
                report_error(done, serial);
            }
            if (gpu_word && done.status == MTLCommandBufferStatusCompleted
                && done.GPUEndTime > done.GPUStartTime && (done.GPUEndTime - done.GPUStartTime) < 60.0)
                atomic_fetch_add(gpu_word, (u64)((done.GPUEndTime - done.GPUStartTime) * 1e9));
            if (!completion_word) return;
            u64 seen = atomic_load(completion_word);
            while (seen < serial && !atomic_compare_exchange_weak(completion_word, &seen, serial)) {}
        }];
        [commands commit];
        pthread_mutex_unlock(&submit_lock);
        a->serial = serial;
        a->ok = 1;
    }
    return 0;
}

// 8: waits until the GPU has finished serial `serial` or `timeout_ms` passed;
// `done` is the last serial finished.
struct wait_args { u64 serial, timeout_ms, done; };
static NTSTATUS wait_serial(void *p)
{
    struct wait_args *a = p;
    @autoreleasepool {
        [event waitUntilSignaledValue:a->serial timeoutMS:a->timeout_ms];
        a->done = event.signaledValue;
    }
    return 0;
}

// Private texture heap pools: separate long-lived render/depth targets from
// streamed CPU-fed textures so transient loading textures never pin target heaps.
static NSMutableArray<id<MTLHeap>> *tex_heaps;
static NSMutableArray<id<MTLHeap>> *rt_heaps;
static NSMutableArray<id<MTLHeap>> *buf_heaps;
static os_unfair_lock tex_heap_lock = OS_UNFAIR_LOCK_INIT;
static os_unfair_lock buf_heap_lock = OS_UNFAIR_LOCK_INIT;
static const NSUInteger TEX_HEAP_BYTES = 64ull << 20;
static const NSUInteger RT_HEAP_BYTES = 64ull << 20;
static const NSUInteger TEX_HEAP_MAX_ALLOC = 64ull << 20;

struct heap_pool_usage { u64 count, size, used; };

static struct heap_pool_usage heap_usage(NSArray<id<MTLHeap>> *pool)
{
    struct heap_pool_usage usage = { .count = pool.count };
    for (id<MTLHeap> heap in pool) {
        usage.size += heap.size;
        usage.used += heap.usedSize;
    }
    return usage;
}

static void report_heap_pool_memory(void)
{
    os_unfair_lock_lock(&tex_heap_lock);
    struct heap_pool_usage sampled = heap_usage(tex_heaps);
    struct heap_pool_usage targets = heap_usage(rt_heaps);
    os_unfair_lock_unlock(&tex_heap_lock);
    os_unfair_lock_lock(&buf_heap_lock);
    struct heap_pool_usage shared = heap_usage(buf_heaps);
    os_unfair_lock_unlock(&buf_heap_lock);
    fprintf(stderr, "victory_metal: heap pools, used/reserved MiB: sampled %llu/%llu (%llu), targets %llu/%llu (%llu), shared %llu/%llu (%llu)\n",
            sampled.used >> 20, sampled.size >> 20, sampled.count,
            targets.used >> 20, targets.size >> 20, targets.count,
            shared.used >> 20, shared.size >> 20, shared.count);
}

static void prune_heap_pool_locked(NSMutableArray<id<MTLHeap>> *pool, NSUInteger keep)
{
    if (!pool || pool.count <= keep) return;
    for (NSInteger k = (NSInteger)pool.count - 1; k >= 0 && pool.count > keep; k--) {
        id<MTLHeap> eh = pool[(NSUInteger)k];
        if (eh.usedSize == 0) {
            os_unfair_lock_lock(&residency_lock);
            [residency removeAllocation:eh];
            residency_dirty = 1;
            os_unfair_lock_unlock(&residency_lock);
            [pool removeObjectAtIndex:(NSUInteger)k];
        }
    }
}

static void prune_empty_tex_heaps(void)
{
    os_unfair_lock_lock(&tex_heap_lock);
    prune_heap_pool_locked(tex_heaps, small_heaps ? 0 : 2);
    prune_heap_pool_locked(rt_heaps, small_heaps ? 0 : 1);
    os_unfair_lock_unlock(&tex_heap_lock);
    os_unfair_lock_lock(&buf_heap_lock);
    prune_heap_pool_locked(buf_heaps, small_heaps ? 0 : 1);
    os_unfair_lock_unlock(&buf_heap_lock);
}

static id<MTLTexture> alloc_private_texture(MTLTextureDescriptor *d)
{
    MTLSizeAndAlign sa = [device heapTextureSizeAndAlignWithDescriptor:d];
    if (sa.size == 0 || sa.size > TEX_HEAP_MAX_ALLOC) return nil;
    int is_rt = (d.usage & MTLTextureUsageRenderTarget) != 0;
    os_unfair_lock_lock(&tex_heap_lock);
    if (!tex_heaps) tex_heaps = [NSMutableArray new];
    if (!rt_heaps) rt_heaps = [NSMutableArray new];
    NSMutableArray<id<MTLHeap>> *pool = is_rt ? rt_heaps : tex_heaps;
    NSUInteger heap_bytes = is_rt ? RT_HEAP_BYTES : TEX_HEAP_BYTES;
    if (small_heaps) heap_bytes = (is_rt ? 32ull : 16ull) << 20;
    id<MTLTexture> t = nil;
    NSUInteger count = pool.count;
    // First-fit from oldest heap so long-lived textures pack into early heaps
    // and newer heaps empty out cleanly after loading bursts.
    for (NSUInteger k = 0; k < count; k++) {
        id<MTLHeap> h = pool[k];
        if ([h maxAvailableSizeWithAlignment:sa.align] >= sa.size) {
            t = [h newTextureWithDescriptor:d];
            if (t) break;
        }
    }
    if (!t) {
        prune_heap_pool_locked(pool, small_heaps ? 0 : (is_rt ? 1 : 2));
        MTLHeapDescriptor *hd = [MTLHeapDescriptor new];
        hd.type = MTLHeapTypeAutomatic;
        hd.storageMode = MTLStorageModePrivate;
        hd.cpuCacheMode = MTLCPUCacheModeDefaultCache;
        hd.hazardTrackingMode = MTLHazardTrackingModeUntracked;
        hd.size = sa.size > heap_bytes ? sa.size : heap_bytes;
        id<MTLHeap> h = [device newHeapWithDescriptor:hd];
        if (h) {
            make_resident(h);
            [pool addObject:h];
            t = [h newTextureWithDescriptor:d];
        }
    }
    os_unfair_lock_unlock(&tex_heap_lock);
    return t;
}

// 9: a texture, made resident. `usage` and `storage` are MTLTextureUsage and
// MTLStorageMode values; `resource_id` is its gpuResourceID for heap entries.
struct texture_args { u64 type, format, width, height, depth, layers, levels, samples, usage, storage, ok, handle, resource_id; };

static NTSTATUS make_texture(void *p)
{
    struct texture_args *a = p;
    @autoreleasepool {
        MTLTextureDescriptor *d = [MTLTextureDescriptor new];
        d.textureType = (MTLTextureType)a->type;
        d.pixelFormat = (MTLPixelFormat)a->format;
        d.width = a->width;
        d.height = a->height;
        d.depth = a->depth ? a->depth : 1;
        d.arrayLength = a->layers ? a->layers : 1;
        d.mipmapLevelCount = a->levels ? a->levels : 1;
        d.sampleCount = a->samples ? a->samples : 1;
        d.usage = (MTLTextureUsage)a->usage;
        d.storageMode = (MTLStorageMode)a->storage;
        d.cpuCacheMode = MTLCPUCacheModeDefaultCache;
        d.hazardTrackingMode = MTLHazardTrackingModeUntracked;
        id<MTLTexture> t = nil;
        int pooled = 0;
        if (a->storage == MTLStorageModePrivate) {
            t = alloc_private_texture(d);
            pooled = (t != nil);
        }
        if (!t) t = [device newTextureWithDescriptor:d];
        if (!t) return 0;
        if (!pooled) make_resident(t);
        a->resource_id = t.gpuResourceID._impl;
        a->handle = hand_out(t);
        a->ok = 1;
    }
    return 0;
}

// 10: a sampler that heaps can hold. Filters, address modes and the compare
// function are MTLSampler* values; LOD clamps are float bits.
struct sampler_args { u64 min, mag, mip, u, v, w, compare, anisotropy, lod_min, lod_max, border, normalized, ok, handle, resource_id; };
static NTSTATUS make_sampler(void *p)
{
    struct sampler_args *a = p;
    @autoreleasepool {
        MTLSamplerDescriptor *d = [MTLSamplerDescriptor new];
        d.minFilter = (MTLSamplerMinMagFilter)a->min;
        d.magFilter = (MTLSamplerMinMagFilter)a->mag;
        d.mipFilter = (MTLSamplerMipFilter)a->mip;
        d.sAddressMode = (MTLSamplerAddressMode)a->u;
        d.tAddressMode = (MTLSamplerAddressMode)a->v;
        d.rAddressMode = (MTLSamplerAddressMode)a->w;
        d.compareFunction = (MTLCompareFunction)a->compare;
        d.maxAnisotropy = a->anisotropy ? a->anisotropy : 1;
        float lod_min, lod_max;
        uint32_t bits = (uint32_t)a->lod_min;
        memcpy(&lod_min, &bits, 4);
        bits = (uint32_t)a->lod_max;
        memcpy(&lod_max, &bits, 4);
        d.lodMinClamp = lod_min;
        d.lodMaxClamp = lod_max;
        d.borderColor = (MTLSamplerBorderColor)a->border;
        d.normalizedCoordinates = a->normalized != 0;
        d.supportArgumentBuffers = YES;
        id<MTLSamplerState> s = [device newSamplerStateWithDescriptor:d];
        if (!s) return 0;
        a->resource_id = s.gpuResourceID._impl;
        a->handle = hand_out(s);
        a->ok = 1;
    }
    return 0;
}

// 11: copies bytes between PE memory and a region of a shared texture on the
// CPU: `write` 1 uploads from `memory`, 0 reads into it. For tests and shots;
// the GPU must not be using the texture.
struct region_args { u64 texture, write, level, slice, x, y, z, width, height, depth, memory, row_bytes, image_bytes, ok; };
static NTSTATUS texture_region(void *p)
{
    struct region_args *a = p;
    @autoreleasepool {
        id<MTLTexture> t = OBJ(a->texture);
        MTLRegion r = MTLRegionMake3D(a->x, a->y, a->z, a->width, a->height, a->depth ? a->depth : 1);
        if (a->write)
            [t replaceRegion:r mipmapLevel:a->level slice:a->slice withBytes:(const void *)(uintptr_t)a->memory
                 bytesPerRow:a->row_bytes bytesPerImage:a->image_bytes];
        else
            [t getBytes:(void *)(uintptr_t)a->memory bytesPerRow:a->row_bytes bytesPerImage:a->image_bytes
                fromRegion:r mipmapLevel:a->level slice:a->slice];
        a->ok = 1;
    }
    return 0;
}

// 14: a view of a texture in another format, type, range of levels and
// slices, or channel order (`swizzle`: MTLTextureSwizzle red, green, blue,
// alpha in bytes 0-3; 0 keeps the identity).
struct view_args { u64 texture, format, type, level, levels, slice, slices, swizzle, ok, handle, resource_id; };
static NTSTATUS make_view(void *p)
{
    struct view_args *a = p;
    @autoreleasepool {
        id<MTLTexture> t = OBJ(a->texture);
        MTLTextureSwizzleChannels s = MTLTextureSwizzleChannelsDefault;
        if (a->swizzle)
            s = MTLTextureSwizzleChannelsMake(a->swizzle & 0xff, a->swizzle >> 8 & 0xff, a->swizzle >> 16 & 0xff, a->swizzle >> 24 & 0xff);
        id<MTLTexture> v = [t newTextureViewWithPixelFormat:(MTLPixelFormat)a->format textureType:(MTLTextureType)a->type
                                                     levels:NSMakeRange(a->level, a->levels)
                                                     slices:NSMakeRange(a->slice, a->slices)
                                                    swizzle:s];
        if (!v) return 0;
        a->resource_id = v.gpuResourceID._impl;
        a->handle = hand_out(v);
        a->ok = 1;
    }
    return 0;
}

// 15: a typed buffer view: a texture buffer of `width` texels of `format`
// over `buffer` from byte `offset` (16-byte aligned), read and written by
// shaders. The converter takes a typed view's heap entry as {address,
// the texture buffer's resource id, length}; it applies no element offset
// of its own, so the view starts where the title's does.
struct buffer_view_args { u64 buffer, offset, width, format, bytes_per_texel, ok, handle, resource_id; };
static NTSTATUS make_buffer_view(void *p)
{
    struct buffer_view_args *a = p;
    @autoreleasepool {
        id<MTLBuffer> b = OBJ(a->buffer);
        MTLTextureUsage usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite;
        switch (a->format) {
        // Non-writable Metal pixel formats (A8, sRGB, packed 16-bit, RGB9E5):
        // requesting ShaderWrite makes newTextureWithDescriptor return nil.
        case 1: case 11: case 31: case 40: case 41: case 42: case 43: case 71: case 81: case 93:
            usage = MTLTextureUsageShaderRead;
            break;
        default:
            break;
        }
        MTLTextureDescriptor *d = [MTLTextureDescriptor textureBufferDescriptorWithPixelFormat:(MTLPixelFormat)a->format
                                                                                         width:a->width
                                                                               resourceOptions:b.resourceOptions
                                                                                         usage:usage];
        id<MTLTexture> t = [b newTextureWithDescriptor:d offset:a->offset bytesPerRow:a->width * a->bytes_per_texel];
        if (!t && (usage & MTLTextureUsageShaderWrite)) {
            d.usage = MTLTextureUsageShaderRead;
            t = [b newTextureWithDescriptor:d offset:a->offset bytesPerRow:a->width * a->bytes_per_texel];
        }
        if (!t) return 0;
        a->resource_id = t.gpuResourceID._impl;
        a->handle = hand_out(t);
        a->ok = 1;
    }
    return 0;
}

// Shared buffer heap pool for PhysicalHeap sections <= 32 MiB (64 KiB aligned),
// keeping the residency set small even when the title allocates many small
// physical-page sections.
static const NSUInteger BUF_HEAP_BYTES = 256ull << 20;
static const NSUInteger BUF_HEAP_MAX_ALLOC = 32ull << 20;

// 16: allocates a shared, untracked Metal buffer of `len` bytes (zeroed) for
// backing a physical-page section, made resident (directly or via its heap).
struct new_buffer_args { u64 len, ok, handle, gpu, cpu; };
static NTSTATUS make_buffer(void *p)
{
    struct new_buffer_args *a = p;
    @autoreleasepool {
        if (a->len == 0) return 0;
        MTLResourceOptions opts = MTLResourceStorageModeShared | MTLResourceHazardTrackingModeUntracked;
        id<MTLBuffer> b = nil;
        int pooled = 0;
        // Suballocate 64 KiB-multiple sections up to 32 MiB from shared
        // heaps; verify 16 KiB page alignment required by mach_vm_remap.
        NSUInteger heap_bytes = small_heaps ? 64ull << 20 : BUF_HEAP_BYTES;
        if (a->len <= BUF_HEAP_MAX_ALLOC && (a->len & 0xffffull) == 0) {
            MTLSizeAndAlign sa = [device heapBufferSizeAndAlignWithLength:a->len options:opts];
            if (sa.size > 0 && sa.size <= heap_bytes) {
                os_unfair_lock_lock(&buf_heap_lock);
                if (!buf_heaps) buf_heaps = [NSMutableArray new];
                NSUInteger count = buf_heaps.count;
                for (NSUInteger k = 0; k < count; k++) {
                    id<MTLHeap> h = buf_heaps[k];
                    if ([h maxAvailableSizeWithAlignment:sa.align] >= sa.size) {
                        id<MTLBuffer> cand = [h newBufferWithLength:a->len options:opts];
                        if (cand && ((uintptr_t)cand.contents & 0x3fffull) == 0) {
                            b = cand;
                            pooled = 1;
                            break;
                        }
                    }
                }
                if (!b) {
                    prune_heap_pool_locked(buf_heaps, small_heaps ? 0 : 1);
                    MTLHeapDescriptor *hd = [MTLHeapDescriptor new];
                    hd.type = MTLHeapTypeAutomatic;
                    hd.storageMode = MTLStorageModeShared;
                    hd.cpuCacheMode = MTLCPUCacheModeDefaultCache;
                    hd.hazardTrackingMode = MTLHazardTrackingModeUntracked;
                    hd.size = heap_bytes;
                    id<MTLHeap> h = [device newHeapWithDescriptor:hd];
                    if (h) {
                        make_resident(h);
                        [buf_heaps addObject:h];
                        id<MTLBuffer> cand = [h newBufferWithLength:a->len options:opts];
                        if (cand && ((uintptr_t)cand.contents & 0x3fffull) == 0) {
                            b = cand;
                            pooled = 1;
                        }
                    }
                }
                os_unfair_lock_unlock(&buf_heap_lock);
            }
        }
        if (pooled) {
            // Reused heap regions are not guaranteed zeroed by Metal.
            memset(b.contents, 0, a->len);
        } else {
            b = [device newBufferWithLength:a->len options:opts];
            if (!b) return 0;
            make_resident(b);
        }
        a->handle = hand_out(b);
        a->gpu = b.gpuAddress;
        a->cpu = (u64)(uintptr_t)b.contents;
        a->ok = 1;
    }
    return 0;
}

// 17: builds a hardware ray tracing acceleration structure (mode 0 = triangle
// BLAS, mode 1 = instanced TLAS) via MTLAccelerationStructureCommandEncoder.
struct rt_instance_in {
    u64 blas_handle;
    float transform[12]; // 4 columns x 3 rows (MTLPackedFloat4x3 layout)
    uint32_t mask;
    uint32_t options;
    uint32_t pad0;
    uint32_t pad1;
};
struct accel_args {
    u64 mode, buf0, off0, stride, count, buf1, off1, flags;
    u64 ok, handle, resource_id, size_bytes;
    char err[128];
};
static NTSTATUS make_accel(void *p)
{
    struct accel_args *a = p;
    @autoreleasepool {
        if (!device || !device.supportsRaytracing) {
            SAY(a->err, "hardware ray tracing is not supported on this Metal device");
            return 0;
        }
        if (a->count == 0) {
            SAY(a->err, "acceleration structure count must be > 0");
            return 0;
        }
        MTLAccelerationStructureDescriptor *desc = nil;
        NSArray<id<MTLAccelerationStructure>> *tlas_children = nil;
        id<MTLBuffer> inst_buf = nil;
        if (a->mode == 0) {
            id<MTLBuffer> vb = a->buf0 ? OBJ(a->buf0) : nil;
            if (!vb) {
                SAY(a->err, "BLAS requires a valid vertex buffer handle");
                return 0;
            }
            MTLAccelerationStructureTriangleGeometryDescriptor *geo =
                [MTLAccelerationStructureTriangleGeometryDescriptor descriptor];
            geo.vertexBuffer = vb;
            geo.vertexBufferOffset = (NSUInteger)a->off0;
            geo.vertexStride = (NSUInteger)(a->stride ? a->stride : 12);
            geo.vertexFormat = MTLAttributeFormatFloat3;
            geo.triangleCount = (NSUInteger)a->count;
            geo.opaque = (a->flags & 2u) == 0 ? YES : NO;
            if (a->buf1) {
                geo.indexBuffer = OBJ(a->buf1);
                geo.indexBufferOffset = (NSUInteger)a->off1;
                geo.indexType = (a->flags & 1u) ? MTLIndexTypeUInt32 : MTLIndexTypeUInt16;
            }
            MTLPrimitiveAccelerationStructureDescriptor *pdesc =
                [MTLPrimitiveAccelerationStructureDescriptor descriptor];
            pdesc.geometryDescriptors = @[geo];
            desc = pdesc;
        } else if (a->mode == 1) {
            const struct rt_instance_in *ins = (const struct rt_instance_in *)(uintptr_t)a->buf0;
            if (!ins) {
                SAY(a->err, "TLAS requires a non-null instance array pointer");
                return 0;
            }
            NSMutableArray<id<MTLAccelerationStructure>> *unique_blases = [NSMutableArray new];
            NSMutableDictionary<NSNumber *, NSNumber *> *idx_map = [NSMutableDictionary new];
            inst_buf = [device newBufferWithLength:(NSUInteger)(a->count * sizeof(MTLAccelerationStructureInstanceDescriptor))
                                           options:MTLResourceStorageModeShared];
            if (!inst_buf) {
                SAY(a->err, "failed to allocate TLAS instance descriptor buffer");
                return 0;
            }
            MTLAccelerationStructureInstanceDescriptor *out =
                (MTLAccelerationStructureInstanceDescriptor *)inst_buf.contents;
            for (u64 i = 0; i < a->count; i++) {
                u64 bh = ins[i].blas_handle;
                id<MTLAccelerationStructure> blas = bh ? OBJ(bh) : nil;
                if (!blas) {
                    SAY(a->err, "TLAS instance %llu has null BLAS handle", (unsigned long long)i);
                    return 0;
                }
                NSNumber *key = @(bh);
                NSNumber *idx_num = idx_map[key];
                uint32_t bidx;
                if (idx_num) {
                    bidx = idx_num.unsignedIntValue;
                } else {
                    bidx = (uint32_t)unique_blases.count;
                    [unique_blases addObject:blas];
                    idx_map[key] = @(bidx);
                }
                memset(&out[i], 0, sizeof(out[i]));
                out[i].accelerationStructureIndex = bidx;
                out[i].options = (MTLAccelerationStructureInstanceOptions)ins[i].options;
                out[i].mask = ins[i].mask ? ins[i].mask : 0xFFu;
                out[i].intersectionFunctionTableOffset = 0;
                for (int c = 0; c < 4; c++) {
                    out[i].transformationMatrix.columns[c] = MTLPackedFloat3Make(
                        ins[i].transform[c * 3 + 0],
                        ins[i].transform[c * 3 + 1],
                        ins[i].transform[c * 3 + 2]);
                }
            }
            MTLInstanceAccelerationStructureDescriptor *tdesc =
                [MTLInstanceAccelerationStructureDescriptor descriptor];
            tdesc.instancedAccelerationStructures = unique_blases;
            tdesc.instanceCount = (NSUInteger)a->count;
            tdesc.instanceDescriptorBuffer = inst_buf;
            tdesc.instanceDescriptorStride = sizeof(MTLAccelerationStructureInstanceDescriptor);
            desc = tdesc;
            tlas_children = unique_blases;
        } else {
            SAY(a->err, "unknown acceleration structure mode %llu", (unsigned long long)a->mode);
            return 0;
        }

        MTLAccelerationStructureSizes sizes = [device accelerationStructureSizesWithDescriptor:desc];
        NSUInteger as_size = sizes.accelerationStructureSize;
        NSUInteger scratch_size = sizes.buildScratchBufferSize < 256 ? 256 : sizes.buildScratchBufferSize;
        id<MTLAccelerationStructure> accel = [device newAccelerationStructureWithSize:as_size];
        if (!accel) {
            SAY(a->err, "newAccelerationStructureWithSize(%lu) failed", (unsigned long)as_size);
            return 0;
        }
        id<MTLBuffer> scratch = [device newBufferWithLength:scratch_size options:MTLResourceStorageModePrivate];
        if (!scratch) {
            SAY(a->err, "failed to allocate RT build scratch buffer (%lu bytes)", (unsigned long)scratch_size);
            return 0;
        }
        make_resident(accel);

        pthread_mutex_lock(&submit_lock);
        os_unfair_lock_lock(&residency_lock);
        if (residency_dirty) {
            [residency commit];
            residency_dirty = 0;
        }
        os_unfair_lock_unlock(&residency_lock);
        id<MTLCommandBuffer> cb = [queue commandBuffer];
        id<MTLAccelerationStructureCommandEncoder> enc = [cb accelerationStructureCommandEncoder];
        [enc waitForFence:fence];
        [enc buildAccelerationStructure:accel descriptor:desc scratchBuffer:scratch scratchBufferOffset:0];
        [enc updateFence:fence];
        [enc endEncoding];
        [cb commit];
        pthread_mutex_unlock(&submit_lock);
        [cb waitUntilCompleted];
        (void)inst_buf;
        if (cb.status != MTLCommandBufferStatusCompleted) {
            SAY(a->err, "accel build failed: %s", cb.error.localizedDescription.UTF8String ?: "?");
            return 0;
        }

        u64 h = hand_out(accel);
        if (tlas_children) rt_remember_tlas(h, tlas_children);
        a->handle = h;
        a->resource_id = accel.gpuResourceID._impl;
        a->size_bytes = as_size;
        a->ok = 1;
    }
    return 0;
}

__attribute__((visibility("default"))) const void *__wine_unix_call_funcs[] = {
    init,
    nop,
    make_layer,
    present,
    wrap,
    release_handle,
    make_pipeline,
    submit,
    wait_serial,
    make_texture,
    make_sampler,
    texture_region,
    make_graphics,
    make_depth,
    make_view,
    make_buffer_view,
    make_buffer,
    make_accel,
};
OBJC
codesign -s - -f "$so" 2>/dev/null

"$cc" -O2 -shared -o "$dll" -x c - <<'C'
/* The PE side of the Metal bridge: nothing but a module for Wine to bind
   victory_metal.so to. VIctory finds the library's calls through ntdll. */
#include <windows.h>
BOOL WINAPI DllMain(HINSTANCE instance, DWORD reason, LPVOID reserved)
{
    (void)instance; (void)reason; (void)reserved;
    return TRUE;
}
C
# Wine treats a PE file as builtin when "Wine builtin DLL" and a NUL are at
# offset 0x40 (server/mapping.c). That is in the DOS stub, before the PE
# header (its offset is the 32-bit word at 0x3c), which must start at 0x60
# or later for the 32 bytes to fit.
pe=$(od -An -t u4 -j 60 -N 4 "$dll" | tr -d ' ')
[ "$pe" -ge 96 ] || { echo "$dll: PE header at $pe, inside the builtin mark" >&2; exit 1; }
{ printf 'Wine builtin DLL'; head -c 16 /dev/zero; } | dd of="$dll" bs=1 seek=64 conv=notrunc 2>/dev/null
nm -gU "$so" | grep -q ___wine_unix_call_funcs || { echo "$so: no __wine_unix_call_funcs" >&2; exit 1; }
