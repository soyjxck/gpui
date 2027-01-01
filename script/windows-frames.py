"""Run the visible window_frames example serially with a per-process watchdog."""
import argparse
import ctypes as c
from ctypes import wintypes as w
import os
import subprocess
import threading
import time


def check_transparency(hwnd, scale, screen):
    """The same unpainted pixel must show two different underlying windows."""
    user = c.windll.user32
    user.CreateWindowExW.restype = w.HWND
    point = w.POINT(round(8 * scale), round(210 * scale))
    if not user.ClientToScreen(hwnd, c.byref(point)):
        raise c.WinError()
    colors = []
    # Two small, non-activating STATIC controls, immediately behind the probe.
    for style in (4, 6):  # SS_BLACKRECT, SS_WHITERECT
        backing = w.HWND(user.CreateWindowExW(
            0x08000080, "STATIC", None, 0x80000000 | style,
            point.x - 16, point.y - 16, 32, 32, None, None, None, None,
        ))
        if not backing:
            raise c.WinError()
        try:
            if not user.SetWindowPos(backing, hwnd, 0, 0, 0, 0, 0x53):
                raise c.WinError()
            user.UpdateWindow(backing)
            c.windll.dwmapi.DwmFlush()
            colors.append(c.windll.gdi32.GetPixel(screen, point.x, point.y))
        finally:
            user.DestroyWindow(backing)
    print(f"transparent margin BGR={colors[0]:06x},{colors[1]:06x}")
    if colors[0] < 0 or colors[1] < 0 or (colors[1] & 255) - (colors[0] & 255) < 150:
        raise RuntimeError("Keep the probe unobstructed to verify desktop transparency")


def visible_pixels(pid, phase, scale, transparent):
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
    if not user.GetClientRect(hwnd, c.byref(rect)):
        raise c.WinError()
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
        panel = [gdi.GetPixel(dc, x, y)
                 for y in range(round(160 * scale), min(rect.bottom, round(340 * scale)), 5)
                 for x in range(round(80 * scale), min(rect.right, round(670 * scale)), 5)]
        if -1 in pixels or -1 in panel or not panel:
            raise RuntimeError("Could not read probe pixels")
        flat = sum(p in (0x784123, 0x492917) for p in panel)
        rows = sum(p in (0x784123, 0x492917) for p in pixels)
        light = sum(min(p & 255, p >> 8 & 255, p >> 16 & 255) > 160 for p in pixels)
        print(f"{phase} client={rect.right}x{rect.bottom} row_pixels={rows} light_pixels={light} flat={flat}")
        if rows < 100 or light < 5:
            raise RuntimeError("Missing rendered rows or text")
        if transparent and phase == "text":
            check_transparency(hwnd, scale, screen)
        if phase in ("glass", "changed"):
            rim = gdi.GetPixel(dc, round(33 * scale), round(210 * scale))
            outside = gdi.GetPixel(dc, round(28 * scale), round(210 * scale))
            print(f"{phase} rim BGR={rim:06x} outside={outside:06x}")
            red, green = rim & 255, (rim >> 8) & 255
            expected = red - green if phase == "glass" else green - red
            if expected < 60 or outside != 0:
                raise RuntimeError("Glass did not refract the current stripe into the black rim")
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
    return (rect.right, rect.bottom), flat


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
    env.pop("PROBE_TRANSPARENT", None)
    env.pop("VERIFY_PIXELS", None)
    if args.baseline:
        assert api == "d3d11"
        env.pop("EXPECT_API", None)
    else:
        expected = "gl" if api == "opengl" else api
        env["EXPECT_API"] = "d3d11" if args.transparent and api != "warp" else expected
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
            phases = []
            print(f"pid={p.pid}", flush=True)
            for line in p.stdout:
                print(line.strip(), flush=True)
                if line.startswith("GpuSpecs"):
                    print(f"launch_to_render_ms={(time.perf_counter()-start)*1000:.2f}")
                    scale = float(line.rsplit("scale=", 1)[1])
                if " n=" in line:
                    phases.append(line.split(" us ")[0])
                if args.verify and line.startswith("capture "):
                    phase = line.split()[1]
                    captures[phase] = visible_pixels(p.pid, phase, scale, args.transparent)
                if line.strip() == "idle":
                    idle = cpu_ms(p)
                    if args.gpu:
                        query = subprocess.Popen([
                            "powershell.exe", "-NoProfile", "-Command",
                            "Get-CimInstance Win32_PerfRawData_GPUPerformanceCounters_GPUEngine "
                            f"-Filter \"Name LIKE 'pid_{p.pid}[_]%'\" | "
                            "Where-Object RunningTime -gt 0 | "
                            "ForEach-Object { $_.Name + ' ticks100ns=' + $_.RunningTime }"
                        ], text=True, stdout=subprocess.PIPE)
                    # Measure only the probe's CPU time during a quiet second
                    # inside the idle phase, excluding the last draw and teardown.
                    time.sleep(0.25)
                    quiet = cpu_ms(p)
                    time.sleep(1)
                    print(f"idle_cpu_ms={cpu_ms(p)-quiet:.2f}")
                    if args.gpu:
                        try:
                            counter, _ = query.communicate(timeout=5)
                        finally:
                            if query.poll() is None:
                                query.kill()
                                query.wait()
                        print(counter.strip() or "GPU counters unavailable")
            if p.wait() or idle is None:
                raise RuntimeError(f"{api} failed or timed out: {p.returncode}")
            if phases != [f"{phase} n={args.frames}" for phase in ("ui", "text", "glass")]:
                raise RuntimeError(f"Incomplete workload: {phases}")
            if args.verify and not (captures.keys() == {"ui", "text", "glass", "changed"}
                                    and captures["ui"][0] != captures["text"][0]
                                    and captures["glass"][1] < captures["text"][1] * 0.8):
                raise RuntimeError(f"Expected resized content and refracted rows: {captures}")
            print(f"{api} active_cpu_ms={idle:.2f} idle_and_exit_cpu_ms={cpu_ms(p)-idle:.2f}")
        finally:
            timeout.cancel()
            if p.poll() is None:
                p.kill()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("apis", nargs="+", choices=["d3d11", "warp", "vulkan", "dx12", "gl", "opengl"])
    parser.add_argument("--exe", default="target/release/examples/window_frames.exe")
    parser.add_argument("--frames", type=int, default=300)
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--baseline", action="store_true")
    parser.add_argument("--verify", action="store_true")
    parser.add_argument("--transparent", action="store_true")
    parser.add_argument("--gpu", action="store_true")
    args = parser.parse_args()
    if args.frames < 1 or args.repeat < 1 or (args.verify and args.frames < 60):
        parser.error("Choose positive counts and at least 60 frames for verification")
    if args.baseline and (args.verify or args.apis != ["d3d11"]):
        parser.error("Use --baseline only to time the original D3D11 probe")
    if args.verify:
        c.windll.user32.SetProcessDpiAwarenessContext(c.c_void_p(-4))
    for _ in range(args.repeat):
        for api in args.apis:
            run(args, api)
