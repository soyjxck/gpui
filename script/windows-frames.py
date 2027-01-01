"""Run the visible window_frames example serially with a per-process watchdog."""
import argparse
import ctypes as c
from ctypes import wintypes as w
import os
import subprocess
import threading
import time


def visible_pixels(pid, phase):
    """Read the probe's composed client area, even when it is behind another window."""
    user = c.windll.user32
    gdi = c.windll.gdi32
    windows = []
    @c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def collect(handle, _):
        owner = w.DWORD()
        user.GetWindowThreadProcessId(w.HWND(handle), c.byref(owner))
        if owner.value == pid and user.IsWindowVisible(w.HWND(handle)):
            windows.append(handle)
        return True
    user.EnumWindows(collect, 0)
    if len(windows) != 1:
        raise RuntimeError(f"Expected one visible probe window, got {windows}")
    hwnd = w.HWND(windows[0])
    c.windll.dwmapi.DwmFlush()
    rect = w.RECT()
    user.GetClientRect(hwnd, c.byref(rect))
    user.GetDC.restype = gdi.CreateCompatibleDC.restype = gdi.CreateCompatibleBitmap.restype = w.HANDLE
    gdi.SelectObject.restype = w.HANDLE
    screen = w.HDC(user.GetDC(None))
    dc = w.HDC(gdi.CreateCompatibleDC(screen))
    bitmap = w.HANDLE(gdi.CreateCompatibleBitmap(screen, rect.right, rect.bottom))
    old = w.HANDLE(gdi.SelectObject(dc, bitmap))
    try:
        if not user.PrintWindow(hwnd, dc, 3):
            raise c.WinError()
        pixels = [gdi.GetPixel(dc, x, y) for y in range(40, rect.bottom - 20, 5)
                  for x in range(40, rect.right - 20, 5)]
        panel = [gdi.GetPixel(dc, x, y) for y in range(200, 360, 5)
                 for x in range(90, 650, 5)]
        flat = sum(p in (0x784123, 0x492917) for p in panel)
        rows = sum(p in (0x784123, 0x492917) for p in pixels)
        light = sum(min(p & 255, p >> 8 & 255, p >> 16 & 255) > 160 for p in pixels)
        print(f"{phase} client={rect.right}x{rect.bottom} row_pixels={rows} light_pixels={light} flat={flat}")
        if rows < 100 or light < 5:
            raise RuntimeError("Missing rendered rows or text")
    finally:
        gdi.SelectObject(dc, old)
        gdi.DeleteObject(bitmap)
        gdi.DeleteDC(dc)
        user.ReleaseDC(None, screen)
    if phase == "ui":
        user.ShowWindow(hwnd, 6)  # SW_MINIMIZE
        if not user.IsIconic(hwnd):
            raise RuntimeError("minimize failed")
        user.ShowWindow(hwnd, 9)  # SW_RESTORE
        if not user.SetWindowPos(hwnd, None, 0, 0, 1000, 700, 6) or user.IsIconic(hwnd):
            raise RuntimeError("restore/resize failed")
    return flat


def cpu_ms(process):
    times = (c.c_ulonglong * 4)()
    if not c.windll.kernel32.GetProcessTimes(
        c.c_void_p(process._handle),
        *(c.byref(times, i * 8) for i in range(4)),
    ):
        raise c.WinError()
    return (times[2] + times[3]) / 10000


def run(args, api):
    env = dict(os.environ, FRAMES=str(args.frames), GPUI_WINDOWS_RENDERER=api)
    if args.baseline:
        assert api == "d3d11"
        env.pop("EXPECT_API", None)
    else:
        env["EXPECT_API"] = "d3d11" if args.transparent else api
    if args.transparent:
        env["PROBE_TRANSPARENT"] = "1"
    if args.verify:
        env["VERIFY_PIXELS"] = "1"
    start = time.perf_counter()
    with subprocess.Popen([os.path.abspath(args.exe)], env=env, stdout=subprocess.PIPE, text=True) as p:
        timeout = threading.Timer(90, p.kill)
        timeout.start()
        try:
            idle = None
            captures = {}
            for line in p.stdout:
                print(line.strip(), flush=True)
                if line.startswith("GpuSpecs"):
                    print(f"launch_to_render_ms={(time.perf_counter()-start)*1000:.2f}")
                if args.verify and line.startswith("capture "):
                    phase = line.split()[1]
                    captures[phase] = visible_pixels(p.pid, phase)
                if line.strip() == "idle":
                    idle = cpu_ms(p)
                    if args.gpu:
                        counter = subprocess.check_output([
                            "powershell.exe", "-NoProfile", "-Command",
                            "Get-CimInstance Win32_PerfRawData_GPUPerformanceCounters_GPUEngine "
                            f"-Filter \"Name LIKE 'pid_{p.pid}[_]%'\" | "
                            "Where-Object RunningTime -gt 0 | "
                            "ForEach-Object { $_.Name + ' ticks100ns=' + $_.RunningTime }"
                        ], text=True, timeout=5)
                        print(counter.strip() or "GPU counters unavailable")
            if p.wait() or idle is None:
                raise RuntimeError(f"{api} failed or timed out: {p.returncode}")
            if args.verify and not (captures.keys() == {"ui", "text", "glass"}
                                    and captures["glass"] < captures["text"] * 0.8):
                raise RuntimeError(f"Expected glass to filter the scrolling rows: {captures}")
            print(f"{api} active_cpu_ms={idle:.2f} idle_and_exit_cpu_ms={cpu_ms(p)-idle:.2f}")
        finally:
            timeout.cancel()
            if p.poll() is None:
                p.kill()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("apis", nargs="+", choices=["d3d11", "vulkan", "dx12"])
    parser.add_argument("--exe", default="target/release/examples/window_frames.exe")
    parser.add_argument("--frames", type=int, default=300)
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--baseline", action="store_true")
    parser.add_argument("--verify", action="store_true")
    parser.add_argument("--transparent", action="store_true")
    parser.add_argument("--gpu", action="store_true")
    args = parser.parse_args()
    if args.verify:
        c.windll.user32.SetProcessDpiAwarenessContext(c.c_void_p(-4))
    for _ in range(args.repeat):
        for api in args.apis:
            run(args, api)
