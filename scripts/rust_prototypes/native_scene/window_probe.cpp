// Opt-in verification of one owned window. Never requests a monitor or changes
// protection, activation, border policy or global input. Outside timed trials.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <dwmapi.h>
#include <d3d11.h>
#include <windows.graphics.capture.interop.h>
#include <windows.graphics.directx.direct3d11.interop.h>
#include <winrt/Windows.Foundation.h>
#include <winrt/Windows.Graphics.Capture.h>
#include <winrt/Windows.Graphics.DirectX.Direct3D11.h>
#include <cstdio>
#include <cwchar>
#include <cstdlib>
#include <filesystem>
#include <stdexcept>
#include <string>

using namespace winrt::Windows::Graphics::Capture;
using namespace winrt::Windows::Graphics::DirectX;
using Access = ::Windows::Graphics::DirectX::Direct3D11::IDirect3DDxgiInterfaceAccess;
namespace fs = std::filesystem;

static void need(bool ok, char const* message) {
    if (!ok) throw std::runtime_error(message);
}

static void check_window(HWND window, DWORD expected) {
    DWORD pid = 0;
    need(expected != 0 && GetWindowThreadProcessId(window, &pid) && pid == expected &&
         IsWindowVisible(window) && !IsIconic(window), "Not the expected visible PID and HWND");
}

static void capture(HWND window, DWORD pid) {
    check_window(window, pid);
    winrt::handle process(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, FALSE, pid));
    wchar_t name[32768];
    DWORD length = 32768;
    need(process && QueryFullProcessImageNameW(process.get(), 0, name, &length),
         "Cannot check window process");
    auto root = fs::current_path();
    auto label = root.filename();
    need(label == L"editor" || label == L"game", "Not a verification directory");
    auto exe = root.parent_path().parent_path() / (label == L"editor" ? L"Editor.exe" : L"Game.exe");
    need(fs::equivalent(name, exe), "Executable is not the verified local copy");
    need(GraphicsCaptureSession::IsSupported(), "Windows Graphics Capture unavailable");
    auto interop = winrt::get_activation_factory<GraphicsCaptureItem, IGraphicsCaptureItemInterop>();
    GraphicsCaptureItem item{nullptr};
    check_window(window, pid);
    winrt::check_hresult(interop->CreateForWindow(window, winrt::guid_of<GraphicsCaptureItem>(),
                                                winrt::put_abi(item)));
    auto size = item.Size();
    need(size.Width >= 1920 && size.Height >= 1120 && size.Width <= 4096 && size.Height <= 4096,
         "Invalid owned window extent");
    winrt::com_ptr<ID3D11Device> device;
    winrt::com_ptr<ID3D11DeviceContext> ctx;
    winrt::check_hresult(D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr,
        D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0, D3D11_SDK_VERSION,
        device.put(), nullptr, ctx.put()));
    winrt::com_ptr<IInspectable> wrapped;
    winrt::check_hresult(CreateDirect3D11DeviceFromDXGIDevice(device.as<IDXGIDevice>().get(),
                                                             wrapped.put()));
    auto pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        wrapped.as<Direct3D11::IDirect3DDevice>(), DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size);
    auto session = pool.CreateCaptureSession(item);
    session.IsCursorCaptureEnabled(false);
    check_window(window, pid);
    session.StartCapture();
    auto until = GetTickCount64() + 2200;
    Direct3D11CaptureFrame frame{nullptr};
    while (!frame && GetTickCount64() < until) {
        Sleep(10);
        check_window(window, pid);
        frame = pool.TryGetNextFrame();
    }
    need(frame && frame.ContentSize().Width == size.Width && frame.ContentSize().Height == size.Height,
         "Missing or resized OS frame");
    auto access = frame.Surface().as<Access>();
    winrt::com_ptr<ID3D11Texture2D> texture;
    winrt::check_hresult(access->GetInterface(__uuidof(ID3D11Texture2D), texture.put_void()));
    D3D11_TEXTURE2D_DESC desc{};
    texture->GetDesc(&desc);
    need(desc.Width == static_cast<UINT>(size.Width) && desc.Height == static_cast<UINT>(size.Height)
         && desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM, "Unexpected texture format or padding");
    desc.Usage = D3D11_USAGE_STAGING;
    desc.BindFlags = 0;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    desc.MiscFlags = 0;
    winrt::com_ptr<ID3D11Texture2D> copy;
    winrt::check_hresult(device->CreateTexture2D(&desc, nullptr, copy.put()));
    ctx->CopyResource(copy.get(), texture.get());
    D3D11_MAPPED_SUBRESOURCE pixels{};
    winrt::check_hresult(ctx->Map(copy.get(), 0, D3D11_MAP_READ, 0, &pixels));
    check_window(window, pid);
    need(WaitForSingleObject(process.get(), 0) == WAIT_TIMEOUT, "Window process exited");
    RECT bounds{}, client{};
    POINT origin{};
    winrt::check_hresult(DwmGetWindowAttribute(window, DWMWA_EXTENDED_FRAME_BOUNDS,
                                               &bounds, sizeof bounds));
    need(GetClientRect(window, &client) && ClientToScreen(window, &origin), "Client bounds missing");
    if (size.Width == client.right && size.Height == client.bottom) {
        bounds = {origin.x, origin.y, origin.x + client.right, origin.y + client.bottom};
    } else if (size.Width != bounds.right-bounds.left || size.Height != bounds.bottom-bounds.top) {
        need(GetWindowRect(window, &bounds), "Window bounds missing");
    }
    need(size.Width == bounds.right-bounds.left && size.Height == bounds.bottom-bounds.top,
         "Cannot bind frame extent to physical window");
    winrt::handle file(CreateFileW(L"window.bgra", GENERIC_WRITE, 0, nullptr, CREATE_NEW, 0, nullptr));
    need(file.get() != INVALID_HANDLE_VALUE, "Cannot create evidence");
    for (UINT row = 0; row < desc.Height; ++row) {
        DWORD n = 0;
        need(WriteFile(file.get(), static_cast<BYTE*>(pixels.pData) + row * pixels.RowPitch,
                       4 * desc.Width, &n, nullptr) && n == 4 * desc.Width, "Write failed");
    }
    ctx->Unmap(copy.get(), 0);
    auto timestamp = frame.SystemRelativeTime().count();
    frame.Close();
    session.Close();
    pool.Close();
    std::printf("[%ld,%ld,%ld,%ld,%ld,%ld,%lld]\n", bounds.left, bounds.top,
                bounds.right, bounds.bottom, origin.x, origin.y, timestamp);
}

int wmain(int argc, wchar_t** argv) try {
    need(argc == 3, "Expected PID and HWND");
    SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    winrt::init_apartment(winrt::apartment_type::multi_threaded);
    capture(reinterpret_cast<HWND>(std::stoull(argv[2])), std::stoul(argv[1]));
    return 0;
} catch (winrt::hresult_error const& e) {
    std::fwprintf(stderr, L"Capture HRESULT 0x%08X %ls\n", unsigned(e.code()), e.message().c_str());
    return 2;
} catch (std::exception const& e) {
    std::fprintf(stderr, "%s\n", e.what());
    return 3;
}
