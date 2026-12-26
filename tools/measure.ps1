# Measures Dimly on a separate, never-shown desktop: idle CPU time and private bytes before and after
# flyout open/close cycles, and flyout open latency. Nothing appears on the user's desktop.
# Build first: cargo build --release --features trace
# -Snapshot <file.png> also saves the first flyout frame.
param(
    [string]$Exe = "$PSScriptRoot\..\target\release\dimly.exe",
    [int]$Cycles = 10,
    [int]$IdleSeconds = 30,
    [string]$Snapshot
)
$ErrorActionPreference = 'Stop'

Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class Hidden {
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct STARTUPINFO { public int cb; public string reserved, desktop, title; public int x, y, w, h, cx, cy, fill, flags; public short show, reserved2; public IntPtr reserved3, stdin, stdout, stderr; }
    [StructLayout(LayoutKind.Sequential)] struct PROCESS_INFORMATION { public IntPtr process, thread; public int pid, tid; }
    [StructLayout(LayoutKind.Sequential)] struct MEMORY { public int cb, faults; public UIntPtr peakWs, ws, a, b, c, d, pagefile, peakPagefile, privateUsage; }
    [DllImport("user32", CharSet = CharSet.Unicode, SetLastError = true)] static extern IntPtr CreateDesktop(string name, IntPtr device, IntPtr mode, int flags, uint access, IntPtr sa);
    [DllImport("kernel32", CharSet = CharSet.Unicode, SetLastError = true)] static extern bool CreateProcess(string app, string cmd, IntPtr pa, IntPtr ta, bool inherit, uint flags, IntPtr env, string dir, ref STARTUPINFO si, out PROCESS_INFORMATION pi);
    [DllImport("kernel32")] static extern bool CloseHandle(IntPtr h);
    [DllImport("kernel32")] public static extern bool TerminateProcess(IntPtr h, uint code);
    [DllImport("kernel32")] static extern bool GetProcessTimes(IntPtr h, out long create, out long exit, out long kernel, out long user);
    [DllImport("psapi")] static extern bool GetProcessMemoryInfo(IntPtr h, out MEMORY m, int cb);
    [DllImport("kernel32")] static extern int GetProcessId(IntPtr h);

    public static IntPtr Start(string exe) {
        if (CreateDesktop("dimly-measure", IntPtr.Zero, IntPtr.Zero, 0, 0x10000000, IntPtr.Zero) == IntPtr.Zero)
            throw new System.ComponentModel.Win32Exception();
        var si = new STARTUPINFO { cb = Marshal.SizeOf(typeof(STARTUPINFO)), desktop = "dimly-measure" };
        PROCESS_INFORMATION pi;
        if (!CreateProcess(exe, null, IntPtr.Zero, IntPtr.Zero, false, 0, IntPtr.Zero, null, ref si, out pi))
            throw new System.ComponentModel.Win32Exception();
        CloseHandle(pi.thread);
        return pi.process;
    }
    public static double CpuMs(IntPtr h) { long c, e, k, u; GetProcessTimes(h, out c, out e, out k, out u); return (k + u) / 10000.0; }
    static MEMORY Mem(IntPtr h) { MEMORY m; GetProcessMemoryInfo(h, out m, Marshal.SizeOf(typeof(MEMORY))); return m; }
    public static double PrivateMB(IntPtr h) { return (double)Mem(h).privateUsage.ToUInt64() / 1048576; }
    public static double WorkingSetMB(IntPtr h) { return (double)Mem(h).ws.ToUInt64() / 1048576; }
    public static int Threads(IntPtr h) { return System.Diagnostics.Process.GetProcessById(GetProcessId(h)).Threads.Count; }
}
'@

$Exe = (Resolve-Path $Exe).Path
$trace = Join-Path $env:TEMP 'dimly-trace.log'

function Measure-Idle([IntPtr]$h, [string]$label) {
    $c0 = [Hidden]::CpuMs($h)
    Start-Sleep -Seconds $IdleSeconds
    $cpu = [Hidden]::CpuMs($h) - $c0
    '{0,-16} cpu {1,6:N1} ms in {2}s ({3:N4}%)  private {4:N2} MB  working set {5:N2} MB  threads {6}' -f `
        $label, $cpu, $IdleSeconds, ($cpu / ($IdleSeconds * 10) / [Environment]::ProcessorCount),
        [Hidden]::PrivateMB($h), [Hidden]::WorkingSetMB($h), [Hidden]::Threads($h)
}

# The trace's "open <ms> ..." lines, one per opening; it has other lines too.
function Get-Opens { Get-Content $trace -ErrorAction SilentlyContinue | Where-Object { $_ -like 'open *' } }

function Invoke-Run([int]$n, [scriptblock]$body) {
    Remove-Item $trace -ErrorAction SilentlyContinue
    $env:DIMLY_CYCLES = "$n"
    $h = [Hidden]::Start($Exe)
    try { & $body $h } finally { [void][Hidden]::TerminateProcess($h, 0); Remove-Item Env:DIMLY_CYCLES, Env:DIMLY_SNAPSHOT -ErrorAction SilentlyContinue }
}

Invoke-Run 0 {
    param($h)
    Start-Sleep -Seconds 3
    Measure-Idle $h 'never opened:'
}

$bmp = $null
if ($Snapshot) { $bmp = Join-Path $env:TEMP 'dimly-snapshot.bmp'; $env:DIMLY_SNAPSHOT = $bmp }
Invoke-Run $Cycles {
    param($h)
    $deadline = (Get-Date).AddSeconds(5 + 2 * $Cycles)
    while (@(Get-Opens).Count -lt $Cycles) {
        if ((Get-Date) -gt $deadline) { throw "flyout cycles did not finish; trace: $(Get-Content $trace -ErrorAction SilentlyContinue)" }
        Start-Sleep -Milliseconds 200
    }
    Start-Sleep -Seconds 2
    Measure-Idle $h "after $Cycles opens:"
    $ms = @(Get-Opens | ForEach-Object { [double]($_ -split ' ')[1] })
    $warm = @($ms | Select-Object -Skip 1 | Sort-Object)
    if ($warm.Count -eq 0) { $warm = @($ms[0]) }
    'open latency     first {0:N1} ms, warm median {1:N1} ms, warm max {2:N1} ms' -f $ms[0], $warm[[int]($warm.Count / 2)], $warm[-1]
    Get-Opens | Select-Object -First 1
}

if ($bmp -and (Test-Path $bmp)) {
    Add-Type -AssemblyName System.Drawing
    $img = [System.Drawing.Image]::FromFile($bmp)
    $img.Save($Snapshot, [System.Drawing.Imaging.ImageFormat]::Png)
    $img.Dispose()
    Remove-Item $bmp
    "snapshot         $Snapshot"
}
