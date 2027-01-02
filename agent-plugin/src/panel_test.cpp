// A small game for the panel's test: blue pictures on a hidden window. show 0: begin; 1: show one; 2: read the last one.
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <cstring>

static IDXGISwapChain3 *chain;
static ID3D12Device *device;
static ID3D12CommandQueue *queue;
static ID3D12CommandAllocator *allocator;
static ID3D12GraphicsCommandList *list;
static ID3D12Fence *fence;
static ID3D12DescriptorHeap *heap;
static ID3D12Resource *back;
static UINT64 done;

static void turn(ID3D12Resource *r, D3D12_RESOURCE_STATES from, D3D12_RESOURCE_STATES to) {
    D3D12_RESOURCE_BARRIER b = {};
    b.Transition = {r, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, from, to};
    list->ResourceBarrier(1, &b);
}

static void wait() {
    queue->Signal(fence, ++done);
    while (fence->GetCompletedValue() < done) Sleep(1);
}

static void run() {
    list->Close();
    ID3D12CommandList *l[] = {list};
    queue->ExecuteCommandLists(1, l);
    wait();
    allocator->Reset();
    list->Reset(allocator, nullptr);
}

extern "C" int vibench_panel_test(int show, UINT *pixels, UINT w, UINT h) {
    if (show == 0) {
        const auto make_factory = reinterpret_cast<decltype(&CreateDXGIFactory1)>(GetProcAddress(LoadLibraryW(L"dxgi.dll"), "CreateDXGIFactory1"));
        const auto make_device = reinterpret_cast<decltype(&D3D12CreateDevice)>(GetProcAddress(LoadLibraryW(L"d3d12.dll"), "D3D12CreateDevice"));
        IDXGIFactory4 *factory;
        IDXGIAdapter *warp;
        IDXGISwapChain1 *c;
        HWND window = CreateWindowExW(0, L"STATIC", L"", WS_OVERLAPPEDWINDOW, 0, 0, w, h, nullptr, nullptr, nullptr, nullptr);
        if (FAILED(make_factory(IID_PPV_ARGS(&factory))) || FAILED(factory->EnumWarpAdapter(IID_PPV_ARGS(&warp)))) return 1;
        if (FAILED(make_device(warp, D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&device)))) return 2;
        D3D12_COMMAND_QUEUE_DESC q = {};
        device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue));
        DXGI_SWAP_CHAIN_DESC1 d = {};
        d.Width = w, d.Height = h, d.Format = DXGI_FORMAT_R8G8B8A8_UNORM, d.SampleDesc.Count = 1;
        d.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT, d.BufferCount = 3, d.SwapEffect = DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL;
        if (FAILED(factory->CreateSwapChainForHwnd(queue, window, &d, nullptr, nullptr, &c)) || FAILED(c->QueryInterface(IID_PPV_ARGS(&chain)))) return 3;
        device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, IID_PPV_ARGS(&allocator));
        device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator, nullptr, IID_PPV_ARGS(&list));
        device->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence));
        D3D12_DESCRIPTOR_HEAP_DESC hd = {D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1};
        device->CreateDescriptorHeap(&hd, IID_PPV_ARGS(&heap));
        D3D12_HEAP_PROPERTIES p = {D3D12_HEAP_TYPE_READBACK};
        D3D12_RESOURCE_DESC b = {};
        b.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER, b.Width = UINT64(w) * h * 4, b.Height = b.DepthOrArraySize = b.MipLevels = 1;
        b.SampleDesc.Count = 1, b.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        return FAILED(device->CreateCommittedResource(&p, D3D12_HEAP_FLAG_NONE, &b, D3D12_RESOURCE_STATE_COPY_DEST, nullptr, IID_PPV_ARGS(&back))) ? 4 : 0;
    }
    ID3D12Resource *r;
    if (show == 1) {
        chain->GetBuffer(chain->GetCurrentBackBufferIndex(), IID_PPV_ARGS(&r));
        const auto at = heap->GetCPUDescriptorHandleForHeapStart();
        device->CreateRenderTargetView(r, nullptr, at);
        turn(r, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_RENDER_TARGET);
        const float blue[] = {0, 0, 128 / 255.0f, 1};
        list->ClearRenderTargetView(at, blue, 0, nullptr);
        turn(r, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PRESENT);
        run();
        r->Release();
        const HRESULT shown = chain->Present(0, 0);
        wait();
        return FAILED(shown) || FAILED(device->GetDeviceRemovedReason()) ? 5 : 0;
    }
    chain->GetBuffer((chain->GetCurrentBackBufferIndex() + 2) % 3, IID_PPV_ARGS(&r));
    turn(r, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_SOURCE);
    D3D12_TEXTURE_COPY_LOCATION from = {r, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX}, to = {back, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT};
    to.PlacedFootprint.Footprint = {DXGI_FORMAT_R8G8B8A8_UNORM, w, h, 1, w * 4};
    list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
    turn(r, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_PRESENT);
    run();
    void *bytes;
    if (FAILED(back->Map(0, nullptr, &bytes))) return 6;
    memcpy(pixels, bytes, size_t(w) * h * 4);
    return 0;
}
