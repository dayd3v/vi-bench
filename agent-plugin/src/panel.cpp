// The panel on the game's screen, and a call at every frame it shows, for builds without VISE. Windows' Present is
// called through a table of functions that all swap chains share: a small one of our own shows where it is. The panel
// is painted with GDI on our own thread, a few times a second, and copied onto each picture just before it is shown:
// no shaders, no pipeline, and nothing of the game's is changed but those pixels.
#define NOMINMAX
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <DirectXPackedVector.h>
#include <algorithm>
#include <cmath>
#include <cstdio>

namespace {

template <class T> void release(T *&p) {
    if (p) p->Release();
    p = nullptr;
}

/// What the game shows its pictures with, as last seen at a Present.
struct Seen {
    void *chain;
    ID3D12CommandQueue *queue;
    UINT width, height;
    DXGI_FORMAT format;
};

const int SLOTS = 6; // pictures on their way at once; with none free, one goes without the panel

/// What the panel is copied with.
struct Kit {
    Seen seen;
    ID3D12Device *device;
    ID3D12Fence *fence;
    ID3D12GraphicsCommandList *list;
    ID3D12CommandAllocator *allocator[SLOTS];
    UINT64 used[SLOTS], next, upload_used;
    ID3D12Resource *upload, *texture;
    BYTE *bytes;
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT layout;
    UINT width, height; // room for the panel
    bool fresh, filled; // the upload is newer than the texture; the texture has been filled before
    RECT at;            // where the panel goes; empty: none
};

typedef void (*FrameFn)();
typedef HRESULT(STDMETHODCALLTYPE *PresentFn)(IDXGISwapChain *, UINT, UINT);
typedef HRESULT(STDMETHODCALLTYPE *Present1Fn)(IDXGISwapChain1 *, UINT, UINT, const DXGI_PRESENT_PARAMETERS *);

FrameFn g_frame;
PresentFn g_present;
Present1Fn g_present1;
SRWLOCK g_lock = SRWLOCK_INIT; // for the two below; the game's thread never waits for it
Kit *g_kit;
Seen g_seen;
volatile LONG g_crashed;
size_t g_queue_at;     // where a swap chain keeps its queue, and what a queue begins with: learnt from our own
void *g_queue_table;
thread_local int t_inside;

void barrier(ID3D12GraphicsCommandList *list, ID3D12Resource *r, D3D12_RESOURCE_STATES from, D3D12_RESOURCE_STATES to) {
    D3D12_RESOURCE_BARRIER b = {};
    b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    b.Transition.pResource = r;
    b.Transition.Subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES;
    b.Transition.StateBefore = from;
    b.Transition.StateAfter = to;
    list->ResourceBarrier(1, &b);
}

D3D12_TEXTURE_COPY_LOCATION whole(ID3D12Resource *r) {
    D3D12_TEXTURE_COPY_LOCATION l = {};
    l.pResource = r;
    l.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
    return l;
}

void copy(Kit &k, IDXGISwapChain3 *chain) {
    const int slot = int(k.next % SLOTS);
    if (k.at.right <= k.at.left || k.fence->GetCompletedValue() < k.used[slot]) return;
    ID3D12Resource *picture = nullptr;
    if (FAILED(chain->GetBuffer(chain->GetCurrentBackBufferIndex(), IID_PPV_ARGS(&picture)))) return;
    if (SUCCEEDED(k.allocator[slot]->Reset()) && SUCCEEDED(k.list->Reset(k.allocator[slot], nullptr))) {
        const bool fresh = k.fresh;
        if (fresh) {
            if (k.filled) barrier(k.list, k.texture, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
            D3D12_TEXTURE_COPY_LOCATION to = whole(k.texture), from = {};
            from.pResource = k.upload;
            from.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
            from.PlacedFootprint = k.layout;
            k.list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
            barrier(k.list, k.texture, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
        }
        barrier(k.list, picture, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_TEXTURE_COPY_LOCATION to = whole(picture), from = whole(k.texture);
        D3D12_BOX box = {0, 0, 0, UINT(k.at.right - k.at.left), UINT(k.at.bottom - k.at.top), 1};
        k.list->CopyTextureRegion(&to, k.at.left, k.at.top, 0, &from, &box);
        barrier(k.list, picture, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PRESENT);
        if (SUCCEEDED(k.list->Close())) {
            ID3D12CommandList *lists[] = {k.list};
            k.seen.queue->ExecuteCommandLists(1, lists);
            k.used[slot] = ++k.next;
            k.seen.queue->Signal(k.fence, k.next);
            if (fresh) {
                k.upload_used = k.next;
                k.filled = true;
                k.fresh = false;
            }
        }
    }
    picture->Release();
}

/// The queue the game shows its pictures with: Windows has no function that tells it.
ID3D12CommandQueue *queue_of(IDXGISwapChain3 *chain) {
    void **queue = g_queue_at ? *reinterpret_cast<void ***>(reinterpret_cast<BYTE *>(chain) + g_queue_at) : nullptr;
    if (!queue || *queue != g_queue_table) return nullptr;
    ID3D12CommandQueue *q = reinterpret_cast<ID3D12CommandQueue *>(queue);
    q->AddRef();
    return q;
}

void look(IDXGISwapChain *any) {
    IDXGISwapChain3 *chain = nullptr;
    DXGI_SWAP_CHAIN_DESC1 d;
    if (FAILED(any->QueryInterface(IID_PPV_ARGS(&chain)))) return;
    if (SUCCEEDED(chain->GetDesc1(&d))) {
        if (g_seen.chain != any || g_seen.width != d.Width || g_seen.height != d.Height || g_seen.format != d.Format) {
            ID3D12CommandQueue *queue = queue_of(chain);
            release(g_seen.queue);
            g_seen = {any, queue, d.Width, d.Height, d.Format};
        } else if (g_kit && g_kit->seen.chain == any && g_kit->seen.width == d.Width && g_kit->seen.height == d.Height && g_kit->seen.format == d.Format) {
            copy(*g_kit, chain);
        }
    }
    chain->Release();
}

/// Just before the game shows a picture. A crash in here ends the panel, not the game.
void before(IDXGISwapChain *chain, UINT flags) {
    if (flags & DXGI_PRESENT_TEST) return;
    g_frame();
    if (g_crashed || !TryAcquireSRWLockExclusive(&g_lock)) return;
    __try {
        look(chain);
    } __except (EXCEPTION_EXECUTE_HANDLER) {
        g_crashed = LONG(GetExceptionCode());
    }
    ReleaseSRWLockExclusive(&g_lock);
}

HRESULT STDMETHODCALLTYPE present(IDXGISwapChain *chain, UINT sync, UINT flags) {
    if (t_inside++ == 0) before(chain, flags);
    HRESULT r = g_present(chain, sync, flags);
    t_inside--;
    return r;
}

HRESULT STDMETHODCALLTYPE present1(IDXGISwapChain1 *chain, UINT sync, UINT flags, const DXGI_PRESENT_PARAMETERS *p) {
    if (t_inside++ == 0) before(chain, flags);
    HRESULT r = g_present1(chain, sync, flags, p);
    t_inside--;
    return r;
}

template <class T> bool swap_entry(void **table, int at, T ours, T &theirs) {
    DWORD before;
    if (!VirtualProtect(table + at, sizeof(void *), PAGE_READWRITE, &before)) return false;
    theirs = reinterpret_cast<T>(table[at]); // first: another thread may come through at once
    InterlockedExchangePointer(table + at, reinterpret_cast<void *>(ours));
    VirtualProtect(table + at, sizeof(void *), before, &before);
    return true;
}

void drop(Kit *k) {
    if (!k) return;
    for (int i = 0; i < 100 && k->fence && k->fence->GetCompletedValue() < k->next; i++) Sleep(10);
    if (k->fence && k->fence->GetCompletedValue() < k->next) return; // still in use: rather lost than freed
    for (auto &a : k->allocator) release(a);
    release(k->list);
    release(k->upload);
    release(k->texture);
    release(k->fence);
    release(k->device);
    release(k->seen.queue);
    delete k;
}

Kit *make(const Seen &seen) {
    Kit *k = new Kit{};
    k->seen = seen;
    k->seen.queue->AddRef();
    k->width = seen.width / 2;
    k->height = seen.height * 3 / 4;
    D3D12_RESOURCE_DESC t = {};
    t.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    t.Width = k->width;
    t.Height = k->height;
    t.DepthOrArraySize = t.MipLevels = 1;
    t.Format = seen.format;
    t.SampleDesc.Count = 1;
    D3D12_HEAP_PROPERTIES own = {}, up = {};
    own.Type = D3D12_HEAP_TYPE_DEFAULT;
    up.Type = D3D12_HEAP_TYPE_UPLOAD;
    const auto type = k->seen.queue->GetDesc().Type;
    bool ok = SUCCEEDED(k->seen.queue->GetDevice(IID_PPV_ARGS(&k->device))) && SUCCEEDED(k->device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&k->fence)));
    for (auto &a : k->allocator) ok = ok && SUCCEEDED(k->device->CreateCommandAllocator(type, IID_PPV_ARGS(&a)));
    ok = ok && SUCCEEDED(k->device->CreateCommandList(0, type, k->allocator[0], nullptr, IID_PPV_ARGS(&k->list))) && SUCCEEDED(k->list->Close());
    if (ok) {
        UINT64 size = 0;
        k->device->GetCopyableFootprints(&t, 0, 1, 0, &k->layout, nullptr, nullptr, &size);
        D3D12_RESOURCE_DESC b = {};
        b.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        b.Width = size;
        b.Height = b.DepthOrArraySize = b.MipLevels = 1;
        b.SampleDesc.Count = 1;
        b.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        ok = SUCCEEDED(k->device->CreateCommittedResource(&own, D3D12_HEAP_FLAG_NONE, &t, D3D12_RESOURCE_STATE_COPY_DEST, nullptr, IID_PPV_ARGS(&k->texture)))
            && SUCCEEDED(k->device->CreateCommittedResource(&up, D3D12_HEAP_FLAG_NONE, &b, D3D12_RESOURCE_STATE_GENERIC_READ, nullptr, IID_PPV_ARGS(&k->upload)))
            && SUCCEEDED(k->upload->Map(0, nullptr, reinterpret_cast<void **>(&k->bytes)));
    }
    if (ok) return k;
    drop(k);
    return nullptr;
}

// Painting

/// Paints on a picture of our own. One for the panel, and one that only measures, for another thread.
struct Painter {
    HDC dc;
    HBITMAP bitmap;
    HFONT font;
    DWORD *pixels;
    int width, height, size, bold;

    void choose(int s, int b) {
        if (!dc) dc = CreateCompatibleDC(nullptr);
        if (font && s == size && b == bold) return;
        HFONT f = CreateFontW(s, 0, 0, 0, b ? FW_BOLD : FW_NORMAL, 0, 0, 0, DEFAULT_CHARSET, OUT_TT_PRECIS, CLIP_DEFAULT_PRECIS,
                              ANTIALIASED_QUALITY, VARIABLE_PITCH | FF_SWISS, L"Segoe UI");
        SelectObject(dc, f);
        if (font) DeleteObject(font);
        font = f;
        size = s;
        bold = b;
    }

    bool room(int w, int h) {
        if (!dc) dc = CreateCompatibleDC(nullptr);
        if (bitmap && w == width && h == height) return true;
        BITMAPINFO info = {};
        info.bmiHeader = {sizeof(BITMAPINFOHEADER), w, -h, 1, 32, BI_RGB};
        HBITMAP b = CreateDIBSection(dc, &info, DIB_RGB_COLORS, reinterpret_cast<void **>(&pixels), nullptr, 0);
        if (!b) return false;
        SelectObject(dc, b);
        if (bitmap) DeleteObject(bitmap);
        bitmap = b;
        width = w;
        height = h;
        SetBkMode(dc, TRANSPARENT);
        return true;
    }
};

Painter g_paper, g_ruler;
SRWLOCK g_ruler_lock = SRWLOCK_INIT;

int wide(const char *text, int len, wchar_t (&out)[512]) {
    return MultiByteToWideChar(CP_UTF8, 0, text, len, out, 512);
}

/// The pixels as the game's screen has them. With more than 8 bits it may be HDR: white is as bright as paper then.
void convert(const DWORD *from, void *to, UINT n, DXGI_FORMAT format) {
    static DWORD tens[256];
    static DirectX::PackedVector::HALF halves[256];
    if (!tens[255]) {
        for (int i = 0; i < 256; i++) {
            tens[i] = DWORD(i / 255.0 * 0.6 * 1023 + 0.5);
            halves[i] = DirectX::PackedVector::XMConvertFloatToHalf(float(std::pow(i / 255.0, 2.2) * 2.5));
        }
    }
    DWORD *out = static_cast<DWORD *>(to);
    for (UINT i = 0; i < n; i++) {
        const DWORD c = from[i], r = c >> 16 & 255, g = c >> 8 & 255, b = c & 255;
        if (format == DXGI_FORMAT_R10G10B10A2_UNORM) {
            out[i] = tens[r] | tens[g] << 10 | tens[b] << 20 | 3u << 30;
        } else if (format == DXGI_FORMAT_R16G16B16A16_FLOAT) {
            static_cast<UINT64 *>(to)[i] = halves[r] | UINT64(halves[g]) << 16 | UINT64(halves[b]) << 32 | UINT64(0x3C00) << 48;
        } else if (format == DXGI_FORMAT_B8G8R8A8_UNORM || format == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB) {
            out[i] = c | 255u << 24;
        } else {
            out[i] = r | g << 8 | b << 16 | 255u << 24;
        }
    }
}

bool known(DXGI_FORMAT f) {
    return f == DXGI_FORMAT_R10G10B10A2_UNORM || f == DXGI_FORMAT_R16G16B16A16_FLOAT || f == DXGI_FORMAT_B8G8R8A8_UNORM || f == DXGI_FORMAT_B8G8R8A8_UNORM_SRGB
        || f == DXGI_FORMAT_R8G8B8A8_UNORM || f == DXGI_FORMAT_R8G8B8A8_UNORM_SRGB;
}

int fail(char *why, int room, const char *what, HRESULT r) {
    snprintf(why, room, "%s failed (0x%08lX)", what, static_cast<unsigned long>(r));
    return 0;
}

} // namespace

extern "C" {

/// From now on `frame` is called before every picture. 1, or 0 and the reason.
int vibench_panel_start(FrameFn frame, char *why, int room) {
    const HMODULE dxgi = GetModuleHandleW(L"dxgi.dll"), d3d12 = GetModuleHandleW(L"d3d12.dll");
    const auto make_factory = dxgi ? reinterpret_cast<decltype(&CreateDXGIFactory1)>(GetProcAddress(dxgi, "CreateDXGIFactory1")) : nullptr;
    const auto make_device = d3d12 ? reinterpret_cast<decltype(&D3D12CreateDevice)>(GetProcAddress(d3d12, "D3D12CreateDevice")) : nullptr;
    if (!make_factory || !make_device) return fail(why, room, "finding D3D12", E_NOINTERFACE);
    const HWND window = CreateWindowExW(0, L"STATIC", L"vi-bench", WS_OVERLAPPED, 0, 0, 64, 64, nullptr, nullptr, nullptr, nullptr);
    IDXGIFactory4 *factory = nullptr;
    IDXGIAdapter *warp = nullptr;
    ID3D12Device *device = nullptr;
    ID3D12CommandQueue *queue = nullptr;
    IDXGISwapChain1 *chain = nullptr;
    const char *step = "making a factory";
    HRESULT r = make_factory(IID_PPV_ARGS(&factory));
    if (SUCCEEDED(r)) {
        step = "making a device";
        r = factory->EnumWarpAdapter(IID_PPV_ARGS(&warp)); // not on the graphics card: the game is busy with it
        if (SUCCEEDED(r)) r = make_device(warp, D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&device));
        if (FAILED(r)) r = make_device(nullptr, D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&device));
    }
    if (SUCCEEDED(r)) {
        step = "making a swap chain";
        D3D12_COMMAND_QUEUE_DESC q = {};
        DXGI_SWAP_CHAIN_DESC1 d = {};
        d.Width = d.Height = 64;
        d.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
        d.SampleDesc.Count = 1;
        d.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
        d.BufferCount = 2;
        d.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
        r = device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue));
        if (SUCCEEDED(r)) r = factory->CreateSwapChainForHwnd(queue, window, &d, nullptr, nullptr, &chain);
    }
    if (SUCCEEDED(r)) {
        step = "changing the table";
        void **table = *reinterpret_cast<void ***>(chain);
        g_frame = frame;
        IDXGISwapChain3 *chain3 = nullptr;
        if (SUCCEEDED(chain->QueryInterface(IID_PPV_ARGS(&chain3)))) {
            g_queue_table = *reinterpret_cast<void **>(queue);
            for (size_t at = 8; at < 0x1000 && !g_queue_at; at += 8) {
                void *held = nullptr;
                SIZE_T n;
                if (!ReadProcessMemory(GetCurrentProcess(), reinterpret_cast<BYTE *>(chain3) + at, &held, 8, &n)) break;
                if (held == queue) g_queue_at = at;
            }
            chain3->Release();
        }
        if (!swap_entry(table, 8, present, g_present) || !swap_entry(table, 22, present1, g_present1)) r = HRESULT_FROM_WIN32(GetLastError());
    }
    release(chain);
    release(queue);
    release(device);
    release(warp);
    release(factory);
    if (window) DestroyWindow(window);
    return SUCCEEDED(r) ? 1 : fail(why, room, step, r);
}

/// The size of the game's picture, once one was shown, and whether the panel can go on it: 1, or 0 and the reason if
/// there is one.
int vibench_panel_ready(UINT *width, UINT *height, char *why, int room) {
    *why = 0;
    AcquireSRWLockExclusive(&g_lock);
    Seen seen = g_seen;
    if (seen.queue) seen.queue->AddRef();
    Kit *k = g_kit;
    const bool same = k && k->seen.chain == seen.chain && k->seen.queue == seen.queue && k->seen.width == seen.width && k->seen.height == seen.height && k->seen.format == seen.format;
    ReleaseSRWLockExclusive(&g_lock);
    *width = seen.width;
    *height = seen.height;
    int ok = 0;
    if (g_crashed) {
        fail(why, room, "copying the panel", g_crashed);
    } else if (same) {
        ok = 1;
    } else if (seen.chain) {
        Kit *now = seen.queue && known(seen.format) ? make(seen) : nullptr;
        if (now) {
            AcquireSRWLockExclusive(&g_lock);
            g_kit = now;
            ReleaseSRWLockExclusive(&g_lock);
            drop(k);
            ok = 1;
        } else if (!seen.queue) {
            fail(why, room, "finding the game's queue", E_NOINTERFACE);
        } else {
            snprintf(why, room, "no panel for pictures of %ux%u in format %d", seen.width, seen.height, int(seen.format));
        }
    }
    if (seen.queue) seen.queue->Release();
    return ok;
}

void vibench_panel_measure(const char *text, int len, int size, int bold, float *width) {
    wchar_t w[512];
    SIZE s = {};
    AcquireSRWLockExclusive(&g_ruler_lock);
    g_ruler.choose(size, bold);
    GetTextExtentPoint32W(g_ruler.dc, w, wide(text, len, w), &s);
    ReleaseSRWLockExclusive(&g_ruler_lock);
    *width = float(s.cx);
}

/// Begins a panel: all black. 0: not now, the last one is still on its way.
int vibench_panel_begin() {
    Kit *k = g_kit; // only this thread changes it
    AcquireSRWLockExclusive(&g_lock);
    const bool free = k && !k->fresh && k->fence->GetCompletedValue() >= k->upload_used;
    ReleaseSRWLockExclusive(&g_lock);
    if (!free || !g_paper.room(k->width, k->height)) return 0;
    GdiFlush();
    memset(g_paper.pixels, 0, size_t(k->width) * k->height * 4);
    return 1;
}

void vibench_panel_rect(int x0, int y0, int x1, int y1, const float *c) {
    GdiFlush();
    x0 = std::max(x0, 0), y0 = std::max(y0, 0), x1 = std::min(x1, g_paper.width), y1 = std::min(y1, g_paper.height);
    for (int y = y0; y < y1; y++) {
        for (int x = x0; x < x1; x++) {
            DWORD &p = g_paper.pixels[size_t(y) * g_paper.width + x];
            const auto mix = [&](int shift, float v) { return DWORD((p >> shift & 255) * (1 - c[3]) + v * 255 * c[3] + 0.5f) << shift; };
            p = mix(16, c[0]) | mix(8, c[1]) | mix(0, c[2]);
        }
    }
}

void vibench_panel_text(int x, int y, const char *text, int len, int size, int bold, const float *c) {
    wchar_t w[512];
    g_paper.choose(size, bold);
    SetTextColor(g_paper.dc, RGB(c[0] * 255, c[1] * 255, c[2] * 255));
    TextOutW(g_paper.dc, x, y, w, wide(text, len, w));
}

/// Puts the panel on the game's pictures, `width` by `height` of it. With no size: takes it off.
void vibench_panel_show(int x, int y, int width, int height) {
    Kit *k = g_kit;
    if (!k) return;
    RECT at = {};
    if (width > 0 && height > 0) {
        GdiFlush();
        for (UINT row = 0; row < k->height; row++)
            convert(g_paper.pixels + size_t(row) * k->width, k->bytes + size_t(row) * k->layout.Footprint.RowPitch, k->width, k->seen.format);
        width = std::min(width, int(k->width));
        height = std::min(height, int(k->height));
        at.left = std::clamp(x, 0, int(k->seen.width) - width);
        at.top = std::clamp(y, 0, int(k->seen.height) - height);
        at.right = at.left + width;
        at.bottom = at.top + height;
    }
    AcquireSRWLockExclusive(&g_lock);
    k->at = at;
    k->fresh = k->fresh || width > 0;
    ReleaseSRWLockExclusive(&g_lock);
}

} // extern "C"
